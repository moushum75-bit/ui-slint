//! Grid frequency monitor UI.
//!
//! Threads:
//!   * main thread  - runs the Slint event loop (all drawing happens here)
//!   * socket thread - connects to the backend, parses JSON lines, updates the
//!                     shared State and hands finished strings to the UI with
//!                     upgrade_in_event_loop().
//! Slint objects are not thread-safe, so the socket thread never touches the
//! window directly; it only sends closures to the event loop.

mod cal;
mod hist;
mod notes;
mod plot_ui;
mod png_io;
mod sys;
mod usb;
mod clock_ui;
mod gallery_ui;
mod replay_ui;
mod health_ui;
mod volume_ui;
mod wifi_ui;
mod system_ui;
mod settings_ui;
mod protocol;
mod readout;
mod stats;
mod trend;
mod upload_ui;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slint::{ModelRc, SharedString, VecModel};

use protocol::{Limits, Msg};
use trend::Trend;

slint::include_modules!(); // AppWindow, Tick, LimitTag, Note, StatTile and the dialog states from ui/app.slint

const WINDOWS: [i64; 5] = [0, 600, 3600, 21_600, 86_400]; // chip index -> seconds (0 = Custom: two sliders)
const MIN_SPAN: i64 = 60; // the Custom sliders keep at least a minute between start and end
const DAY: i64 = 86_400;
const COMPARE: [&str; 3] = ["yesterday", "avg3", "forecast"]; // compare buttons 1..3 -> overlay kind

struct State {
    trend: Trend,
    limits: Limits,
    tz: Option<i64>,
    choice: usize,
    knob_start: i64, // Knob chip: seconds before now where the window starts ...
    knob_end: i64,   // ... and where it ends (0 = now, follows live)
    pinch0: (i64, i64), // start and end when the pinch began
    notes: notes::Notes,
    compare: [bool; 3],                       // on/off: yesterday, 3-day, forecast
    overlays: [Option<trend::Overlay>; 3],    // the last curve of each kind
    overlay_asked: i64,               // epoch of the last overlay request
}

impl State {
    fn window(&self) -> i64 {
        if self.choice == 0 {
            (self.knob_start - self.knob_end).max(MIN_SPAN)
        } else {
            WINDOWS[self.choice]
        }
    }

    /// How far the right edge of the plot lies in the past (only the Knob chip can move it).
    fn end_back(&self) -> i64 {
        if self.choice == 0 { self.knob_end } else { 0 }
    }
}

/// Shared between threads. Mutex for the big state, atomics for tiny flags.
struct Shared {
    state: Mutex<State>,
    last_live_ms: AtomicI64,
    connected: AtomicBool,
    writer: Mutex<Option<UnixStream>>, // write half of the socket, for commands
}

/// Send one JSON command line to the backend (ignored while disconnected).
fn send_cmd(sh: &Shared, v: serde_json::Value) {
    if let Some(w) = sh.writer.lock().unwrap().as_mut() {
        let _ = w.write_all(format!("{v}\n").as_bytes());
    }
}

/// Ask the backend for every comparison curve that is switched on:
/// window past + window ahead, one request per kind.
fn request_overlay(sh: &Shared) {
    let (on, start, end) = {
        let mut st = sh.state.lock().unwrap();
        if !st.compare.iter().any(|&c| c) {
            return;
        }
        let now = if st.trend.end() > 0 { st.trend.end() } else { now_ms() / 1000 };
        let win = st.window();
        st.overlay_asked = now;
        (st.compare, now - win, now + win)
    };
    for (k, kind) in COMPARE.iter().enumerate() {
        if on[k] {
            send_cmd(sh, serde_json::json!({"cmd": "overlay", "kind": kind, "start": start, "end": end, "buckets": 300}));
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn s(x: impl AsRef<str>) -> SharedString {
    SharedString::from(x.as_ref())
}

// ------------------------------------------------------------ UI updates --

fn apply_limits(ui: &AppWindow, l: &Limits) {
    ui.set_lim_el(l.emergency_low);
    ui.set_lim_wl(l.warning_low);
    ui.set_lim_al(l.alert_low);
    ui.set_lim_ah(l.alert_high);
    ui.set_lim_wh(l.warning_high);
    ui.set_lim_eh(l.emergency_high);
    let (lo, hi) = readout::meter_range(l);
    ui.set_meter_lo(lo);
    ui.set_meter_hi(hi);
}

/// Big number. `None` = no data (dashes).
fn apply_readout(ui: &AppWindow, freq: Option<f32>) {
    let d: Vec<SharedString> = readout::digits(freq).into_iter().map(SharedString::from).collect();
    ui.set_digits(ModelRc::new(VecModel::from(d)));
    if let Some(f) = freq {
        ui.set_freq(f);
    }
}

fn apply_trend(ui: &AppWindow, v: trend::View, label: String) {
    ui.set_t_line(s(&v.line));
    ui.set_t_area(s(&v.area));
    ui.set_t_zone_line(ModelRc::new(VecModel::from(v.zone_line.iter().map(s).collect::<Vec<_>>())));
    ui.set_t_zone_fill(ModelRc::new(VecModel::from(v.zone_fill.iter().map(s).collect::<Vec<_>>())));
    ui.set_t_grid(s(&v.grid));
    ui.set_t_grid_major(s(&v.grid_major));
    ui.set_t_alert(s(&v.alert));
    ui.set_t_warning(s(&v.warning));
    ui.set_t_emergency(s(&v.emergency));
    ui.set_t_ov_yday(s(&v.ov_lines[0]));
    ui.set_t_ov_avg3(s(&v.ov_lines[1]));
    ui.set_t_ov_fc(s(&v.ov_lines[2]));
    ui.set_t_ov_band(s(&v.ov_band));
    ui.set_t_now_pos(v.now_pos);
    let tick = |v: Vec<(f32, String)>| -> ModelRc<Tick> {
        ModelRc::new(VecModel::from(
            v.into_iter().map(|(pos, t)| Tick { pos, text: s(t) }).collect::<Vec<_>>(),
        ))
    };
    ui.set_t_xticks(tick(v.xticks));
    ui.set_t_yticks(tick(v.yticks));
    ui.set_t_limit_tags(ModelRc::new(VecModel::from(
        v.limit_tags
            .into_iter()
            .map(|(pos, t, level, high)| LimitTag { pos, text: s(t), level, high })
            .collect::<Vec<_>>(),
    )));
    ui.set_window_text(s(label));
}

/// Custom slider: position 0..1 <-> seconds before now. The left end is 24 h ago, the right end is
/// now; the curve is cubic, so the last minutes before "now" get plenty of room.
/// Values are rounded to something readable (5 s, 1 min, 5 min, 15 min).
fn snap_back(raw: f32) -> i64 {
    let step = match raw as i64 {
        ..=119 => 5,
        120..=3599 => 60,
        3600..=21_599 => 300,
        _ => 900,
    };
    (((raw / step as f32).round() as i64) * step).clamp(0, DAY)
}

fn back_of(u: f32) -> i64 {
    let u = u.clamp(0.0, 1.0);
    if u > 0.995 {
        return 0; // the right end is "now"
    }
    snap_back(DAY as f32 * (1.0 - u).powi(3))
}

fn u_of(back: i64) -> f32 {
    1.0 - (back.clamp(0, DAY) as f32 / DAY as f32).cbrt()
}

/// Pinch on the graph: the window (start, end = seconds before now) at the start of the gesture,
/// the scale of the fingers and where they are (0 = left edge, 1 = right edge) -> the new window.
/// The moment between the fingers stays between the fingers; fingers apart = a shorter window.
fn pinch_view(start: i64, end: i64, scale: f32, f: f32) -> (i64, i64) {
    let w0 = (start - end).max(MIN_SPAN) as f32;
    let f = f.clamp(0.0, 1.0);
    let w1 = (w0 / scale.max(0.05)).clamp(MIN_SPAN as f32, DAY as f32);
    let centre = start as f32 - f * w0; // seconds before now under the fingers
    let mut e = (centre - (1.0 - f) * w1).round() as i64;
    let mut s = e + w1.round() as i64;
    if e < 0 {
        s -= e;
        e = 0; // the right edge never goes past "now"
    }
    if s > DAY {
        e = (e - (s - DAY)).max(0);
        s = DAY;
    }
    (s, e.min(s - MIN_SPAN).max(0))
}

/// How far the - / + buttons move a thumb.
fn step_of(back: i64) -> i64 {
    match back {
        ..=119 => 10,
        120..=3599 => 60,
        3600..=21_599 => 300,
        _ => 900,
    }
}

/// "now", "-45 s", "-12 min", "-2 h 15 m"
fn back_text(back: i64) -> String {
    match back {
        0 => "now".into(),
        1..=89 => format!("-{back} s"),
        90..=3599 => format!("-{} min", (back + 30) / 60),
        _ => format!("-{} h {:02} m", back / 3600, (back % 3600) / 60),
    }
}

/// Put the two Custom thumbs and their texts into the UI.
fn apply_custom(ui: &AppWindow, sh: &Shared) {
    let (a, b) = {
        let st = sh.state.lock().unwrap();
        (st.knob_start, st.knob_end)
    };
    ui.set_custom_a(u_of(a));
    ui.set_custom_b(u_of(b));
    ui.set_custom_start_text(s(back_text(a)));
    ui.set_custom_end_text(s(back_text(b)));
    ui.set_custom_diff_text(s(trend::window_label((a - b).max(MIN_SPAN))));
}

/// Redraw the trend. Runs on the UI thread because it needs the plot size
/// in pixels; 86 400 samples -> 700 columns takes about a millisecond.
fn refresh_trend(ui: &AppWindow, sh: &Shared) {
    let (w, h) = (ui.get_trend_w(), ui.get_trend_h());
    let (view, label) = {
        let st = sh.state.lock().unwrap();
        let live_end = if st.trend.end() > 0 { st.trend.end() } else { now_ms() / 1000 };
        let back = st.end_back();
        let end = live_end - back;
        let win = st.window();
        // the comparison curves are about "now": only drawn while the window ends at now
        let any = st.compare.iter().any(|&c| c) && back == 0;
        let ahead = if any { win } else { 0 };
        let ovs = [0, 1, 2].map(|k| if st.compare[k] && back == 0 { st.overlays[k].as_ref() } else { None });
        let mut label = trend::window_label(win);
        if back > 0 {
            label = format!("{label}, ended {} ago", back_text(back).trim_start_matches('-'));
        }
        (st.trend.view(end, win, ahead, ovs, &st.limits, st.tz.unwrap_or(0), w, h), label)
    };
    apply_trend(ui, view, label);
}

/// Copy the alerts list into the UI (only called when it changed).
fn apply_notes(ui: &AppWindow, sh: &Shared) {
    let v: Vec<Note> = {
        let st = sh.state.lock().unwrap();
        st.notes.list.iter().map(|e| Note { time: s(&e.time), level: e.level, text: s(&e.text) }).collect()
    };
    ui.set_notes(ModelRc::new(VecModel::from(v)));
}

/// Local wall-clock "HH:MM:SS" for events that do not come with a time.
fn clock_now(sh: &Shared) -> String {
    let tz = sh.state.lock().unwrap().tz.unwrap_or(0);
    clock_texts(now_ms() / 1000, tz).0
}

/// Run `f` on the notes, and if it added anything, show the new list.
fn note(sh: &Arc<Shared>, ui: &slint::Weak<AppWindow>, f: impl FnOnce(&mut notes::Notes)) {
    let changed = {
        let mut st = sh.state.lock().unwrap();
        let before = st.notes.rev;
        f(&mut st.notes);
        st.notes.rev != before
    };
    if changed {
        let sh = sh.clone();
        let _ = ui.upgrade_in_event_loop(move |ui| apply_notes(&ui, &sh));
    }
}

/// "HIGH WARNING" -> "High warning" (calmer than all caps)
fn title_case(t: &str) -> String {
    let lower = t.to_lowercase();
    let mut c = lower.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

// ------------------------------------------------------------ socket side --

fn handle(msg: Msg, sh: &Arc<Shared>, ui: &slint::Weak<AppWindow>) {
    match msg {
        Msg::Hello { tz_offset, db, gallery, meter_id } => {
            sys::set_hello(gallery, meter_id);
            sh.state.lock().unwrap().tz = Some(tz_offset);
            if let Some(db) = db {
                plot_ui::set_db_path(db); // where the history plots read from
            }
        }
        Msg::Limits { limits } => {
            sh.state.lock().unwrap().limits = limits;
            let sh = sh.clone();
            let _ = ui.upgrade_in_event_loop(move |ui| {
                settings_ui::on_limits(&limits);
                plot_ui::set_limits(&limits);
                // open History and Replay graphs follow changed settings at once
                plot_ui::render(&ui);
                replay_ui::refresh(&ui);
                apply_limits(&ui, &limits);
                refresh_trend(&ui, &sh);
            });
        }
        Msg::Backfill { end, values } => {
            sh.state.lock().unwrap().trend.backfill(end, &values);
            let sh = sh.clone();
            let _ = ui.upgrade_in_event_loop(move |ui| refresh_trend(&ui, &sh));
        }
        Msg::Stats { today, yesterday } => {
            let Some(today) = today else { return };
            let lim = sh.state.lock().unwrap().limits;
            let tiles = stats::tiles(&today, yesterday.as_ref(), &lim);
            let _ = ui.upgrade_in_event_loop(move |ui| {
                let v: Vec<StatTile> = tiles
                    .into_iter()
                    .map(|t| StatTile { label: s(t.label), value: s(t.value), unit: s(t.unit), sub: s(t.sub), level: t.level })
                    .collect();
                ui.set_stats(ModelRc::new(VecModel::from(v)));
            });
        }
        Msg::Fault { text } => {
            let t = clock_now(sh);
            note(sh, ui, |n| n.fault(&t, &text));
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.set_fault_text(s(text));
                ui.set_serial_ok(false);
            });
        }
        Msg::Live(l) => {
            sh.last_live_ms.store(now_ms(), Ordering::Relaxed);
            {
                let mut st = sh.state.lock().unwrap();
                st.trend.push(l.epoch, l.freq);
                // l.window (the old hardware knob) is no longer used:
                // the Custom sliders set the window now
            }
            let status = state_label(l.level, l.high, false); // for the alert list: the level only
            let shown = state_label(l.level, l.high, l.dfdt); // for the lamp: DFDT wins, as in the old program
            note(sh, ui, |n| n.live(l.epoch, &l.time, l.freq, l.level, &status, l.dfdt, l.rocof));
            let sh = sh.clone();
            let fmt = |v: Option<f32>| v.map(|f| format!("{f:.3}")).unwrap_or_else(|| "—".into());
            let _ = ui.upgrade_in_event_loop(move |ui| {
                ui.set_fault_text(s(""));
                ui.set_serial_ok(true);
                ui.set_has_data(true);
                ui.set_temp_text(s(l.temp.map(|t| format!("{t:.0}°C")).unwrap_or_else(|| "--".into())));
                ui.set_fan_on(l.fan);
                ui.set_net_ok(l.net);
                ui.set_sim(l.sim);
                apply_readout(&ui, Some(l.freq));
                ui.set_dev_text(s(format!("{:+.3} Hz", l.freq - 50.0)));
                ui.set_status_text(s(shown));
                // DFDT uses the emergency colour (and pulses like an emergency)
                ui.set_level(if l.dfdt { 3 } else { l.level });
                ui.set_dfdt(l.dfdt);
                ui.set_rocof_text(s(format!("{:+.3}", l.rocof)));
                ui.set_min_text(s(fmt(l.min)));
                ui.set_min_time(s(l.min_time.as_deref().map(|t| format!("at {t}")).unwrap_or_default()));
                ui.set_max_text(s(fmt(l.max)));
                ui.set_max_time(s(l.max_time.as_deref().map(|t| format!("at {t}")).unwrap_or_default()));
                ui.set_avg_text(s(fmt(l.avg)));
                // Pause stops only the graph: the numbers, alerts and the recording go on
                if !ui.get_hold() {
                    refresh_trend(&ui, &sh);
                }
            });
        }
        Msg::Overlay { kind, start, end, mid, lo, hi } => {
            {
                let mut st = sh.state.lock().unwrap();
                let Some(k) = COMPARE.iter().position(|c| *c == kind) else { return };
                if !st.compare[k] {
                    return; // an old answer: that button was switched off meanwhile
                }
                st.overlays[k] = Some(trend::Overlay { start, end, mid, lo, hi, future_only: kind == "forecast" });
            }
            let sh = sh.clone();
            let _ = ui.upgrade_in_event_loop(move |ui| refresh_trend(&ui, &sh));
        }
        Msg::Sound { on, levels } => {
            let _ = ui.upgrade_in_event_loop(move |_| settings_ui::on_sound(on, &levels));
        }
        Msg::Reply { cmd, ok, text } => {
            let _ = ui.upgrade_in_event_loop(move |ui| {
                settings_ui::on_reply(&ui, cmd.as_deref().unwrap_or(""), ok, text.as_deref().unwrap_or(""))
            });
        }
        Msg::UploadResult { status, text } => {
            let _ = ui.upgrade_in_event_loop(move |ui| upload_ui::show_result(&ui, &status, &text));
        }
        Msg::Other => {}
    }
}

fn socket_thread(sh: Arc<Shared>, ui: slint::Weak<AppWindow>) {
    let path = std::env::var("FREQMON_SOCK").unwrap_or_else(|_| "/tmp/freqmon.sock".into());
    loop {
        match UnixStream::connect(&path) {
            Ok(stream) => {
                println!("connected to {path}");
                sh.connected.store(true, Ordering::Relaxed);
                *sh.writer.lock().unwrap() = stream.try_clone().ok();
                request_overlay(&sh); // after a reconnect, if a compare view is on
                let t = clock_now(&sh);
                note(&sh, &ui, |n| n.connected(&t));
                let _ = ui.upgrade_in_event_loop(|ui| ui.set_connected(true));
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    if let Some(msg) = protocol::parse_line(&line) {
                        handle(msg, &sh, &ui);
                    }
                }
                println!("backend closed the connection");
                *sh.writer.lock().unwrap() = None;
                sh.connected.store(false, Ordering::Relaxed);
                let t = clock_now(&sh);
                note(&sh, &ui, |n| n.disconnected(&t));
                let _ = ui.upgrade_in_event_loop(|ui| {
                    ui.set_connected(false);
                    ui.set_has_data(false);
                });
            }
            Err(_) => {} // backend not running yet: try again
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

// ------------------------------------------------------------------ clock --

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's algorithm,
/// so we don't need a date crate.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// Status text of the lamp: "Normal", "High alert", "Low warning", "High emergency", "DFDT".
fn state_label(level: i32, high: bool, dfdt: bool) -> String {
    if dfdt {
        return "DFDT".into();
    }
    let kind = match level {
        1 => "alert",
        2 => "warning",
        3 => "emergency",
        _ => return "Normal".into(),
    };
    format!("{} {kind}", if high { "High" } else { "Low" })
}

/// What a drawer button does.
fn run_action(ui: &AppWindow, sh: &Shared, what: &str) {
    use settings_ui::Purpose;
    match what {
        "upload" => upload_ui::open(ui, today_ymd(sh)),
        "settings" => settings_ui::open_password(ui, Purpose::Settings),
        "shutdown" => settings_ui::open_password(ui, Purpose::Power), // password first, then Shut down / Reboot
        "restart" => system_ui::restart_ui(),                         // the screen program only; the backend keeps running
        "history" => plot_ui::open(ui, today_ymd(sh), local_secs(sh)), // trend, bar chart + pie, or both
        "volume" => volume_ui::open(ui),
        "health" => health_ui::open(ui),
        "replay" => plot_ui::open_replay(ui, today_ymd(sh), local_secs(sh)), // pick a date range, then play it
        "usb export" => plot_ui::open_export(ui, today_ymd(sh), local_secs(sh)),
        "snapshot" => gallery_ui::snapshot(ui, local_secs(sh)),
        "gallery" => gallery_ui::open(ui),
        "wi-fi" => wifi_ui::open(ui),
        "date & time" => clock_ui::open(ui, local_secs(sh)),
        "about" => system_ui::open_about(ui),
        other => ui.set_toast_text(s(format!("{}: coming in the next step", title_case(other)))),
    }
}

/// Today's local date (year, month, day), from the backend's time zone.
fn today_ymd(sh: &Shared) -> (i64, u32, u32) {
    civil_from_days(local_secs(sh).div_euclid(86_400))
}

/// Wall-clock seconds now (seconds since 1970-01-01 00:00:00 local time).
fn local_secs(sh: &Shared) -> i64 {
    let tz = sh.state.lock().unwrap().tz.unwrap_or(0);
    now_ms() / 1000 + tz
}

fn clock_texts(epoch: i64, tz: i64) -> (String, String) {
    const DAYS: [&str; 7] = ["THU", "FRI", "SAT", "SUN", "MON", "TUE", "WED"];
    const MONTHS: [&str; 12] =
        ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    let t = epoch + tz;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60),
        format!("{} {:02} {} {}", DAYS[days.rem_euclid(7) as usize], d, MONTHS[(m - 1) as usize], y),
    )
}

// ------------------------------------------------------------------- main --

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    if std::env::var("FREQMON_FULLSCREEN").is_ok_and(|v| v == "1") {
        ui.window().set_fullscreen(true);
    }

    let sh = Arc::new(Shared {
        state: Mutex::new(State {
            trend: Trend::new(),
            limits: Limits::default(),
            tz: None,
            choice: 1,
            knob_start: 600,
            knob_end: 0,
            pinch0: (600, 0),
            notes: notes::Notes::new(),
            compare: [false; 3],
            overlays: [None, None, None],
            overlay_asked: 0,
        }),
        last_live_ms: AtomicI64::new(0),
        connected: AtomicBool::new(false),
        writer: Mutex::new(None),
    });

    apply_limits(&ui, &Limits::default());
    apply_custom(&ui, &sh);
    apply_readout(&ui, None);

    // drawer buttons (the hardware buttons call the same function)
    ui.on_action({
        let weak = ui.as_weak();
        let sh = sh.clone();
        move |what| {
            if let Some(ui) = weak.upgrade() {
                ui.set_drawer_open(false);
                run_action(&ui, &sh, &what);
            }
        }
    });

    // volume, Pi health, shutdown, gallery, Wi-Fi, date & time: these screens talk to the system, not the backend
    system_ui::wire(&ui);
    volume_ui::wire(&ui);
    health_ui::wire(&ui);
    replay_ui::wire(&ui);
    gallery_ui::wire(&ui);
    wifi_ui::wire(&ui);
    clock_ui::wire(
        &ui,
        {
            let sh = sh.clone();
            move || local_secs(&sh)
        },
        {
            let sh = sh.clone();
            Arc::new(move |off| sh.state.lock().unwrap().tz = Some(off))
        },
    );

    // password + settings window: the backend checks, saves and applies the values
    settings_ui::wire(&ui, {
        let sh = sh.clone();
        move |cmd| send_cmd(&sh, cmd)
    });

    // history plots: the UI reads the database itself
    plot_ui::wire(&ui);

    // cloud upload popup: the date goes to the backend, which does the upload
    upload_ui::wire(&ui, {
        let sh = sh.clone();
        move |cmd| send_cmd(&sh, cmd)
    });

    // touch: trend window chips
    ui.on_window_selected({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move |i| {
            {
                // 10 m / 1 h / 6 h / 24 h win over whatever the Custom sliders were set to:
                // start and end follow the chip
                let mut st = sh.state.lock().unwrap();
                st.choice = (i.max(0) as usize).min(WINDOWS.len() - 1);
                if st.choice > 0 {
                    st.knob_start = WINDOWS[st.choice];
                    st.knob_end = 0;
                }
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_window_choice(i);
                apply_custom(&ui, &sh);
                refresh_trend(&ui, &sh);
            }
            request_overlay(&sh); // new window size: new comparison range
        }
    });

    // pinch on the graph: zoom the time axis (the window becomes "Custom")
    ui.on_trend_pinch_started({
        let sh = sh.clone();
        move || {
            let mut st = sh.state.lock().unwrap();
            st.pinch0 = (st.knob_start, st.knob_end);
        }
    });
    ui.on_trend_pinch({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move |scale, f| {
            {
                let mut st = sh.state.lock().unwrap();
                let (s0, e0) = st.pinch0;
                let (s, e) = pinch_view(s0, e0, scale, f);
                st.knob_start = s;
                st.knob_end = e;
                st.choice = 0;
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_window_choice(0);
                apply_custom(&ui, &sh);
                refresh_trend(&ui, &sh);
            }
        }
    });

    // Custom chip: one floating slider with a start and an end thumb (inside the last 24 h).
    // Everything is applied while dragging; closing the panel only changes the chip's text.
    ui.on_custom_moved({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move |which, u| {
            {
                let mut st = sh.state.lock().unwrap();
                st.choice = 0;
                if which == 0 {
                    let e = st.knob_end;
                    st.knob_start = back_of(u).max(e + MIN_SPAN).min(DAY);
                } else {
                    let a = st.knob_start;
                    st.knob_end = back_of(u).min(a - MIN_SPAN).max(0);
                }
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_window_choice(0);
                apply_custom(&ui, &sh);
                refresh_trend(&ui, &sh);
            }
        }
    });
    ui.on_custom_step({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move |which, dir| {
            {
                let mut st = sh.state.lock().unwrap();
                st.choice = 0;
                // "-" moves the thumb left (earlier), "+" right (later)
                if which == 0 {
                    let d = step_of(st.knob_start);
                    st.knob_start = (st.knob_start - dir as i64 * d).max(st.knob_end + MIN_SPAN).min(DAY);
                } else {
                    let d = step_of(st.knob_end.max(1));
                    st.knob_end = (st.knob_end - dir as i64 * d).min(st.knob_start - MIN_SPAN).max(0);
                }
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_window_choice(0);
                apply_custom(&ui, &sh);
                refresh_trend(&ui, &sh);
            }
        }
    });

    // touch: Yesterday / 3-day / Forecast - each one is its own on/off switch
    ui.on_compare_selected({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move |i| {
            let on = {
                let mut st = sh.state.lock().unwrap();
                let k = ((i - 1).max(0) as usize).min(COMPARE.len() - 1);
                st.compare[k] = !st.compare[k];
                st.overlays[k] = None;
                st.compare
            };
            if let Some(ui) = weak.upgrade() {
                ui.set_show_yday(on[0]);
                ui.set_show_avg3(on[1]);
                ui.set_show_fc(on[2]);
                refresh_trend(&ui, &sh);
            }
            request_overlay(&sh);
        }
    });

    // 2 Hz housekeeping on the UI thread: clock, blink, "no data" detection,
    // and redraw the trend when the window size changed.
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), {
        let sh = sh.clone();
        let weak = ui.as_weak();
        let mut last_size = (0.0f32, 0.0f32);
        let mut toast_ticks = 0;
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let size = (ui.get_trend_w(), ui.get_trend_h());
            if size != last_size {
                last_size = size;
                refresh_trend(&ui, &sh);
            }
            let now = now_ms();
            ui.set_blink(!ui.get_blink());
            if !ui.get_toast_text().is_empty() {
                toast_ticks += 1;
                if toast_ticks >= 5 {
                    ui.set_toast_text(s(""));
                    toast_ticks = 0;
                }
            }
            ui.set_has_data(now - sh.last_live_ms.load(Ordering::Relaxed) < 3000);
            // keep the comparison curve moving with NOW: refresh it every
            // 1/60 of the window (10 s on 10 min, 24 min on 24 h)
            let due = {
                let st = sh.state.lock().unwrap();
                st.compare.iter().any(|&c| c) && now / 1000 - st.overlay_asked >= (st.window() / 60).max(10)
            };
            if due {
                request_overlay(&sh);
            }
            let tz = sh.state.lock().unwrap().tz;
            if let Some(tz) = tz {
                let (clock, date) = clock_texts(now / 1000, tz);
                ui.set_clock_text(s(clock));
                ui.set_date_text(s(date));
            }
        }
    });

    std::thread::spawn({
        let sh = sh.clone();
        let weak = ui.as_weak();
        move || socket_thread(sh, weak)
    });

    splash_handoff(); take_drm_master(); // kiosk boot: take the screen from the splash only now
    ui.run()
}

/// Kiosk boot hand-off (only when FREQMON_SPLASH_HANDOFF=1, set by freqmon-ui.service).
/// The splash keeps animating while the app loads the GPU driver and builds the
/// window. Just before the first frame, we ask Plymouth to quit and wait until it
/// has let go of the screen.
fn splash_handoff() {
    if std::env::var("FREQMON_SPLASH_HANDOFF").as_deref() != Ok("1") {
        return;
    }
    let pid_file = std::path::Path::new("/run/plymouth/pid");
    if !pid_file.exists() {
        return; // no splash running (e.g. the app was restarted)
    }
    let t0 = std::time::Instant::now();
    let _ = std::process::Command::new("/usr/bin/sudo")
        .args(["-n", "/usr/bin/plymouth", "quit", "--retain-splash"])
        .status();
    // plymouthd deletes its pid file after it has released the screen
    while pid_file.exists() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("splash hand-off took {} ms", t0.elapsed().as_millis());
}

/// Kiosk boot: the app opened /dev/dri/card0 while Plymouth still owned it,
/// so after Plymouth has gone we claim it ("DRM master") ourselves.
/// Plymouth may hold it a little longer while it exits, so we retry for up to 5 s.
/// Allowed only with CAP_SYS_ADMIN, which freqmon-ui.service gives the app.
fn take_drm_master() {
    if std::env::var("FREQMON_SPLASH_HANDOFF").as_deref() != Ok("1") {
        return;
    }
    extern "C" {
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }
    const DRM_IOCTL_SET_MASTER: std::ffi::c_ulong = 0x641e; // _IO('d', 0x1e)
    // every open file of ours that points to the screen device
    let mut fds = Vec::new();
    if let Ok(dir) = std::fs::read_dir("/proc/self/fd") {
        for entry in dir.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else { continue };
            if target.to_string_lossy().starts_with("/dev/dri/card") {
                if let Ok(fd) = entry.file_name().to_string_lossy().parse::<i32>() {
                    fds.push(fd);
                }
            }
        }
    }
    let t0 = std::time::Instant::now();
    loop {
        // 0 = we are master now; EBUSY = Plymouth has not let go yet
        let busy = fds.iter().filter(|&&fd| unsafe { ioctl(fd, DRM_IOCTL_SET_MASTER, 0) } != 0).count();
        if busy == 0 || t0.elapsed() > Duration::from_secs(5) {
            eprintln!("DRM master: {} of {} ok after {} ms", fds.len() - busy, fds.len(), t0.elapsed().as_millis());
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod knob_tests {
    use super::*;

    #[test]
    fn pinch_keeps_the_point_between_the_fingers() {
        // 10 minute window ending now, fingers in the middle, spread to double: 5 minutes, same middle
        assert_eq!(pinch_view(600, 0, 2.0, 0.5), (450, 150));
        // fingers at the right edge: the right edge stays "now"
        assert_eq!(pinch_view(600, 0, 2.0, 1.0), (300, 0));
        // pinching in never goes past "now" or beyond 24 h
        assert_eq!(pinch_view(80_000, 0, 0.5, 0.5), (DAY, 0));
        assert_eq!(pinch_view(3600, 0, 0.05, 1.0), (72_000, 0));
        // zooming in never gets shorter than a minute
        let (s, e) = pinch_view(600, 0, 1000.0, 0.5);
        assert!(s - e >= MIN_SPAN);
    }

    #[test]
    fn lamp_texts() {
        assert_eq!(state_label(0, true, false), "Normal");
        assert_eq!(state_label(1, true, false), "High alert");
        assert_eq!(state_label(2, false, false), "Low warning");
        assert_eq!(state_label(3, false, false), "Low emergency");
        assert_eq!(state_label(3, true, true), "DFDT");
    }

    #[test]
    fn custom_slider_runs_from_24h_ago_to_now() {
        assert_eq!(back_of(1.0), 0); // right end = now
        assert_eq!(back_of(0.0), DAY); // left end = 24 h ago
        assert!(back_of(0.5) > 10_000 && back_of(0.5) < 11_500); // about 3 h
        // the last minutes before now are easy to hit (700 px track: one pixel is a few seconds)
        assert!(back_of(1.0 - 3.0 / 700.0) < 20);
        for back in [60, 300, 600, 3600, 21_600, 43_200, DAY] {
            let again = back_of(u_of(back));
            assert!((again - back).abs() <= step_of(back), "{back} -> {again}");
        }
        assert_eq!((step_of(60), step_of(600), step_of(7200), step_of(50_000)), (10, 60, 300, 900));
    }

    #[test]
    fn labels() {
        assert_eq!(back_text(0), "now");
        assert_eq!(back_text(45), "-45 s");
        assert_eq!(back_text(600), "-10 min");
        assert_eq!(back_text(8100), "-2 h 15 m");
    }
}
