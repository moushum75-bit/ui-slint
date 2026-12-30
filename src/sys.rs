//! Small helpers for the Pi: run a program with a time limit, the addresses of this
//! computer, and the few facts the backend tells us in its hello message.
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static HELLO: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));

/// From the backend's hello message: gallery folder and meter id (config.py).
pub fn set_hello(gallery: Option<String>, meter_id: Option<String>) {
    let mut h = HELLO.lock().unwrap();
    if gallery.is_some() {
        h.0 = gallery;
    }
    if meter_id.is_some() {
        h.1 = meter_id;
    }
}

/// Folder of the saved PNGs. FREQMON_GALLERY overrides the backend's GALLERY_DIR.
pub fn gallery_dir() -> PathBuf {
    std::env::var("FREQMON_GALLERY")
        .ok()
        .or_else(|| HELLO.lock().unwrap().0.clone())
        .unwrap_or_else(|| "/home/rbd/Motiur/Gallery".into())
        .into()
}

pub fn meter_id() -> String {
    HELLO.lock().unwrap().1.clone().unwrap_or_else(|| "(not known yet)".into())
}

/// The UI's own small settings folder (small files of this program).
pub fn state_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/rbd".into());
    PathBuf::from(home).join(".config").join("freqmon-ui")
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run `prog args...` (no shell) and wait at most `limit`. Never blocks longer.
pub fn run(prog: &str, args: &[&str], limit: Duration) -> Result<Out, String> {
    run_env(prog, args, limit, &[])
}

/// The same with extra environment variables.
pub fn run_env(prog: &str, args: &[&str], limit: Duration, envs: &[(&str, String)]) -> Result<Out, String> {
    let mut child = Command::new(prog)
        .args(args)
        .envs(envs.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {prog}: {e}"))?;
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t0.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{prog} did not finish in {} s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok(Out {
        code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    })
}

/// `sudo -n prog args`: works only where /etc/sudoers.d/freqmon allows it (deploy/freqmon-sudoers).
pub fn sudo(prog: &str, args: &[&str], limit: Duration) -> Result<Out, String> {
    let mut a = vec!["-n", prog];
    a.extend_from_slice(args);
    run("sudo", &a, limit)
}

/// sudo or polkit said no (the permissions are not installed yet).
pub fn is_denied(stderr: &str) -> bool {
    let t = stderr.to_lowercase();
    ["password is required", "not allowed", "may not run sudo", "a terminal is required", "not in the sudoers",
     "interactive authentication required", "access denied", "not authorized", "authentication is required"]
        .iter()
        .any(|p| t.contains(p))
}

/// What to tell the user when `is_denied`.
pub const INSTALL_HINT: &str = "Not allowed yet. Run once on the Pi:  sudo ./deploy/install-permissions.sh  (in the ui-slint folder), then try again.";

/// Run a command that needs more rights than user rbd has: first through the sudoers rule
/// (`sudo -n`), then directly (polkit may allow it). The caller shows INSTALL_HINT if both are refused.
pub fn privileged(prog: &str, args: &[&str], limit: Duration) -> Result<Out, String> {
    match sudo(prog, args, limit) {
        Ok(o) if o.code == 0 => Ok(o),
        Ok(o) if is_denied(&o.stderr) => run(prog, args, limit),
        other => other,
    }
}

/// ("wlan0", "192.168.1.50") for every global IPv4 address.
pub fn ip_addresses() -> Vec<(String, String)> {
    match run("ip", &["-4", "-o", "addr", "show", "scope", "global"], Duration::from_secs(3)) {
        Ok(o) => parse_ip_addr(&o.stdout),
        Err(_) => Vec::new(),
    }
}

pub fn parse_ip_addr(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            let iface = t.get(1)?.trim_end_matches(':').to_string();
            let i = t.iter().position(|x| *x == "inet")?;
            let ip = t.get(i + 1)?.split('/').next()?.to_string();
            Some((iface, ip))
        })
        .collect()
}

/// PipeWire / ALSA tools find the user's sound server through XDG_RUNTIME_DIR; a service has none.
pub fn audio_env() -> Vec<(&'static str, String)> {
    use std::os::unix::fs::MetadataExt;
    if std::env::var_os("XDG_RUNTIME_DIR").is_some() {
        return Vec::new();
    }
    let uid = std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(1000);
    vec![("XDG_RUNTIME_DIR", format!("/run/user/{uid}"))]
}

pub fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_lines() {
        let t = "2: eth0    inet 192.168.0.50/24 brd 192.168.0.255 scope global dynamic noprefixroute eth0\n\
                 3: wlan0    inet 10.0.0.7/24 brd 10.0.0.255 scope global noprefixroute wlan0\n";
        assert_eq!(parse_ip_addr(t), vec![("eth0".into(), "192.168.0.50".into()), ("wlan0".into(), "10.0.0.7".into())]);
    }

    #[test]
    fn denied_texts() {
        assert!(is_denied("sudo: a password is required"));
        assert!(is_denied("Failed to set time: Interactive authentication required."));
        assert!(!is_denied("Failed to set time: Automatic time synchronization is enabled"));
    }

    #[test]
    fn run_has_a_time_limit() {
        assert_eq!(run("echo", &["hi"], Duration::from_secs(2)).unwrap().stdout.trim(), "hi");
        assert!(run("sleep", &["5"], Duration::from_millis(300)).is_err());
        assert!(run("/nonexistent/prog", &[], Duration::from_secs(1)).is_err());
    }
}
