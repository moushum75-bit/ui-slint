//! Wi-Fi: list the networks, connect (with a password if needed). Uses NetworkManager's `nmcli`.
//! The user rbd needs no sudo for this on Raspberry Pi OS (group netdev).
use std::cell::RefCell;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::sys;
use crate::{AppWindow, WifiNet, WifiState};

#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub ssid: String,
    pub signal: i32,
    pub secure: bool,
    pub active: bool,
    pub saved: bool,
}

/// Split one `nmcli -t` line at the colons that are not escaped (`\:`), and unescape.
pub fn split_terse(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                if let Some(n) = it.next() {
                    out.last_mut().unwrap().push(n);
                }
            }
            ':' => out.push(String::new()),
            _ => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev wifi list` -> networks, connected first, then by signal.
pub fn parse_list(text: &str) -> Vec<Net> {
    let mut nets: Vec<Net> = Vec::new();
    for l in text.lines() {
        let f = split_terse(l);
        if f.len() < 4 || f[1].trim().is_empty() {
            continue;
        }
        let n = Net {
            ssid: f[1].clone(),
            signal: f[2].trim().parse().unwrap_or(0),
            secure: !(f[3].trim().is_empty() || f[3].trim() == "--"),
            active: f[0].trim() == "*",
            saved: false,
        };
        match nets.iter_mut().find(|x| x.ssid == n.ssid) {
            Some(old) => {
                old.active |= n.active;
                old.signal = old.signal.max(n.signal);
            }
            None => nets.push(n),
        }
    }
    nets.sort_by(|a, b| b.active.cmp(&a.active).then(b.signal.cmp(&a.signal)));
    nets
}

/// Names of the saved connections (`nmcli -t -f NAME connection show`).
pub fn saved_names(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| split_terse(l).into_iter().next()).filter(|n| !n.is_empty()).collect()
}

fn friendly(stderr: &str) -> String {
    let t = stderr.trim();
    if sys::is_denied(t) {
        sys::INSTALL_HINT.into()
    } else if wrong_password(t) {
        "The password is wrong.".into()
    } else if t.contains("No network with SSID") {
        "That network is not in range any more. Scan again.".into()
    } else if t.is_empty() {
        "The connection failed.".into()
    } else {
        t.trim_start_matches("Error: ").to_string()
    }
}

fn wrong_password(stderr: &str) -> bool {
    stderr.contains("Secrets were required") || stderr.contains("802-11-wireless-security") || stderr.contains("(7)")
}

struct W {
    nets: Vec<Net>,
    pick: Option<Net>,
    pw: String,
    ssid_text: String,
    hidden: bool,
    forget: Option<Net>,
    gen: u64,
}

thread_local! {
    static W: RefCell<W> = RefCell::new(W { nets: Vec::new(), pick: None, pw: String::new(), ssid_text: String::new(), hidden: false, forget: None, gen: 0 });
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn current_ip() -> String {
    sys::ip_addresses().into_iter().find(|(i, _)| i.starts_with("wl")).map(|(_, a)| a).unwrap_or_default()
}

fn show_message(ui: &AppWindow, ok: bool, title: &str, text: String) {
    let st = ui.global::<WifiState>();
    st.set_msg_ok(ok);
    st.set_msg_title(title.into());
    st.set_msg_text(text.into());
    st.set_phase(4);
}

fn apply_list(ui: &AppWindow, nets: Vec<Net>, error: Option<String>) {
    let st = ui.global::<WifiState>();
    let ip = current_ip();
    let status = match (&error, nets.iter().find(|n| n.active)) {
        (Some(e), _) => e.clone(),
        (None, Some(n)) => format!("Connected to {}   {}", n.ssid, ip),
        (None, None) => "Not connected".into(),
    };
    st.set_status(status.into());
    st.set_nets(model(
        nets.iter().map(|n| WifiNet { ssid: n.ssid.as_str().into(), signal: n.signal, secure: n.secure, active: n.active, saved: n.saved }).collect(),
    ));
    W.with(|w| w.borrow_mut().nets = nets);
}

/// Scan in the background (takes a few seconds), then fill the list.
fn scan(ui: &AppWindow) {
    let gen = W.with(|w| {
        let mut w = w.borrow_mut();
        w.gen += 1;
        w.gen
    });
    ui.global::<WifiState>().set_status("Scanning ...".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = sys::run("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list", "--rescan", "yes"], Duration::from_secs(25));
        let saved = sys::run("nmcli", &["-t", "-f", "NAME", "connection", "show"], Duration::from_secs(5)).map(|o| saved_names(&o.stdout)).unwrap_or_default();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if W.with(|w| w.borrow().gen) != gen {
                return;
            }
            match r {
                Ok(o) if o.code == 0 => {
                    let mut nets = parse_list(&o.stdout);
                    for n in nets.iter_mut() {
                        n.saved = saved.contains(&n.ssid);
                    }
                    apply_list(&ui, nets, None)
                }
                Ok(o) => apply_list(&ui, Vec::new(), Some(friendly(&o.stderr))),
                Err(e) if e.contains("cannot run") => apply_list(&ui, Vec::new(), Some("nmcli not found: Wi-Fi needs NetworkManager".into())),
                Err(e) => apply_list(&ui, Vec::new(), Some(e)),
            }
        });
    });
}

fn wifi_is_enabled() -> bool {
    sys::run("nmcli", &["radio", "wifi"], Duration::from_secs(5))
        .map(|o| o.code == 0 && o.stdout.trim().eq_ignore_ascii_case("enabled"))
        .unwrap_or(false)
}

pub fn open(ui: &AppWindow) {
    W.with(|w| w.borrow_mut().hidden = false);
    ui.global::<WifiState>().set_phase(1);
    ui.global::<WifiState>().set_nets(model(Vec::new()));
    scan(ui);
}

fn ask_password(ui: &AppWindow, net: &Net, error: &str) {
    W.with(|w| {
        let mut w = w.borrow_mut();
        w.pw.clear();
        w.pick = Some(net.clone());
    });
    let st = ui.global::<WifiState>();
    st.set_ssid(net.ssid.as_str().into());
    st.set_pw_error(error.into());
    st.set_pw_count(0);
    st.set_pw_text("".into());
    st.set_phase(2);
}

fn connect(ui: &AppWindow, net: Net, password: Option<String>, hidden: bool) {
    let st = ui.global::<WifiState>();
    st.set_busy_text(format!("Connecting to {} ...", net.ssid).into());
    st.set_phase(3);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let mut args = vec!["-w", "30", "dev", "wifi", "connect", net.ssid.as_str()];
        if let Some(p) = password.as_deref() {
            args.extend(["password", p]);
        }
        if hidden {
            args.extend(["hidden", "yes"]);
        }
        let r = sys::run("nmcli", &args, Duration::from_secs(40));
        let wrong = matches!(&r, Ok(o) if o.code != 0 && wrong_password(&o.stderr));
        if wrong {
            // a saved profile with an old password would fail again: remove it, the user types the password anew
            let _ = sys::run("nmcli", &["connection", "delete", "id", net.ssid.as_str()], Duration::from_secs(10));
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let still_open = ui.global::<WifiState>().get_phase() == 3; // the user may have closed the window meanwhile
            let (ok, title, text) = match &r {
                Ok(o) if o.code == 0 => (true, "Connected", format!("Connected to {}\n{}", net.ssid, current_ip())),
                Ok(o) => (false, "Could not connect", friendly(&o.stderr)),
                Err(e) => (false, "Could not connect", e.clone()),
            };
            if !still_open {
                return ui.set_toast_text(format!("Wi-Fi: {text}").replace('\n', "  ").into());
            }
            if wrong && net.secure {
                return ask_password(&ui, &net, "The password was wrong. Enter it again.");
            }
            show_message(&ui, ok, title, text);
        });
    });
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<WifiState>();
    st.on_scan({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                scan(&ui);
            }
        }
    });
    st.on_toggle_wifi({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let enable = !ui.global::<WifiState>().get_wifi_enabled();
            ui.global::<WifiState>().set_status(if enable { "Turning Wi-Fi on ..." } else { "Turning Wi-Fi off ..." }.into());
            ui.global::<WifiState>().set_nets(model(Vec::new()));
            ui.global::<WifiState>().set_phase(3);
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let arg = if enable { "on" } else { "off" };
                let result = sys::run("nmcli", &["radio", "wifi", arg], Duration::from_secs(15));
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    match result {
                        Ok(o) if o.code == 0 => {
                            ui.global::<WifiState>().set_wifi_enabled(enable);
                            ui.global::<WifiState>().set_phase(1);
                            if enable { scan(&ui); }
                            else { apply_list(&ui, Vec::new(), None); }
                        }
                        Ok(o) => {
                            ui.global::<WifiState>().set_phase(1);
                            show_message(&ui, false, "Wi-Fi setting failed", friendly(&o.stderr));
                        }
                        Err(e) => {
                            ui.global::<WifiState>().set_phase(1);
                            show_message(&ui, false, "Wi-Fi setting failed", e);
                        }
                    }
                });
            });
        }
    });
    st.on_pick({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(net) = W.with(|w| w.borrow().nets.get(i.max(0) as usize).cloned()) else { return };
            W.with(|w| w.borrow_mut().hidden = false);
            if net.active {
                return show_message(&ui, true, "Already connected", format!("Connected to {}\n{}", net.ssid, current_ip()));
            }
            if !net.secure || net.saved {
                return connect(&ui, net, None, false);
            }
            ask_password(&ui, &net, "");
        }
    });
    st.on_add_network({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            W.with(|w| {
                let mut w = w.borrow_mut();
                w.ssid_text.clear();
                w.hidden = true;
            });
            ui.global::<WifiState>().set_ssid_text("".into());
            ui.global::<WifiState>().set_phase(5);
        }
    });
    st.on_next({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let name = W.with(|w| w.borrow().ssid_text.clone());
            if name.trim().is_empty() {
                return;
            }
            ask_password(&ui, &Net { ssid: name, signal: 0, secure: true, active: false, saved: false }, "");
        }
    });
    let refresh_text = |ui: &AppWindow| {
        let (n, pw, name) = W.with(|w| (w.borrow().pw.chars().count(), w.borrow().pw.clone(), w.borrow().ssid_text.clone()));
        let st = ui.global::<WifiState>();
        st.set_pw_count(n as i32);
        st.set_pw_text(pw.into());
        st.set_ssid_text(name.into());
    };
    st.on_key({
        let weak = ui.as_weak();
        move |k| {
            let Some(ui) = weak.upgrade() else { return };
            let naming = ui.global::<WifiState>().get_phase() == 5;
            W.with(|w| {
                let mut w = w.borrow_mut();
                for c in k.chars().filter(|c| c.is_ascii_graphic() || *c == ' ') {
                    if naming {
                        if w.ssid_text.chars().count() < 32 {
                            w.ssid_text.push(c);
                        }
                    } else if w.pw.chars().count() < 63 {
                        w.pw.push(c);
                    }
                }
            });
            refresh_text(&ui);
        }
    });
    st.on_backspace({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let naming = ui.global::<WifiState>().get_phase() == 5;
            W.with(|w| {
                let mut w = w.borrow_mut();
                if naming {
                    w.ssid_text.pop();
                } else {
                    w.pw.pop();
                }
            });
            refresh_text(&ui);
        }
    });
    st.on_connect({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let (net, pw, hidden) = W.with(|w| {
                let w = w.borrow();
                (w.pick.clone(), w.pw.clone(), w.hidden)
            });
            let Some(net) = net else { return };
            if pw.len() < 8 {
                return ui.global::<WifiState>().set_pw_error("A Wi-Fi password has at least 8 characters.".into());
            }
            connect(&ui, net, Some(pw), hidden);
        }
    });
    st.on_forget({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(net) = W.with(|w| w.borrow().nets.get(i.max(0) as usize).cloned()) else { return };
            ui.global::<WifiState>().set_ssid(net.ssid.as_str().into());
            W.with(|w| w.borrow_mut().forget = Some(net));
            ui.global::<WifiState>().set_phase(6);
        }
    });
    st.on_confirm_forget({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(net) = W.with(|w| w.borrow().forget.clone()) else { return };
            ui.global::<WifiState>().set_busy_text(format!("Forgetting {} ...", net.ssid).into());
            ui.global::<WifiState>().set_phase(3);
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let r = sys::run("nmcli", &["connection", "delete", "id", net.ssid.as_str()], Duration::from_secs(15));
                let _ = weak.upgrade_in_event_loop(move |ui| match r {
                    Ok(o) if o.code == 0 => show_message(&ui, true, "Forgotten", format!("{} is forgotten. Choose it again to connect with a new password.", net.ssid)),
                    Ok(o) => show_message(&ui, false, "Could not forget", friendly(&o.stderr)),
                    Err(e) => show_message(&ui, false, "Could not forget", e),
                });
            });
        }
    });
    st.on_back({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let st = ui.global::<WifiState>();
            let hidden = W.with(|w| {
                let mut w = w.borrow_mut();
                w.pw.clear();
                w.hidden
            });
            if st.get_phase() == 2 && hidden {
                st.set_phase(5); // from the password back to the name of the new network
                return;
            }
            W.with(|w| w.borrow_mut().hidden = false);
            st.set_phase(1);
            scan(&ui);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terse_lines() {
        assert_eq!(split_terse("*:My\\:Net:78:WPA2"), vec!["*", "My:Net", "78", "WPA2"]);
        assert_eq!(split_terse(" :Guest:55:--"), vec![" ", "Guest", "55", "--"]);
    }

    #[test]
    fn list_is_sorted_deduplicated_and_marks_the_active_one() {
        let t = " :Cafe:40:WPA2\n*:Office:60:WPA2 WPA3\n :Office:80:WPA2\n :Open Net:30:--\n ::40:WPA2\n";
        let v = parse_list(t);
        let names: Vec<&str> = v.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["Office", "Cafe", "Open Net"]); // hidden (empty SSID) dropped
        assert!(v[0].active && v[0].signal == 80); // strongest copy of the same SSID
        assert!(v[0].secure && !v[2].secure);
    }

    #[test]
    fn saved_connections() {
        assert_eq!(saved_names("Office\nMy\\:Net\nlo\n\n"), vec!["Office", "My:Net", "lo"]);
    }

    #[test]
    fn error_texts() {
        assert_eq!(friendly("Error: Connection activation failed: (7) Secrets were required, but not provided."), "The password is wrong.");
        assert_eq!(friendly(""), "The connection failed.");
        assert!(wrong_password("Secrets were required"));
        assert!(friendly("Error: Insufficient privileges.").contains("Insufficient"));
        assert!(friendly("polkit: not authorized").contains("install-permissions"));
    }
}
