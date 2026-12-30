//! USB export: find the stick, mount it (udisks2), write the readings of a date range as CSV.
//! Console mode has no automounter, so we mount (and afterwards unmount) ourselves with
//! `udisksctl`; the polkit rule deploy/50-freqmon-udisks.rules lets user rbd do that.
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::{cal, sys};

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub dev: String,
    pub label: String,
    pub fstype: String,
    pub mount: Option<String>,
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64() == Some(1),
        Value::String(s) => s == "1" || s == "true",
        _ => false,
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// Usable partitions of removable / USB disks from `lsblk -J`.
pub fn parse_lsblk(json: &str) -> Vec<Part> {
    fn walk(v: &Value, usb: bool, out: &mut Vec<Part>) {
        let here = usb || truthy(v.get("rm").unwrap_or(&Value::Null)) || s(v, "tran") == "usb";
        let fs = s(v, "fstype");
        let usable = !fs.is_empty() && !matches!(fs.as_str(), "swap" | "LVM2_member" | "crypto_LUKS" | "squashfs");
        let kind = s(v, "type");
        if here && usable && (kind == "part" || kind == "disk") {
            let mount = v.get("mountpoint").and_then(|m| m.as_str()).filter(|m| !m.is_empty()).map(String::from);
            out.push(Part { dev: s(v, "path"), label: s(v, "label"), fstype: fs, mount });
        }
        if let Some(ch) = v.get("children").and_then(|c| c.as_array()) {
            for c in ch {
                walk(c, here, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(root) = serde_json::from_str::<Value>(json) {
        for d in root.get("blockdevices").and_then(|b| b.as_array()).into_iter().flatten() {
            walk(d, false, &mut out);
        }
    }
    out
}

pub fn find() -> Result<Vec<Part>, String> {
    let o = sys::run("lsblk", &["-J", "-b", "-o", "PATH,TYPE,RM,TRAN,FSTYPE,LABEL,MOUNTPOINT,SIZE"], Duration::from_secs(5))?;
    Ok(parse_lsblk(&o.stdout))
}

/// "Mounted /dev/sda1 at /media/rbd/STICK." -> "/media/rbd/STICK"
pub fn parse_mounted(text: &str) -> Option<String> {
    let t = text.trim();
    let i = t.find(" at ")?;
    Some(t[i + 4..].trim().trim_end_matches('.').to_string())
}

fn mount_error(stderr: &str) -> String {
    let t = stderr.trim();
    if t.contains("NotAuthorized") {
        "Not allowed to mount the stick. Install deploy/50-freqmon-udisks.rules (see deploy/README.md).".into()
    } else if t.is_empty() {
        "The stick could not be mounted.".into()
    } else {
        format!("The stick could not be mounted: {t}")
    }
}

/// Returns (mount point, mounted by us).
pub fn mount(p: &Part) -> Result<(String, bool), String> {
    if let Some(m) = &p.mount {
        return Ok((m.clone(), false));
    }
    match sys::run("udisksctl", &["mount", "-b", &p.dev, "--no-user-interaction"], Duration::from_secs(20)) {
        Ok(o) if o.code == 0 => parse_mounted(&o.stdout).map(|m| (m, true)).ok_or_else(|| "The stick was mounted, but its folder is unknown.".to_string()),
        Ok(o) => Err(mount_error(&o.stderr)),
        Err(e) if e.contains("cannot run") => Err("udisks2 is not installed: sudo apt install udisks2".into()),
        Err(e) => Err(e),
    }
}

pub fn unmount(p: &Part) -> bool {
    sys::run("udisksctl", &["unmount", "-b", &p.dev, "--no-user-interaction"], Duration::from_secs(20)).map(|o| o.code == 0).unwrap_or(false)
}

/// File name for a range. FAT-safe (no colons).
pub fn file_name(range: bool, start: i64, end: i64) -> String {
    if !range {
        return format!("frequency_{}.csv", &cal::fmt_naive(start)[..10]);
    }
    let f = |t: i64| cal::fmt_naive(t).replace(':', "-").replace(' ', "_");
    format!("frequency_{}_to_{}.csv", f(start), f(end))
}

/// Write `timestamp,frequency` for [start, end] (wall-clock seconds). Returns the number of rows.
pub fn export_csv(db_path: &str, start: i64, end: i64, out: &Path) -> Result<u64, String> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("Cannot open the database\n{db_path}\n{e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    let mut st = conn
        .prepare("SELECT timestamp, frequency FROM frequency_data WHERE timestamp BETWEEN ?1 AND ?2 ORDER BY timestamp")
        .map_err(|e| format!("Database error: {e}"))?;
    let mut rows = st.query([cal::fmt_naive(start), cal::fmt_naive(end)]).map_err(|e| format!("Database error: {e}"))?;
    let file = File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut w = BufWriter::new(file);
    writeln!(w, "timestamp,frequency").map_err(|e| e.to_string())?;
    let mut n = 0u64;
    while let Some(r) = rows.next().map_err(|e| format!("Database error: {e}"))? {
        let ts: String = r.get(0).map_err(|e| e.to_string())?;
        let f: Option<f64> = r.get(1).map_err(|e| e.to_string())?;
        if let Some(f) = f {
            writeln!(w, "{ts},{f:.3}").map_err(|e| format!("write failed (stick full?): {e}"))?;
            n += 1;
        }
    }
    let file = w.into_inner().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    Ok(n)
}

/// The whole job: find the stick, mount, write, unmount. Ok(text for the message box).
pub fn export(db_path: &str, start: i64, end: i64, range: bool) -> Result<String, String> {
    let parts = find()?;
    let part = parts
        .iter()
        .find(|p| p.mount.is_some())
        .or_else(|| parts.first())
        .ok_or("No USB stick found. Plug it in and try again.")?
        .clone();
    let (mp, ours) = mount(&part)?;
    let dir = Path::new(&mp).join("freqmon");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = file_name(range, start, end);
    let n = export_csv(db_path, start, end, &dir.join(&name))?;
    if n == 0 {
        let _ = std::fs::remove_file(dir.join(&name));
        if ours {
            unmount(&part);
        }
        return Err("No readings in the selected range.".into());
    }
    let _ = sys::run("sync", &[], Duration::from_secs(20));
    let tail = if ours {
        if unmount(&part) { "The stick can be removed now." } else { "Wait a moment before removing the stick." }
    } else {
        "The stick stays mounted: eject it before removing it."
    };
    let label = if part.label.is_empty() { part.dev.clone() } else { part.label.clone() };
    Ok(format!("Exported {n} readings to\n{label}/freqmon/{name}\n{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LSBLK: &str = r#"{"blockdevices":[
      {"path":"/dev/mmcblk0","type":"disk","rm":false,"tran":null,"fstype":null,"children":[
         {"path":"/dev/mmcblk0p1","type":"part","rm":false,"fstype":"vfat","label":"bootfs","mountpoint":"/boot/firmware"},
         {"path":"/dev/mmcblk0p2","type":"part","rm":false,"fstype":"ext4","label":"rootfs","mountpoint":"/"}]},
      {"path":"/dev/sda","type":"disk","rm":true,"tran":"usb","fstype":null,"children":[
         {"path":"/dev/sda1","type":"part","rm":true,"fstype":"exfat","label":"STICK","mountpoint":null,"size":8000000000}]}]}"#;

    #[test]
    fn finds_only_the_stick() {
        let v = parse_lsblk(LSBLK);
        assert_eq!(v, vec![Part { dev: "/dev/sda1".into(), label: "STICK".into(), fstype: "exfat".into(), mount: None }]);
        let old = r#"{"blockdevices":[{"path":"/dev/sdb","type":"disk","rm":"1","tran":"usb","children":[{"path":"/dev/sdb1","type":"part","rm":"1","fstype":"vfat","label":null,"mountpoint":"/media/rbd/X"}]}]}"#;
        assert_eq!(parse_lsblk(old)[0].mount.as_deref(), Some("/media/rbd/X"));
        assert!(parse_lsblk("not json").is_empty());
    }

    #[test]
    fn mount_text_and_names() {
        assert_eq!(parse_mounted("Mounted /dev/sda1 at /media/rbd/STICK.\n").as_deref(), Some("/media/rbd/STICK"));
        assert_eq!(file_name(false, cal::naive_secs((2026, 11, 22), 0, 0, 0), 0), "frequency_2026-11-22.csv");
        let n = file_name(true, cal::naive_secs((2026, 11, 22), 10, 0, 0), cal::naive_secs((2026, 11, 23), 2, 30, 0));
        assert_eq!(n, "frequency_2026-11-22_10-00-00_to_2026-11-23_02-30-00.csv");
    }

    #[test]
    fn writes_the_csv() {
        let dir = std::env::temp_dir().join(format!("freqmon_usb_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("f.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE frequency_data (timestamp TEXT PRIMARY KEY, frequency REAL, synced INTEGER DEFAULT 0);").unwrap();
        for s in 0..5 {
            c.execute("INSERT INTO frequency_data (timestamp, frequency) VALUES (?1, ?2)", rusqlite::params![format!("2026-11-22 10:00:0{s}"), 50.0 + s as f64 * 0.01]).unwrap();
        }
        c.execute("INSERT INTO frequency_data (timestamp, frequency) VALUES ('2026-11-23 00:00:00', 49.9)", []).unwrap();
        let day = (2026, 11, 22);
        let out = dir.join("o.csv");
        let n = export_csv(db.to_str().unwrap(), cal::naive_secs(day, 0, 0, 0), cal::naive_secs(day, 23, 59, 59), &out).unwrap();
        assert_eq!(n, 5);
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("timestamp,frequency\n2026-11-22 10:00:00,50.000\n"));
        assert_eq!(text.lines().count(), 6);
        assert!(export_csv("/nonexistent.db", 0, 1, &out).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
