//! Snapshot (save the screen as a PNG) and the Gallery (look at and delete the saved PNGs).
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use crate::{png_io, sys, AppWindow, GalItem, GalState};

const PER_PAGE: usize = 8;
const THUMB: (u32, u32) = (190, 110);

// --------------------------------------------------------------- snapshot ----

/// "2026-11-24 19:40:12" -> "20261124_194012"
fn stamp(local_secs: i64) -> String {
    let (y, m, d) = crate::civil_from_days(local_secs.div_euclid(86_400));
    let s = local_secs.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}_{:02}{:02}{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// "snapshot_20261124_194012.png" -> "2026-11-24  19:40:12" (other names stay as they are)
pub fn label_of(path: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    // saved graphs: "Pie_Bar_2026-12-22_14-00-00_to_15-00-00" -> "Pie Bar  2026-12-22 14:00:00 - 15:00:00"
    for prefix in ["Frequency_Trend", "Pie_Bar", "Combined"] {
        if let Some(rest) = stem.strip_prefix(prefix).and_then(|r| r.strip_prefix('_')) {
            if let Some((a, b)) = rest.split_once("_to_") {
                let pretty = |t: &str| match t.split_once('_') {
                    Some((d, time)) => format!("{d} {}", time.replace('-', ":")),
                    None => t.replace('-', ":"),
                };
                return format!("{}  {} - {}", prefix.replace('_', " "), pretty(a), pretty(b));
            }
        }
    }
    let digits: Vec<&str> = stem.rsplitn(3, '_').collect(); // time, date, rest
    if digits.len() == 3 && digits[0].len() == 6 && digits[1].len() == 8 && digits[0].bytes().all(|b| b.is_ascii_digit()) && digits[1].bytes().all(|b| b.is_ascii_digit()) {
        let (d, t) = (digits[1], digits[0]);
        return format!("{}-{}-{}  {}:{}:{}", &d[0..4], &d[4..6], &d[6..8], &t[0..2], &t[2..4], &t[4..6]);
    }
    stem.to_string()
}

/// Wait a moment (the drawer slides away), then save what is on the screen.
pub fn snapshot(ui: &AppWindow, local_secs: i64) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(450), move || {
        let Some(ui) = weak.upgrade() else { return };
        let buf = match ui.window().take_snapshot() {
            Ok(b) => b,
            Err(e) => return ui.set_toast_text(format!("Snapshot is not possible on this display: {e}").into()),
        };
        let (w, h, bytes) = (buf.width(), buf.height(), buf.as_bytes().to_vec());
        let path = sys::gallery_dir().join(format!("snapshot_{}.png", stamp(local_secs)));
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let r = path
                .parent()
                .map(std::fs::create_dir_all)
                .transpose()
                .map_err(|e| format!("{}: {e}", path.display()))
                .and_then(|_| png_io::save_rgba(&path, w, h, &bytes));
            let text = match r {
                Ok(()) => format!("Snapshot saved: {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("")),
                Err(e) => format!("Snapshot failed: {e}"),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| ui.set_toast_text(text.into()));
        });
    });
}

// ---------------------------------------------------------------- gallery ----

struct Gal {
    files: Vec<PathBuf>, // newest first
    page: usize,
    cur: usize, // index into files (viewer)
    gen: u64,   // answers of older requests are ignored
    model: Rc<VecModel<GalItem>>,
}

thread_local! {
    static GAL: RefCell<Gal> = RefCell::new(Gal { files: Vec::new(), page: 0, cur: 0, gen: 0, model: Rc::new(VecModel::default()) });
}

/// All PNG files of the gallery folder, newest first (the names carry the time).
pub fn list_pngs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("png")))
                .collect()
        })
        .unwrap_or_default();
    // newest first: by the time the file was written (the names of saved graphs carry the data's range)
    let written = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
    v.sort_by(|a, b| written(b).cmp(&written(a)).then_with(|| b.file_name().cmp(&a.file_name())));
    v
}

fn image_of(w: u32, h: u32, rgba: &[u8]) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba, w, h))
}

fn show_page(ui: &AppWindow) {
    let (names, gen, model) = GAL.with(|g| {
        let mut g = g.borrow_mut();
        g.gen += 1;
        let last = g.files.len().saturating_sub(1) / PER_PAGE;
        g.page = g.page.min(last);
        let from = g.page * PER_PAGE;
        let names: Vec<(String, PathBuf)> = g.files.iter().skip(from).take(PER_PAGE).map(|p| (label_of(p), p.clone())).collect();
        (names, g.gen, g.model.clone())
    });
    model.set_vec(names.iter().map(|(l, _)| GalItem { label: l.as_str().into(), thumb: Image::default() }).collect::<Vec<_>>());

    let st = ui.global::<GalState>();
    st.set_items(ModelRc::from(model));
    let (total, page) = GAL.with(|g| (g.borrow().files.len(), g.borrow().page));
    let from = page * PER_PAGE;
    st.set_has_prev(page > 0);
    st.set_has_next(from + PER_PAGE < total);
    st.set_page_text(if total == 0 { String::new() } else { format!("{} - {} of {}", from + 1, (from + PER_PAGE).min(total), total) }.into());
    st.set_empty_text(format!("No pictures yet.\nSnapshots are saved in {}", sys::gallery_dir().display()).into());

    // the thumbnails are decoded one after the other, off the UI thread
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        for (i, (_, path)) in names.into_iter().enumerate() {
            let Ok((w, h, px)) = png_io::load_rgba(&path) else { continue };
            let (tw, th, small) = png_io::shrink(w, h, &px, THUMB.0, THUMB.1);
            let ok = weak.upgrade_in_event_loop(move |ui| {
                if GAL.with(|g| g.borrow().gen) != gen {
                    return; // another page was opened meanwhile
                }
                let model = GAL.with(|g| g.borrow().model.clone());
                if let Some(mut it) = slint::Model::row_data(&*model, i) {
                    it.thumb = image_of(tw, th, &small);
                    slint::Model::set_row_data(&*model, i, it);
                }
                let _ = ui;
            });
            if ok.is_err() {
                return;
            }
        }
    });
}

fn show_big(ui: &AppWindow) {
    let (path, gen, idx, total) = GAL.with(|g| {
        let mut g = g.borrow_mut();
        g.gen += 1;
        (g.files.get(g.cur).cloned(), g.gen, g.cur, g.files.len())
    });
    let st = ui.global::<GalState>();
    let Some(path) = path else { return };
    st.set_big_label(label_of(&path).into());
    st.set_big_count(format!("{} / {}", idx + 1, total).into());
    st.set_big(Image::default());
    st.set_zoom(1.0); // every picture starts as a whole
    st.set_big_loading(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = png_io::load_rgba(&path);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if GAL.with(|g| g.borrow().gen) != gen {
                return;
            }
            let st = ui.global::<GalState>();
            st.set_big_loading(false);
            match r {
                Ok((w, h, px)) => st.set_big(image_of(w, h, &px)),
                Err(e) => st.set_big_label(format!("{}  ({e})", st.get_big_label()).into()),
            }
        });
    });
}

pub fn open(ui: &AppWindow) {
    GAL.with(|g| {
        let mut g = g.borrow_mut();
        g.files = list_pngs(&sys::gallery_dir());
        g.page = 0;
    });
    ui.global::<GalState>().set_phase(1);
    show_page(ui);
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<GalState>();
    st.on_page({
        let weak = ui.as_weak();
        move |d| {
            let Some(ui) = weak.upgrade() else { return };
            GAL.with(|g| {
                let mut g = g.borrow_mut();
                let last = g.files.len().saturating_sub(1) / PER_PAGE;
                g.page = (g.page as i64 + d as i64).clamp(0, last as i64) as usize;
            });
            show_page(&ui);
        }
    });
    st.on_open({
        let weak = ui.as_weak();
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            GAL.with(|g| {
                let mut g = g.borrow_mut();
                g.cur = g.page * PER_PAGE + i.max(0) as usize;
            });
            ui.global::<GalState>().set_phase(2);
            show_big(&ui);
        }
    });
    st.on_step({
        let weak = ui.as_weak();
        move |d| {
            let Some(ui) = weak.upgrade() else { return };
            GAL.with(|g| {
                let mut g = g.borrow_mut();
                let n = g.files.len() as i64;
                if n > 0 {
                    g.cur = (g.cur as i64 + d as i64).rem_euclid(n) as usize;
                }
            });
            show_big(&ui);
        }
    });
    st.on_close_view({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            GAL.with(|g| {
                let mut g = g.borrow_mut();
                g.page = g.cur / PER_PAGE;
            });
            ui.global::<GalState>().set_phase(1);
            show_page(&ui);
        }
    });
    st.on_ask_delete({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<GalState>().set_phase(3);
            }
        }
    });
    st.on_delete({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let gone = GAL.with(|g| {
                let mut g = g.borrow_mut();
                let Some(p) = g.files.get(g.cur).cloned() else { return Err("nothing selected".to_string()) };
                std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                let cur = g.cur;
                g.files.remove(cur);
                g.cur = g.cur.min(g.files.len().saturating_sub(1));
                Ok(g.files.is_empty())
            });
            match gone {
                Err(e) => {
                    ui.global::<GalState>().set_phase(2);
                    ui.set_toast_text(format!("Cannot delete: {e}").into());
                }
                Ok(true) => {
                    ui.global::<GalState>().set_phase(1);
                    show_page(&ui);
                }
                Ok(false) => {
                    ui.global::<GalState>().set_phase(2);
                    show_big(&ui);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_labels() {
        assert_eq!(stamp(crate::cal::naive_secs((2026, 11, 24), 19, 40, 12)), "20261124_194012");
        assert_eq!(label_of(Path::new("/x/snapshot_20261124_194012.png")), "2026-11-24  19:40:12");
        assert_eq!(label_of(Path::new("/x/frequency_plot_20260102_030405.png")), "2026-01-02  03:04:05");
        assert_eq!(label_of(Path::new("/x/holiday.png")), "holiday");
    }

    #[test]
    fn saved_graph_labels() {
        assert_eq!(label_of(Path::new("/x/Frequency_Trend_2026-12-22_14-00-00_to_15-00-00.png")), "Frequency Trend  2026-12-22 14:00:00 - 15:00:00");
        assert_eq!(label_of(Path::new("/x/Pie_Bar_2026-12-22_00-00-00_to_2026-12-23_12-00-00.png")), "Pie Bar  2026-12-22 00:00:00 - 2026-12-23 12:00:00");
    }

    #[test]
    fn lists_newest_first_and_only_png() {
        let dir = std::env::temp_dir().join(format!("freqmon_gal_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = |s: u64| std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + s);
        // written in this order; the names do not sort the same way
        for (n, t) in [("snapshot_20260101_000001.png", 10), ("Combined_x.PNG", 30), ("notes.txt", 40), ("Pie_Bar_y.png", 20)] {
            std::fs::write(dir.join(n), b"x").unwrap();
            std::fs::File::options().write(true).open(dir.join(n)).unwrap().set_modified(at(t)).unwrap();
        }
        let v: Vec<String> = list_pngs(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(v, ["Combined_x.PNG", "Pie_Bar_y.png", "snapshot_20260101_000001.png"]);
        assert!(list_pngs(&dir.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
