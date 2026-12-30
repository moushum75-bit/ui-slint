//! Volume: a slider (0 - 100 %) with - and + for the Pi's sound output.
//! PipeWire (`wpctl`) first, ALSA (`amixer`) as the fallback.
use std::cell::Cell;
use std::time::Duration;

use slint::ComponentHandle;

use crate::{sys, AppWindow, VolumeState};

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// "Volume: 0.45" / "Volume: 0.45 [MUTED]" -> 0.45
pub fn parse_wpctl(text: &str) -> Option<f32> {
    text.split_whitespace().skip_while(|w| *w != "Volume:").nth(1)?.parse::<f32>().ok()
}

/// "... [45%] [on]" -> 0.45
pub fn parse_amixer(text: &str) -> Option<f32> {
    let i = text.find('[')?;
    let j = text[i..].find("%]")? + i;
    text[i + 1..j].parse::<f32>().ok().map(|p| p / 100.0)
}

pub fn read_volume() -> Option<f32> {
    let env = sys::audio_env();
    if let Ok(o) = sys::run_env("wpctl", &["get-volume", SINK], Duration::from_secs(3), &env) {
        if o.code == 0 {
            if let Some(v) = parse_wpctl(&o.stdout) {
                return Some(v.clamp(0.0, 1.0));
            }
        }
    }
    for control in ["Master", "PCM", "Headphone"] {
        if let Ok(o) = sys::run_env("amixer", &["sget", control], Duration::from_secs(3), &env) {
            if let Some(v) = (o.code == 0).then(|| parse_amixer(&o.stdout)).flatten() {
                return Some(v.clamp(0.0, 1.0));
            }
        }
    }
    None
}

pub fn set_volume(frac: f32) -> Result<(), String> {
    let env = sys::audio_env();
    let f = frac.clamp(0.0, 1.0);
    if let Ok(o) = sys::run_env("wpctl", &["set-volume", SINK, &format!("{f:.2}")], Duration::from_secs(3), &env) {
        if o.code == 0 {
            return Ok(());
        }
    }
    let pct = format!("{}%", (f * 100.0).round() as i32);
    for control in ["Master", "PCM", "Headphone"] {
        if let Ok(o) = sys::run_env("amixer", &["-q", "sset", control, &pct], Duration::from_secs(3), &env) {
            if o.code == 0 {
                return Ok(());
            }
        }
    }
    Err("No sound output found (wpctl / amixer). Is PipeWire running for this user?".into())
}

thread_local! {
    static LAST: Cell<i32> = const { Cell::new(-1) }; // last percent sent to the system
}

pub fn open(ui: &AppWindow) {
    let st = ui.global::<VolumeState>();
    st.set_note("".into());
    st.set_open(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let v = read_volume();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let st = ui.global::<VolumeState>();
            match v {
                Some(v) => {
                    st.set_value(v);
                    LAST.with(|l| l.set((v * 100.0).round() as i32));
                }
                None => st.set_note("No sound output found (wpctl / amixer). Is PipeWire running for this user?".into()),
            }
        });
    });
}

fn apply(ui: &AppWindow, v: f32) {
    let st = ui.global::<VolumeState>();
    let pct = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    st.set_value(pct as f32 / 100.0);
    if LAST.with(|l| l.replace(pct)) == pct {
        return; // a drag sends many events: only changes go to the system
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        if let Err(e) = set_volume(pct as f32 / 100.0) {
            let _ = weak.upgrade_in_event_loop(move |ui| ui.global::<VolumeState>().set_note(e.into()));
        }
    });
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<VolumeState>();
    st.on_changed({
        let weak = ui.as_weak();
        move |v| {
            if let Some(ui) = weak.upgrade() {
                apply(&ui, v);
            }
        }
    });
    st.on_step({
        let weak = ui.as_weak();
        move |d| {
            if let Some(ui) = weak.upgrade() {
                let v = ui.global::<VolumeState>().get_value() + d as f32 * 0.05;
                apply(&ui, v);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_text() {
        assert_eq!(parse_wpctl("Volume: 0.45\n"), Some(0.45));
        assert_eq!(parse_wpctl("Volume: 1.00 [MUTED]"), Some(1.0));
        assert_eq!(parse_wpctl("nonsense"), None);
        assert_eq!(parse_amixer("  Front Left: Playback 29 [45%] [on]"), Some(0.45));
        assert_eq!(parse_amixer("no percent here"), None);
    }
}
