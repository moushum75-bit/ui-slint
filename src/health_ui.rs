//! Pi Health: CPU, memory, disk, temperature, voltage, uptime, network, power status and the
//! addresses this screen knows (ui/tools_dialogs.slint, HealthState). Read from /proc, /sys and
//! `vcgencmd`; refreshed every 1.5 s on a worker thread while the window is open.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{sys, AppWindow, HealthState, KV};

static GEN: AtomicU64 = AtomicU64::new(0);
static PREV_CPU: Mutex<Option<Vec<(u64, u64)>>> = Mutex::new(None);

/// /proc/stat -> [(idle, total)] for "cpu" (all) and every core.
pub fn parse_proc_stat(text: &str) -> Vec<(u64, u64)> {
    text.lines()
        .filter(|l| l.starts_with("cpu"))
        .filter_map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            (v.len() >= 5).then(|| (v[3] + v[4], v.iter().take(8).sum())) // idle + iowait, user..steal
        })
        .collect()
}

/// (average %, per core %) between two samples.
pub fn cpu_usage(prev: &[(u64, u64)], now: &[(u64, u64)]) -> (f32, Vec<f32>) {
    let pct = |p: (u64, u64), n: (u64, u64)| {
        let (di, dt) = (n.0.saturating_sub(p.0) as f32, n.1.saturating_sub(p.1) as f32);
        if dt <= 0.0 { 0.0 } else { (100.0 * (1.0 - di / dt)).clamp(0.0, 100.0) }
    };
    let all: Vec<f32> = prev.iter().zip(now).map(|(p, n)| pct(*p, *n)).collect();
    match all.split_first() {
        Some((avg, cores)) => (*avg, cores.to_vec()),
        None => (0.0, Vec::new()),
    }
}

/// /proc/meminfo -> (total kB, available kB)
pub fn parse_meminfo(text: &str) -> (u64, u64) {
    let get = |key: &str| {
        text.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok()).unwrap_or(0)
    };
    (get("MemTotal:"), get("MemAvailable:"))
}

/// /proc/net/dev -> (received bytes, sent bytes), without the loopback
pub fn parse_net_dev(text: &str) -> (u64, u64) {
    let (mut rx, mut tx) = (0, 0);
    for l in text.lines().skip(2) {
        let Some((name, rest)) = l.split_once(':') else { continue };
        if name.trim() == "lo" {
            continue;
        }
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() >= 9 {
            rx += v[0];
            tx += v[8];
        }
    }
    (rx, tx)
}

/// "2 d 03:14:55" / "03:14:55"
pub fn fmt_uptime(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60, secs % 60);
    if d > 0 { format!("{d} d {h:02}:{m:02}:{s:02}") } else { format!("{h:02}:{m:02}:{s:02}") }
}

/// `vcgencmd get_throttled` ("throttled=0x50005") -> text
pub fn power_text(out: &str) -> String {
    let Some(hex) = out.trim().strip_prefix("throttled=0x") else { return "unknown".into() };
    let Ok(v) = u32::from_str_radix(hex.trim(), 16) else { return "unknown".into() };
    let names = ["Under-voltage", "Frequency capped", "Throttled", "Temperature limit"];
    let now: Vec<&str> = (0..4).filter(|b| v & (1 << b) != 0).map(|b| names[b]).collect();
    let past: Vec<&str> = (0..4).filter(|b| v & (1 << (16 + b)) != 0).map(|b| names[b]).collect();
    match (now.is_empty(), past.is_empty()) {
        (true, true) => "OK".into(),
        (true, false) => format!("OK now (earlier: {})", past.join(", ")),
        (false, _) => format!("{} now", now.join(", ")),
    }
}

/// `df -B1 --output=size,used /` -> (size bytes, used bytes)
pub fn parse_df(text: &str) -> Option<(u64, u64)> {
    let mut it = text.lines().nth(1)?.split_whitespace();
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn vcgencmd(args: &[&str]) -> Option<String> {
    sys::run("vcgencmd", args, Duration::from_secs(2)).ok().filter(|o| o.code == 0).map(|o| o.stdout)
}

/// One reading of everything: (left column, right column), as (name, value) texts.
pub fn collect() -> (Vec<(String, String)>, Vec<(String, String)>) {
    let sample = || parse_proc_stat(&read("/proc/stat"));
    let mut now = sample();
    let prev = PREV_CPU.lock().unwrap().clone().unwrap_or_else(|| {
        let first = now.clone();
        std::thread::sleep(Duration::from_millis(400)); // first reading: measure over a short interval
        now = sample();
        first
    });
    *PREV_CPU.lock().unwrap() = Some(now.clone());
    let (avg, cores) = cpu_usage(&prev, &now);
    let cores_text = format!("[{}]", cores.iter().map(|c| format!("{c:.1}")).collect::<Vec<_>>().join(", "));

    let freq = read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq").trim().parse::<f32>().map(|k| format!("{:.0} MHz", k / 1000.0)).unwrap_or_else(|_| "n/a".into());
    let temp = read("/sys/class/thermal/thermal_zone0/temp").trim().parse::<f32>().map(|m| format!("{:.1} C", m / 1000.0)).unwrap_or_else(|_| "n/a".into());
    let volt = vcgencmd(&["measure_volts", "core"])
        .and_then(|s| s.trim().strip_prefix("volt=").map(|v| v.replace('V', " V")))
        .unwrap_or_else(|| "n/a".into());
    let power = vcgencmd(&["get_throttled"]).map(|s| power_text(&s)).unwrap_or_else(|| "n/a".into());
    let up = read("/proc/uptime").split_whitespace().next().and_then(|v| v.parse::<f64>().ok()).map(|s| fmt_uptime(s as u64)).unwrap_or_default();

    let (tot_kb, avail_kb) = parse_meminfo(&read("/proc/meminfo"));
    let used_kb = tot_kb.saturating_sub(avail_kb);
    let ram = format!("{:.1} / {:.1} MB ({:.1}%)", used_kb as f32 / 1024.0, tot_kb as f32 / 1024.0, 100.0 * used_kb as f32 / tot_kb.max(1) as f32);
    let disk = sys::run("df", &["-B1", "--output=size,used", "/"], Duration::from_secs(3))
        .ok()
        .and_then(|o| parse_df(&o.stdout))
        .map(|(size, used)| format!("{:.1} / {:.1} GB ({:.1}%)", used as f64 / 1073741824.0, size as f64 / 1073741824.0, 100.0 * used as f64 / size.max(1) as f64))
        .unwrap_or_else(|| "n/a".into());
    let (rx, tx) = parse_net_dev(&read("/proc/net/dev"));

    let ips = sys::ip_addresses();
    let ip = if ips.is_empty() { "no network address".to_string() } else { ips.iter().map(|(i, a)| format!("{a} ({i})")).collect::<Vec<_>>().join("  ") };

    let kv = |k: &str, v: String| (k.to_string(), v);
    let left = vec![
        kv("CPU Avg", format!("{avg:.1}%")),
        kv("CPU/Core", cores_text),
        kv("CPU Freq", freq),
        kv("Temp", temp),
        kv("Voltage", volt),
        kv("Power", power),
        kv("Uptime", up),
    ];
    let right = vec![
        kv("RAM", ram),
        kv("Disk", disk),
        kv("Net TX", format!("{:.2} MB", tx as f64 / 1048576.0)),
        kv("Net RX", format!("{:.2} MB", rx as f64 / 1048576.0)),
        kv("IP address", ip),
        kv("Meter ID", sys::meter_id()),
        kv("Host name", sys::hostname()),
    ];
    (left, right)
}

fn model(rows: Vec<(String, String)>) -> ModelRc<KV> {
    ModelRc::new(VecModel::from(rows.into_iter().map(|(k, v)| KV { key: k.into(), value: v.into() }).collect::<Vec<_>>()))
}

pub fn open(ui: &AppWindow) {
    let st = ui.global::<HealthState>();
    st.set_left(model(Vec::new()));
    st.set_right(model(Vec::new()));
    st.set_open(true);
    *PREV_CPU.lock().unwrap() = None;
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        while GEN.load(Ordering::SeqCst) == gen {
            let (left, right) = collect();
            let db = crate::plot_ui::db_path();
            let gallery = sys::gallery_dir().display().to_string();
            let ok = weak.upgrade_in_event_loop(move |ui| {
                if GEN.load(Ordering::SeqCst) != gen {
                    return;
                }
                let st = ui.global::<HealthState>();
                st.set_left(model(left));
                st.set_right(model(right));
                let backend = if ui.get_connected() { "connected" } else { "not connected" };
                st.set_system(model(vec![
                    ("Backend".into(), backend.into()),
                    ("Database".into(), db),
                    ("Gallery".into(), gallery),
                ]));
            });
            if ok.is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
    });
}

pub fn wire(ui: &AppWindow) {
    ui.global::<HealthState>().on_closed(|| {
        GEN.fetch_add(1, Ordering::SeqCst); // stops the refresh thread
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_numbers() {
        let a = parse_proc_stat("cpu  100 0 100 800 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\nintr 1\n");
        let b = parse_proc_stat("cpu  200 0 200 900 0 0 0 0\ncpu0 150 0 50 400 0 0 0 0\ncpu1 50 0 150 500 0 0 0 0\n");
        let (avg, cores) = cpu_usage(&a, &b);
        assert!((avg - 66.7).abs() < 0.5, "{avg}");
        assert_eq!(cores.len(), 2);
        assert!((cores[0] - 100.0).abs() < 0.1 && (cores[1] - 50.0).abs() < 0.1);
    }

    #[test]
    fn system_files() {
        assert_eq!(parse_meminfo("MemTotal:  1000 kB\nMemFree: 1 kB\nMemAvailable:  400 kB\n"), (1000, 400));
        let net = "Inter-|   Receive\n face |bytes\n  lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\neth0: 1000 2 0 0 0 0 0 0 2000 3 0 0 0 0 0 0\nwlan0: 10 1 0 0 0 0 0 0 20 1 0 0 0 0 0 0\n";
        assert_eq!(parse_net_dev(net), (1010, 2020));
        assert_eq!(fmt_uptime(93_784), "1 d 02:03:04");
        assert_eq!(fmt_uptime(3_725), "01:02:05");
        assert_eq!(parse_df("1B-blocks Used\n32000000000 8000000000\n"), Some((32_000_000_000, 8_000_000_000)));
    }

    #[test]
    fn power_flags() {
        assert_eq!(power_text("throttled=0x0\n"), "OK");
        assert_eq!(power_text("throttled=0x50005"), "Under-voltage, Throttled now");
        assert!(power_text("throttled=0x50000").starts_with("OK now (earlier: Under-voltage"));
        assert_eq!(power_text("garbage"), "unknown");
    }
}
