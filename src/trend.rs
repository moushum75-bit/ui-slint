//! 24 h ring buffer (one value per second) and the chart geometry.
//! Paths are in pixels of the plot area (w x h): x = time, y = frequency (top = high).
use crate::protocol::Limits;

pub const RING: i64 = 86_400;
const MAX_COLS: i64 = 700; // drawn columns; more is wasted on a 1280 px screen

pub struct Trend {
    vals: Vec<f32>, // NaN = no sample
    end: i64,       // epoch of the newest slot
}

/// A comparison curve from the backend ("overlay" message): one value per
/// bucket between `start` and `end` (epoch s). Forecast also has a band.
pub struct Overlay {
    pub start: i64,
    pub end: i64,
    pub mid: Vec<Option<f32>>,
    pub lo: Option<Vec<Option<f32>>>,
    pub hi: Option<Vec<Option<f32>>>,
    pub future_only: bool, // forecast: draw only right of NOW
}

pub struct View {
    pub ov_lines: [String; 3], // comparison lines: yesterday, 3-day, forecast
    pub ov_band: String,       // forecast band (closed shape)
    pub now_pos: f32,    // NOW line, 0..1 of the width; -1 = no split
    pub line: String,
    pub area: String, // closed shape under the line, for the gradient fill
    // the parts of the trace past a limit, per level (0 alert, 1 warning,
    // 2 emergency): the line and the area under it (line/area are the normal parts)
    pub zone_line: [String; 3],
    pub zone_fill: [String; 3],
    pub grid: String,       // thin grid lines (square cells)
    pub grid_major: String, // the lines that carry a label
    pub alert: String,
    pub warning: String,
    pub emergency: String,
    pub xticks: Vec<(f32, String)>,
    pub yticks: Vec<(f32, String)>,
    pub limit_tags: Vec<(f32, String, i32, bool)>, // position, label, level, high-limit flag
}

const YDIV: i32 = 4; // y labels: 5 values, 50 Hz in the middle

impl Trend {
    pub fn new() -> Self {
        Trend { vals: vec![f32::NAN; RING as usize], end: 0 }
    }

    fn slot(t: i64) -> usize {
        t.rem_euclid(RING) as usize
    }

    pub fn get(&self, t: i64) -> f32 {
        if self.end == 0 || t > self.end || t <= self.end - RING {
            f32::NAN
        } else {
            self.vals[Self::slot(t)]
        }
    }

    pub fn push(&mut self, t: i64, v: f32) {
        if self.end == 0 {
            self.end = t;
        } else if t > self.end {
            // clear the slots we skipped (no data for those seconds)
            let gap = (t - self.end).min(RING);
            for k in 1..gap {
                self.vals[Self::slot(self.end + k)] = f32::NAN;
            }
            self.end = t;
        } else if t <= self.end - RING {
            return; // too old
        }
        self.vals[Self::slot(t)] = v;
    }

    pub fn backfill(&mut self, end: i64, values: &[Option<f32>]) {
        self.vals.iter_mut().for_each(|v| *v = f32::NAN);
        self.end = end;
        let n = values.len() as i64;
        for (i, v) in values.iter().enumerate() {
            let t = end - n + 1 + i as i64;
            if t > end - RING {
                self.vals[Self::slot(t)] = v.unwrap_or(f32::NAN);
            }
        }
    }

    pub fn end(&self) -> i64 {
        self.end
    }

    /// Build the scope picture for the last `window` seconds ending at `now`,
    /// in a plot area of w x h pixels. `tz` = local offset from UTC (s).
    /// `ahead` > 0 splits the plot: the span becomes `window` past + `ahead`
    /// future seconds, NOW sits at the split, and the overlays in `ovs`
    /// (yesterday, 3-day, forecast; any mix of them) are drawn on top.
    #[allow(clippy::too_many_arguments)]
    pub fn view(&self, now: i64, window: i64, ahead: i64, ovs: [Option<&Overlay>; 3],
                lim: &Limits, tz: i64, w: f32, h: f32) -> View {
        let (w, h) = (w.max(10.0), h.max(10.0));
        let window = window.clamp(60, RING);
        let ahead = ahead.max(0);
        let cols_n = (w as i64).clamp(10, MAX_COLS);
        let start = now - window + 1;
        let span = window + ahead; // seconds across the full width

        // 1) min/max per column (several seconds per column on long windows)
        let mut cols: Vec<Option<(f32, f32)>> = Vec::with_capacity(cols_n as usize);
        let mut maxdev: f32 = 0.0;
        for c in 0..cols_n {
            let t0 = start + c * span / cols_n;
            let t1 = (start + (c + 1) * span / cols_n).max(t0 + 1);
            let mut mm: Option<(f32, f32)> = None;
            for t in t0..t1 {
                let v = self.get(t);
                if v.is_nan() {
                    continue;
                }
                maxdev = maxdev.max((v - 50.0).abs());
                mm = Some(match mm {
                    None => (v, v),
                    Some((a, b)) => (a.min(v), b.max(v)),
                });
            }
            cols.push(mm);
        }

        // 1b) overlay points (time, mid, lo, hi) inside the span, per overlay
        type Pt = (i64, Option<f32>, Option<f32>, Option<f32>);
        let mut ov_pts: [Vec<Pt>; 3] = Default::default();
        for (k, o) in ovs.iter().enumerate() {
            let Some(o) = o else { continue };
            let n = o.mid.len().max(1) as i64;
            for i in 0..n {
                let t = o.start + (2 * i + 1) * (o.end - o.start) / (2 * n);
                if t < start || t > start + span || (o.future_only && t < now) {
                    continue;
                }
                let get = |v: &Option<Vec<Option<f32>>>| v.as_ref().and_then(|v| v.get(i as usize).copied().flatten());
                let p = (t, o.mid.get(i as usize).copied().flatten(), get(&o.lo), get(&o.hi));
                for f in [p.1, p.2, p.3].into_iter().flatten() {
                    maxdev = maxdev.max((f - 50.0).abs());
                }
                ov_pts[k].push(p);
            }
        }

        // 2) y scale: symmetric around 50 Hz, zooms to the data
        let half = [0.05f32, 0.1, 0.2, 0.5, 1.0, 1.5, 2.0]
            .into_iter()
            .find(|hh| maxdev * 1.15 <= *hh)
            .unwrap_or(2.0);
        let y = |f: f32| -> f32 { ((50.0 + half - f) / (2.0 * half) * h).clamp(0.0, h) };

        // 3) the line and the filled area under it, cut into runs by alarm
        //    level: green while normal, blue past an alert limit, amber past
        //    warning, red past emergency. A run starts and ends exactly where
        //    the trace crosses a limit (interpolated between two columns), so
        //    the colour changes in a clean vertical cut on the limit line.
        //    The meter's 1 s readings drift against the clock, so now and then
        //    a second (and so a column) has no sample. Such short holes are
        //    bridged. Only a hole longer than MAX_GAP_S seconds (meter off,
        //    cable out) breaks the line and the fill.
        const MAX_GAP_S: f32 = 5.0;
        let secs_per_col = span as f32 / cols_n as f32;
        let lims = [lim.alert_high, lim.alert_low, lim.warning_high, lim.warning_low,
                    lim.emergency_high, lim.emergency_low];
        let level_of = |v: f32| -> usize {
            if v >= lim.emergency_high || v <= lim.emergency_low {
                3
            } else if v >= lim.warning_high || v <= lim.warning_low {
                2
            } else if v >= lim.alert_high || v <= lim.alert_low {
                1
            } else {
                0
            }
        };
        let mut lines: [String; 4] = Default::default(); // per level 0..3
        let mut areas: [String; 4] = Default::default();
        // a run point: (x, y of the middle value, y of the column's max and min)
        type RunPt = (f32, f32, Option<(f32, f32)>);
        let mut finish = |level: usize, pts: &[RunPt]| {
            if pts.len() < 2 {
                return;
            }
            for (i, (x, ym, mm)) in pts.iter().enumerate() {
                let cmd = if i == 0 { 'M' } else { 'L' };
                match mm {
                    // long windows: one column holds many seconds, show their spread
                    Some((yh, yl)) if (yl - yh).abs() > 0.5 => {
                        lines[level] += &format!("{cmd} {x:.1} {yh:.1} L {x:.1} {yl:.1} ")
                    }
                    _ => lines[level] += &format!("{cmd} {x:.1} {ym:.1} "),
                }
                areas[level] += &format!("{cmd} {x:.1} {ym:.1} ");
            }
            areas[level] += &format!("L {:.1} {h:.1} L {:.1} {h:.1} Z ", pts[pts.len() - 1].0, pts[0].0);
        };
        let mut run: Option<(usize, Vec<RunPt>)> = None; // (level, points)
        let mut prev: Option<(f32, f32)> = None;           // last column: (x, middle value)
        let mut empty_cols = 0;                            // empty columns since then
        for (c, mm) in cols.iter().enumerate() {
            let x = c as f32 * w / (cols_n - 1) as f32;
            if ahead > 0 && start + c as i64 * span / cols_n > now {
                continue; // right half: no live data yet
            }
            let Some((lo, hi)) = *mm else {
                if run.is_some() {
                    empty_cols += 1; // don't break yet: wait to see how long the hole is
                }
                continue;
            };
            // a real outage before this column: end the old run here
            if empty_cols as f32 * secs_per_col > MAX_GAP_S {
                if let Some((l, pts)) = run.take() {
                    finish(l, &pts);
                }
                prev = None;
            }
            empty_cols = 0;
            let v = (lo + hi) / 2.0;
            let here: RunPt = (x, y(v), Some((y(hi), y(lo))));
            match (run.as_mut(), prev) {
                (Some(_), Some((px, pv))) => {
                    // every limit crossed between the last column and this one,
                    // in the order the trace passes them
                    let mut cross: Vec<f32> = lims
                        .iter()
                        .copied()
                        .filter(|t| (*t > pv.min(v)) && (*t < pv.max(v)))
                        .collect();
                    cross.sort_by(|a, b| (a - pv).abs().total_cmp(&(b - pv).abs()));
                    let dir = if v > pv { 1e-4 } else { -1e-4 };
                    for t in cross {
                        let pt: RunPt = (px + (x - px) * (t - pv) / (v - pv), y(t), None);
                        let (l, pts) = run.as_mut().unwrap();
                        pts.push(pt);
                        let next = level_of(t + dir); // level just past the limit
                        if next != *l {
                            let (l, pts) = run.take().unwrap();
                            finish(l, &pts);
                            run = Some((next, vec![pt])); // the new run starts on the limit
                        }
                    }
                    let (l, pts) = run.as_mut().unwrap();
                    let lv = level_of(v);
                    if lv != *l {
                        // exactly on a limit: switch here
                        pts.push((x, y(v), None));
                        let (l, pts) = run.take().unwrap();
                        finish(l, &pts);
                        run = Some((lv, vec![(x, y(v), None), here]));
                    } else {
                        pts.push(here);
                    }
                }
                _ => run = Some((level_of(v), vec![here])),
            }
            prev = Some((x, v));
        }
        if let Some((l, pts)) = run.take() {
            finish(l, &pts);
        }
        let [line, l1, l2, l3] = lines;
        let [area, a1, a2, a3] = areas;
        let zone_line = [l1, l2, l3];
        let zone_fill = [a1, a2, a3];

        // 3b) overlay lines (break where there is no data) and the forecast band
        let xt = |t: i64| -> f32 { ((t - start) as f32 / span as f32 * w).clamp(0.0, w) };
        // yesterday and 3-day are solid lines; the forecast is dashed, so it
        // reads as "not measured yet"
        let mut ov_lines: [String; 3] = Default::default();
        for (k, pts) in ov_pts.iter().enumerate() {
            let mut run: Vec<(f32, f32)> = Vec::new();
            for (t, mid, _, _) in pts.iter().chain(std::iter::once(&(0, None, None, None))) {
                match mid {
                    Some(f) => run.push((xt(*t), y(*f))),
                    None => {
                        ov_lines[k] += &if k == 2 { dashed(&run, 7.0, 5.0) } else { polyline(&run) };
                        run.clear();
                    }
                }
            }
        }
        let band: Vec<(f32, f32, f32)> = ov_pts[2] // only the forecast has lo/hi
            .iter()
            .filter_map(|(t, _, lo, hi)| Some((xt(*t), y((*hi)?), y((*lo)?))))
            .collect();
        let mut ov_band = String::new();
        if band.len() >= 2 {
            for (i, (x, top, _)) in band.iter().enumerate() {
                ov_band += &format!("{} {x:.1} {top:.1} ", if i == 0 { 'M' } else { 'L' });
            }
            for (x, _, bot) in band.iter().rev() {
                ov_band += &format!("L {x:.1} {bot:.1} ");
            }
            ov_band += "Z";
        }
        let now_pos = if ahead > 0 { (now - start) as f32 / span as f32 } else { -1.0 };

        // limit lines: fine dots (2 px dot every 7 px), one short segment per
        // dot, because Slint paths have no dash style
        let hline = |f: f32| -> String {
            let mut s = String::new();
            if (f - 50.0).abs() < half {
                let p = y(f);
                let mut x = 1.0;
                while x < w {
                    s += &format!("M {x:.1} {p:.1} L {:.1} {p:.1} ", (x + 2.0).min(w));
                    x += 7.0;
                }
            }
            s
        };
        let mut limit_tags = Vec::new();
        for (name, level, f) in [
            ("ALERT", 1, lim.alert_high), ("ALERT", 1, lim.alert_low),
            ("WARNING", 2, lim.warning_high), ("WARNING", 2, lim.warning_low),
            ("EMERGENCY", 3, lim.emergency_high), ("EMERGENCY", 3, lim.emergency_low),
        ] {
            if (f - 50.0).abs() < half {
                limit_tags.push((y(f) / h, format!("{name} {f:.2}"), level, f > 50.0));
            }
        }

        // 4) square grid of thin solid lines, like an oscilloscope screen.
        //    Rows: 8 (2 per frequency label), so 50 Hz is the middle line.
        //    Columns: a round number of seconds per column, the one that makes
        //    the cells closest to square (10 min on 1920 px: 20 s per column).
        //    Columns sit on round clock times, so they scroll with the data.
        let rows = 2 * YDIV;
        let cell_h = h / rows as f32;
        const STEPS: [i64; 23] = [1, 2, 5, 10, 15, 20, 30, 40, 45, 60, 90, 120, 180, 300, 600,
                                  900, 1200, 1800, 3600, 7200, 10800, 21600, 43200];
        let off_square = |s: &i64| ((w * *s as f32 / span as f32) / cell_h).ln().abs();
        let spc = *STEPS.iter().min_by(|a, b| off_square(a).total_cmp(&off_square(b))).unwrap();
        let px_per_s = w / span as f32;
        // a time label on every column whose time is a multiple of `lab`:
        // the first round step that is a whole number of columns and >= 140 px apart
        const LABELS: [i64; 16] = [60, 120, 180, 300, 360, 600, 900, 1200, 1800, 3600, 7200,
                                   10800, 14400, 21600, 43200, 86400];
        let lab = LABELS
            .iter()
            .copied()
            .find(|l| l % spc == 0 && *l as f32 * px_per_s >= 140.0)
            .unwrap_or(spc * ((140.0 / (spc as f32 * px_per_s)).ceil() as i64).max(1));
        let mut grid = String::new();
        let mut grid_major = String::new();
        let mut yticks = Vec::new();
        for j in 0..=rows {
            let f = 50.0 + half - j as f32 * half / YDIV as f32;
            let p = j as f32 * cell_h;
            let g = if j % 2 == 0 { &mut grid_major } else { &mut grid };
            *g += &format!("M 0 {p:.1} L {w:.1} {p:.1} ");
            if j % 2 == 0 {
                yticks.push((p / h, format!("{f:.2}")));
            }
        }
        let mut xticks = Vec::new();
        let mut t = (start + tz).div_euclid(spc) * spc - tz; // first column at or before start
        if t < start {
            t += spc;
        }
        while t <= start + span {
            let x = (t - start) as f32 * px_per_s;
            if (t + tz).rem_euclid(lab) == 0 {
                grid_major += &format!("M {x:.1} 0 L {x:.1} {h:.1} ");
                let local = (t + tz).rem_euclid(86_400);
                xticks.push((x / w, format!("{:02}:{:02}", local / 3600, (local % 3600) / 60)));
            } else {
                grid += &format!("M {x:.1} 0 L {x:.1} {h:.1} ");
            }
            t += spc;
        }

        View {
            ov_lines,
            ov_band,
            now_pos,
            line,
            area,
            zone_line,
            zone_fill,
            grid,
            grid_major,
            alert: hline(lim.alert_low) + &hline(lim.alert_high),
            warning: hline(lim.warning_low) + &hline(lim.warning_high),
            emergency: hline(lim.emergency_low) + &hline(lim.emergency_high),
            xticks,
            yticks,
            limit_tags,
        }
    }
}

pub fn window_label(secs: i64) -> String {
    if secs >= 3600 {
        let h = secs as f32 / 3600.0;
        if (h - h.round()).abs() < 0.05 {
            format!("{:.0} h", h)
        } else {
            format!("{:.1} h", h)
        }
    } else {
        format!("{} min", (secs + 30) / 60)
    }
}

/// Points -> one unbroken path ("M x y L x y ...").
fn polyline(pts: &[(f32, f32)]) -> String {
    let mut s = String::new();
    for (i, (x, y)) in pts.iter().enumerate() {
        s += &format!("{} {x:.1} {y:.1} ", if i == 0 { 'M' } else { 'L' });
    }
    s
}

/// Points -> dashed path: `on` px drawn, `off` px skipped, measured along the line.
fn dashed(pts: &[(f32, f32)], on: f32, off: f32) -> String {
    let mut s = String::new();
    let mut pos = 0.0; // where we are inside the on+off pattern
    for seg in pts.windows(2) {
        let ((x0, y0), (x1, y1)) = (seg[0], seg[1]);
        let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        let mut d = 0.0; // distance done on this segment
        while d < len {
            let in_dash = pos < on;
            let step = (if in_dash { on - pos } else { on + off - pos }).min(len - d);
            if in_dash {
                let (a, b) = (d / len, (d + step) / len);
                s += &format!("M {:.1} {:.1} L {:.1} {:.1} ",
                    x0 + (x1 - x0) * a, y0 + (y1 - y0) * a, x0 + (x1 - x0) * b, y0 + (y1 - y0) * b);
            }
            d += step;
            pos = (pos + step) % (on + off);
        }
    }
    s
}
