//! Replay: plays the stored readings of a date range at 1x .. 64x (ui/replay_window.slint).
//! The window shows the same things as the main window's top part: the state (High warning ...),
//! the frequency and the time, plus a graph coloured by status. The readings come from the
//! database (plot_ui::load); the speed buttons and Pause / Resume are in the status pill.
use std::cell::RefCell;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::hist::{self, Hist};
use crate::{cal, plot_ui, AppWindow, RefTag, ReplayState, Tick};

pub const SPEEDS: [f64; 7] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];
const TICK_MS: u64 = 250;

struct R {
    hist: Option<Hist>,
    pos: f64, // seconds from the start of the range
    speed: usize,
    playing: bool,
    timer: slint::Timer,
}

thread_local! {
    static R: RefCell<R> = RefCell::new(R { hist: None, pos: 0.0, speed: 0, playing: false, timer: slint::Timer::default() });
}

/// Length of the graph in replay seconds: 10 minutes up to 4x, longer when it runs faster.
pub fn window_secs(speed: f64) -> usize {
    (600.0 * (speed / 4.0).clamp(1.0, 16.0)) as usize
}

/// The reading at second `idx`, or the last one within 5 minutes before it (gaps in the data).
pub fn value_at(h: &Hist, idx: usize) -> Option<f32> {
    let idx = idx.min(h.vals.len().saturating_sub(1));
    (idx.saturating_sub(300)..=idx).rev().map(|i| h.vals[i]).find(|v| !v.is_nan())
}

fn span_text(secs: usize) -> String {
    if secs < 3600 { format!("{} min", secs / 60) } else { format!("{} h {:02} min", secs / 3600, (secs % 3600) / 60) }
}

/// "Sun 22 Nov 2026  10:42:17"
pub fn time_label(naive: i64) -> String {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let (y, m, d) = crate::civil_from_days(naive.div_euclid(86_400));
    let s = naive.rem_euclid(86_400);
    format!("{} {d:02} {} {y}  {:02}:{:02}:{:02}", DAYS[cal::weekday_mon0(y, m, d)], cal::MONTHS[(m - 1) as usize].get(..3).unwrap_or(""), s / 3600, (s % 3600) / 60, s % 60)
}

struct Frame {
    status: String,
    level: i32,
    freq: String,
    time: String,
    date: String,
    note: String,
    progress: f32,
    start_text: String,
    end_text: String,
    window_text: String,
    geo: Option<hist::Geo>,
    head_y: f32,
}

fn frame(r: &R, size: (f32, f32)) -> Option<Frame> {
    let h = r.hist.as_ref()?;
    let total = h.total_s();
    let idx = (r.pos.floor() as usize).min(total - 1);
    let (lim, dfdt_lim) = plot_ui::limits();
    let v = value_at(h, idx);
    let (mut level, high) = match v {
        Some(v) => (hist::level_of(v, &lim) as i32, v >= 50.0),
        None => (0, true),
    };
    let dfdt = match (v, idx.checked_sub(1).and_then(|i| value_at(h, i))) {
        (Some(a), Some(b)) => (a - b).abs() > dfdt_lim && !h.vals[idx].is_nan(),
        _ => false,
    };
    if dfdt {
        level = 3; // DFDT uses the emergency colour
    }
    let status = if v.is_some() { crate::state_label(level.min(3), high, dfdt) } else { "No data".into() };
    let speed = SPEEDS[r.speed];
    let wsec = window_secs(speed);
    let (w, hgt) = size;
    let (geo, head_y) = if w > 20.0 && hgt > 20.0 {
        let win = h.window(idx as i64 - wsec as i64 + 1, wsec);
        let g = hist::geometry_view(&win, 0, win.total_s(), w, hgt, Some(&lim));
        let hy = v.map(|v| ((g.yhi - v) / (g.yhi - g.ylo)).clamp(0.0, 1.0)).unwrap_or(-1.0);
        (Some(g), hy)
    } else {
        (None, -1.0)
    };
    Some(Frame {
        status,
        level,
        freq: v.map(|v| format!("{v:.3} Hz")).unwrap_or_else(|| "--".into()),
        time: time_label(h.start + idx as i64).split_once("  ").map(|x| x.1.to_string()).unwrap_or_default(),
        date: time_label(h.start + idx as i64).split_once("  ").map(|x| x.0.to_string()).unwrap_or_default(),
        note: format!("Speed {}x  -  {} range", speed as i32, span_text(total)),
        progress: idx as f32 / (total.max(2) - 1) as f32,
        start_text: cal::fmt_naive(h.start)[11..].to_string(),
        end_text: cal::fmt_naive(h.start + total as i64 - 1)[11..].to_string(),
        window_text: format!("last {} of replay time", span_text(wsec)),
        geo,
        head_y,
    })
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Put the current second on the screen.
fn update(ui: &AppWindow) {
    let st = ui.global::<ReplayState>();
    let size = (st.get_plot_w(), st.get_plot_h());
    let Some(f) = R.with(|r| frame(&r.borrow(), size)) else { return };
    st.set_status_text(f.status.into());
    st.set_level(f.level);
    st.set_freq_text(f.freq.into());
    st.set_time_text(f.time.into());
    st.set_date_text(f.date.into());
    st.set_note_text(f.note.into());
    st.set_progress(f.progress);
    st.set_start_text(f.start_text.into());
    st.set_end_text(f.end_text.into());
    st.set_window_text(f.window_text.into());
    st.set_head_y(f.head_y);
    if let Some(g) = f.geo {
        st.set_grid(g.grid.into());
        st.set_ref_line(g.refl.into());
        let [alert, warning, emergency] = g.limits;
        st.set_lim_alert(alert.into());
        st.set_lim_warning(warning.into());
        st.set_lim_emergency(emergency.into());
        st.set_tags(model(g.tags.into_iter().map(|(pos, t, level, high)| RefTag { pos, text: t.into(), level: level as i32, high }).collect()));
        st.set_area(g.area.into());
        st.set_lines(model(g.lines.iter().map(|l| SharedString::from(l.as_str())).collect()));
        let ticks = |v: Vec<(f32, String)>| model(v.into_iter().map(|(pos, t)| Tick { pos, text: t.into() }).collect());
        st.set_xticks(ticks(g.xticks));
        st.set_yticks(ticks(g.yticks));
    }
}

fn tick(ui: &AppWindow) {
    let moved = R.with(|r| {
        let mut r = r.borrow_mut();
        if !r.playing {
            return false;
        }
        let last = r.hist.as_ref().map(|h| h.total_s() as f64 - 1.0).unwrap_or(0.0);
        r.pos += TICK_MS as f64 / 1000.0 * SPEEDS[r.speed];
        if r.pos >= last {
            r.pos = last;
            r.playing = false; // the end: the button shows Resume (play again)
        }
        true
    });
    if moved {
        let playing = R.with(|r| r.borrow().playing);
        ui.global::<ReplayState>().set_playing(playing);
        update(ui);
    } else if ui.global::<ReplayState>().get_head_y() < 0.0 && ui.global::<ReplayState>().get_plot_w() > 20.0 {
        update(ui); // the plot got its size after the first frame
    }
}

/// The limits were changed in the settings: redraw an open replay (also when it is paused).
pub fn refresh(ui: &AppWindow) {
    if ui.global::<ReplayState>().get_open() {
        update(ui);
    }
}

/// Start playing `h` (the readings of the chosen range).
pub fn begin(ui: &AppWindow, h: Hist, range_text: String) {
    R.with(|r| {
        let mut r = r.borrow_mut();
        r.hist = Some(h);
        r.pos = 0.0;
        r.speed = 0;
        r.playing = true;
        let weak = ui.as_weak();
        r.timer.start(slint::TimerMode::Repeated, Duration::from_millis(TICK_MS), move || {
            if let Some(ui) = weak.upgrade() {
                tick(&ui);
            }
        });
    });
    let st = ui.global::<ReplayState>();
    st.set_range_text(range_text.into());
    st.set_speed_index(0);
    st.set_playing(true);
    st.set_head_y(-1.0);
    st.set_open(true);
    update(ui);
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<ReplayState>();
    st.on_speed({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            R.with(|r| r.borrow_mut().speed = (i.max(0) as usize).min(SPEEDS.len() - 1));
            ui.global::<ReplayState>().set_speed_index(i.clamp(0, 6));
            update(&ui);
        }
    });
    st.on_toggle({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let playing = R.with(|r| {
                let mut r = r.borrow_mut();
                let last = r.hist.as_ref().map(|h| h.total_s() as f64 - 1.0).unwrap_or(0.0);
                if !r.playing && r.pos >= last {
                    r.pos = 0.0; // at the end: Resume plays it again
                }
                r.playing = !r.playing;
                r.playing
            });
            ui.global::<ReplayState>().set_playing(playing);
            update(&ui);
        }
    });
    st.on_seek({
        let weak = ui.as_weak();
        move |f| {
            let Some(ui) = weak.upgrade() else { return };
            R.with(|r| {
                let mut r = r.borrow_mut();
                let last = r.hist.as_ref().map(|h| h.total_s() as f64 - 1.0).unwrap_or(0.0);
                r.pos = (f as f64).clamp(0.0, 1.0) * last;
            });
            update(&ui);
        }
    });
    st.on_closed(|| {
        R.with(|r| {
            let mut r = r.borrow_mut();
            r.timer.stop();
            r.playing = false;
            r.hist = None; // frees the readings
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_length_follows_the_speed() {
        assert_eq!((window_secs(1.0), window_secs(4.0), window_secs(8.0), window_secs(64.0)), (600, 600, 1200, 9600));
        assert_eq!(span_text(600), "10 min");
        assert_eq!(span_text(9600), "2 h 40 min");
    }

    #[test]
    fn value_uses_the_last_reading_across_short_gaps() {
        let start = cal::naive_secs((2026, 11, 22), 10, 0, 0);
        let mut h = Hist::new(start, start + 999);
        h.add(start + 100, 50.2);
        assert_eq!(value_at(&h, 100), Some(50.2));
        assert_eq!(value_at(&h, 250), Some(50.2)); // 150 s later, still the last reading
        assert_eq!(value_at(&h, 600), None); // more than 5 minutes: no data
        assert_eq!(value_at(&h, 50), None);
    }

    #[test]
    fn time_text() {
        assert_eq!(time_label(cal::naive_secs((2026, 11, 22), 10, 42, 17)), "Sun 22 Nov 2026  10:42:17");
    }
}
