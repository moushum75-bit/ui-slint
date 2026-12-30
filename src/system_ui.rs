//! About, Shutdown / Reboot and the front-end restart (ui/tools_dialogs.slint).
use std::time::Duration;

use slint::ComponentHandle;

use crate::{sys, AboutState, AppWindow, PowerState};

pub fn open_about(ui: &AppWindow) {
    ui.global::<AboutState>().set_open(true);
}

/// Shutdown button, after the password: choose Shut down or Reboot.
pub fn open_power(ui: &AppWindow) {
    ui.global::<PowerState>().set_phase(1);
}

/// Restart button: only the screen program restarts; the backend keeps running (meter, alarms, database).
/// The program replaces itself with a fresh copy (exec, same process id), so it works however it was
/// started: by systemd, by cage, from the desktop, from autostart or from a terminal.
pub fn restart_ui() -> ! {
    use std::os::unix::process::CommandExt;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(exe) = own_program() {
        close_on_exec(); // the new copy must be able to open the display again
        let err = std::process::Command::new(&exe).args(&args).exec(); // returns only if it failed
        eprintln!("restart: cannot start {}: {err}", exe.display());
    }
    std::process::exit(1); // under systemd (Restart=always) it is started again
}

/// The file of this program. If it was replaced while running (an update), Linux reports
/// "name (deleted)": the new file under the same name is the one to start.
fn own_program() -> Option<std::path::PathBuf> {
    let p = std::env::current_exe().ok()?;
    let text = p.to_string_lossy();
    Some(match text.strip_suffix(" (deleted)") {
        Some(real) => real.into(),
        None => p,
    })
}

/// Mark every open file except stdin/out/err "close on exec" (display, touch and socket handles).
fn close_on_exec() {
    extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return };
    for fd in dir.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<i32>().ok())) {
        if fd > 2 {
            unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
        }
    }
}

fn power(ui: &AppWindow, what: &'static str, text: &str) {
    let st = ui.global::<PowerState>();
    st.set_msg(text.into());
    st.set_phase(2);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let problem = match sys::privileged("systemctl", &[what], Duration::from_secs(20)) {
            Ok(o) if o.code == 0 => return, // the Pi goes down now
            Ok(o) if sys::is_denied(&o.stderr) => sys::INSTALL_HINT.to_string(),
            Ok(o) => o.stderr.trim().to_string(),
            Err(e) => e,
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.global::<PowerState>().set_phase(0);
            ui.set_toast_text(format!("Cannot {what}: {problem}").into());
        });
    });
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<PowerState>();
    st.on_shutdown({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                power(&ui, "poweroff", "Shutting down ...\nYou can switch the power off when the screen is dark.");
            }
        }
    });
    st.on_reboot({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                power(&ui, "reboot", "Rebooting the Pi ...");
            }
        }
    });
}
