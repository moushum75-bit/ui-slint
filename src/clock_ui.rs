//! Date & time: set the clock, the time zone and "automatic time" with `timedatectl`.
//! Needs /etc/sudoers.d/freqmon (deploy/freqmon-sudoers); no password in the UI.
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::cal::{self, Ymd};
use crate::{sys, AppWindow, ClockState};

const FAR: Ymd = (9999, 12, 31); // any date may be chosen (calendar "today" limit off)

struct C {
    shown: (i64, u32),
    sel: Ymd,
    times: [i32; 3],
    ntp: bool,
    tz: String,
    orig_tz: String,
    orig_ntp: bool,
    zones: Vec<String>,
}

thread_local! {
    static C: RefCell<C> = RefCell::new(C { shown: (1970, 1), sel: (1970, 1, 1), times: [0; 3], ntp: false, tz: String::new(),
        orig_tz: String::new(), orig_ntp: false, zones: Vec::new() });
    static TIMER: slint::Timer = slint::Timer::default();
}

/// "Timezone=Asia/Dhaka\nNTP=yes" (timedatectl show) -> (zone, ntp)
pub fn parse_show(text: &str) -> (String, bool) {
    let (mut tz, mut ntp) = (String::new(), false);
    for l in text.lines() {
        if let Some(v) = l.strip_prefix("Timezone=") {
            tz = v.trim().to_string();
        } else if let Some(v) = l.strip_prefix("NTP=") {
            ntp = v.trim() == "yes";
        }
    }
    (tz, ntp)
}

/// "+0600" / "-0330" (date +%z) -> seconds east of UTC
pub fn parse_offset(z: &str) -> Option<i64> {
    let z = z.trim();
    let (sign, rest) = match z.as_bytes().first()? {
        b'+' => (1, &z[1..]),
        b'-' => (-1, &z[1..]),
        _ => return None,
    };
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(sign * (rest[0..2].parse::<i64>().ok()? * 3600 + rest[2..4].parse::<i64>().ok()? * 60))
}

fn read_system() -> (String, bool, Vec<String>) {
    let (mut tz, ntp) = sys::run("timedatectl", &["show", "-p", "Timezone", "-p", "NTP"], Duration::from_secs(4))
        .map(|o| parse_show(&o.stdout))
        .unwrap_or_default();
    if tz.is_empty() {
        tz = std::fs::read_to_string("/etc/timezone").map(|s| s.trim().to_string()).unwrap_or_default();
    }
    let mut zones: Vec<String> = sys::run("timedatectl", &["list-timezones"], Duration::from_secs(4))
        .map(|o| o.stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default();
    if zones.is_empty() && !tz.is_empty() {
        zones.push(tz.clone());
    }
    (tz, ntp, zones)
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn push(ui: &AppWindow) {
    C.with(|c| {
        let c = c.borrow();
        let st = ui.global::<ClockState>();
        st.set_date_text(cal::fmt(c.sel).into());
        st.set_times(model(c.times.to_vec()));
        st.set_ntp(c.ntp);
        st.set_tz(c.tz.as_str().into());
        st.set_zone_index(c.zones.iter().position(|z| *z == c.tz).map(|i| i as i32).unwrap_or(-1));
        st.set_cal_title(cal::title(c.shown).into());
        st.set_cal_next(c.shown < (FAR.0, FAR.1));
        st.set_cal_days(model(cal::cells(c.shown, c.sel, FAR)));
    });
}

pub fn open(ui: &AppWindow, now: i64) {
    let (tz, ntp, zones) = read_system();
    C.with(|c| {
        let mut c = c.borrow_mut();
        let (day, s) = (now.div_euclid(86_400), now.rem_euclid(86_400));
        c.sel = crate::civil_from_days(day);
        c.shown = (c.sel.0, c.sel.1);
        c.times = [(s / 3600) as i32, ((s % 3600) / 60) as i32, (s % 60) as i32];
        c.ntp = ntp;
        c.orig_ntp = ntp;
        c.orig_tz = tz.clone();
        c.tz = tz.clone();
        c.zones = zones.clone();
    });
    let st = ui.global::<ClockState>();
    st.set_zones(model(zones.iter().map(|z| SharedString::from(z.as_str())).collect()));
    st.set_now_text(format!("{}  {}", cal::fmt_naive(now), tz).into());
    st.set_open_pick(0);
    st.set_phase(1);
    push(ui);
}

fn explain(stderr: &str) -> String {
    let t = stderr.trim();
    if sys::is_denied(t) {
        sys::INSTALL_HINT.into()
    } else if t.is_empty() {
        "The command failed.".into()
    } else {
        t.to_string()
    }
}

/// Send the new settings to the system. Runs on a worker thread. Ok(text) / Err(text)
fn apply(ntp: bool, orig_ntp: bool, tz: &str, orig_tz: &str, date_time: &str) -> Result<String, String> {
    let step = |args: &[&str]| -> Result<(), String> {
        match sys::privileged("timedatectl", args, Duration::from_secs(15)) {
            Ok(o) if o.code == 0 => Ok(()),
            Ok(o) => Err(explain(&o.stderr)),
            Err(e) => Err(e),
        }
    };
    if ntp != orig_ntp || ntp {
        step(&["set-ntp", if ntp { "true" } else { "false" }])?;
    }
    if tz != orig_tz && !tz.is_empty() {
        step(&["set-timezone", tz])?;
    }
    if !ntp {
        step(&["set-time", date_time])?;
    }
    let mut text = if ntp { "Automatic time is on.".to_string() } else { format!("Clock set to {date_time}.") };
    if tz != orig_tz {
        text.push_str(&format!("\nTime zone: {tz}.\nPress Restart > Restart program so every part uses the new time zone."));
    }
    Ok(text)
}

pub fn wire(ui: &AppWindow, now: impl Fn() -> i64 + 'static, set_tz: Arc<dyn Fn(i64) + Send + Sync>) {
    let st = ui.global::<ClockState>();

    // the "Now:" line ticks while the window is open
    TIMER.with(|t| {
        let weak = ui.as_weak();
        t.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            let Some(ui) = weak.upgrade() else { return };
            let st = ui.global::<ClockState>();
            if st.get_phase() == 1 {
                let tz = C.with(|c| c.borrow().orig_tz.clone());
                st.set_now_text(format!("{}  {}", cal::fmt_naive(now()), tz).into());
            }
        });
    });

    st.on_toggle_ntp({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            C.with(|c| {
                let mut c = c.borrow_mut();
                c.ntp = !c.ntp;
            });
            push(&ui);
        }
    });
    st.on_cal_step({
        let weak = ui.as_weak();
        move |by| {
            let Some(ui) = weak.upgrade() else { return };
            C.with(|c| {
                let mut c = c.borrow_mut();
                c.shown = cal::step(c.shown, by, FAR);
            });
            push(&ui);
        }
    });
    st.on_cal_pick({
        let weak = ui.as_weak();
        move |d| {
            let Some(ui) = weak.upgrade() else { return };
            C.with(|c| {
                let mut c = c.borrow_mut();
                c.sel = (c.shown.0, c.shown.1, d.clamp(1, 31) as u32);
            });
            push(&ui);
        }
    });
    st.on_time_pick({
        let weak = ui.as_weak();
        move |i, v| {
            let Some(ui) = weak.upgrade() else { return };
            C.with(|c| {
                if let Some(t) = c.borrow_mut().times.get_mut(i as usize) {
                    *t = v;
                }
            });
            push(&ui);
        }
    });
    st.on_zone_pick({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            C.with(|c| {
                let mut c = c.borrow_mut();
                if let Some(z) = c.zones.get(i.max(0) as usize).cloned() {
                    c.tz = z;
                }
            });
            push(&ui);
        }
    });
    st.on_cancel({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<ClockState>().set_open_pick(0);
                ui.global::<ClockState>().set_phase(0);
            }
        }
    });
    st.on_apply({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let (ntp, orig_ntp, tz, orig_tz, dt) = C.with(|c| {
                let c = c.borrow();
                let dt = cal::fmt_naive(cal::naive_secs(c.sel, c.times[0], c.times[1], c.times[2]));
                (c.ntp, c.orig_ntp, c.tz.clone(), c.orig_tz.clone(), dt)
            });
            ui.global::<ClockState>().set_phase(2);
            let weak = ui.as_weak();
            let set_tz = set_tz.clone();
            std::thread::spawn(move || {
                let r = apply(ntp, orig_ntp, &tz, &orig_tz, &dt);
                if r.is_ok() {
                    if let Some(off) = sys::run("date", &["+%z"], Duration::from_secs(2)).ok().and_then(|o| parse_offset(&o.stdout)) {
                        set_tz(off); // the screen's clock follows the new time zone at once
                    }
                }
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let st = ui.global::<ClockState>();
                    if st.get_phase() != 2 {
                        // the box was closed with its X: the result still matters
                        let t = match &r { Ok(t) => t.replace('\n', "  "), Err(e) => format!("Clock: {e}") };
                        return ui.set_toast_text(t.into());
                    }
                    let (ok, title, text) = match r {
                        Ok(t) => (true, "Saved", t),
                        Err(e) => (false, "Could not set the clock", e),
                    };
                    C.with(|c| {
                        let mut c = c.borrow_mut();
                        if ok {
                            c.orig_tz = c.tz.clone();
                            c.orig_ntp = c.ntp;
                        }
                    });
                    st.set_msg_ok(ok);
                    st.set_msg_title(title.into());
                    st.set_msg_text(text.into());
                    st.set_phase(3);
                });
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timedatectl_text() {
        assert_eq!(parse_show("Timezone=Asia/Dhaka\nNTP=yes\n"), ("Asia/Dhaka".into(), true));
        assert_eq!(parse_show("NTP=no\nTimezone=UTC"), ("UTC".into(), false));
        assert_eq!(parse_offset("+0600\n"), Some(21_600));
        assert_eq!(parse_offset("-0330"), Some(-12_600));
        assert_eq!(parse_offset("Asia"), None);
    }

    #[test]
    fn sudo_errors_are_explained() {
        assert!(explain("sudo: a password is required").contains("install-permissions"));
        assert_eq!(explain("Failed to set time: Automatic time synchronization is enabled").starts_with("Failed"), true);
    }
}
