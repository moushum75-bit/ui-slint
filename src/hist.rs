//! History data for the plot window: per-second values of a time range, the
//! seven frequency bands, and the chart geometry. Pure functions (no UI, no
//! database), so they can be tested.
pub const BAND_LABELS: [&str; 7] =
    ["<48.86", "48.86-49.00", "49.01-49.50", "49.51-50.00", "50.01-50.50", "50.51-51.00", ">51.00"];
const EDGES: [f32; 6] = [48.86, 49.00, 49.50, 50.00, 50.50, 51.00]; // right-inclusive
const INSIDE: [usize; 2] = [3, 4]; // 49.50 .. 50.50 Hz

pub fn band_of(f: f32) -> usize {
    EDGES.iter().position(|&e| f <= e).unwrap_or(6)
}

/// One second = one slot. `NaN` = no sample.
pub struct Hist {
    pub start: i64, // naive seconds of the first slot
    pub vals: Vec<f32>,
    pub counts: [u64; 7],
    pub present: u64,
    sum: f64,
    min: f32,
    min_t: i64,
    max: f32,
    max_t: i64,
}

/// The limits of the main window: (low, high) for alert, warning and emergency.
#[derive(Clone, Copy, Debug)]
pub struct Lim {
    pub alert: (f32, f32),
    pub warn: (f32, f32),
    pub emerg: (f32, f32),
}

/// 0 normal, 1 alert, 2 warning, 3 emergency (same bands as the backend's processor).
pub fn level_of(f: f32, l: &Lim) -> usize {
    if f >= l.emerg.1 || f <= l.emerg.0 {
        3
    } else if f >= l.warn.1 || f <= l.warn.0 {
        2
    } else if f >= l.alert.1 || f <= l.alert.0 {
        1
    } else {
        0
    }
}

impl Hist {
    pub fn new(start: i64, end: i64) -> Hist {
        let n = (end - start + 1).max(1) as usize;
        Hist { start, vals: vec![f32::NAN; n], counts: [0; 7], present: 0, sum: 0.0, min: f32::MAX, min_t: 0, max: f32::MIN, max_t: 0 }
    }

    pub fn add(&mut self, t: i64, f: f32) {
        let i = t - self.start;
        if i < 0 || i as usize >= self.vals.len() || f.is_nan() {
            return;
        }
        if self.vals[i as usize].is_nan() {
            self.present += 1;
            self.sum += f as f64;
            if f < self.min {
                self.min = f;
                self.min_t = t;
            }
            if f > self.max {
                self.max = f;
                self.max_t = t;
            }
        }
        self.vals[i as usize] = f;
        self.counts[band_of(f)] += 1;
    }

    /// A copy of the seconds `from .. from + len` (`from` may be negative: those seconds are "no data").
    /// The replay draws a window of fixed length that ends at the playing position.
    pub fn window(&self, from: i64, len: usize) -> Hist {
        let mut w = Hist::new(self.start + from, self.start + from + len as i64 - 1);
        for k in 0..len {
            let i = from + k as i64;
            if i >= 0 && (i as usize) < self.vals.len() {
                w.vals[k] = self.vals[i as usize];
            }
        }
        w.present = w.vals.iter().filter(|v| !v.is_nan()).count() as u64;
        w
    }

    /// (minimum, when, maximum, when, average) of the whole range; times are wall-clock seconds.
    pub fn stats(&self) -> Option<(f32, i64, f32, i64, f32)> {
        (self.present > 0).then(|| (self.min, self.min_t, self.max, self.max_t, (self.sum / self.present as f64) as f32))
    }

    pub fn total_s(&self) -> usize {
        self.vals.len()
    }

    pub fn hours(&self) -> [f64; 7] {
        self.counts.map(|c| c as f64 / 3600.0)
    }

    pub fn no_data_hours(&self) -> f64 {
        (self.total_s() as u64 - self.present) as f64 / 3600.0
    }

    /// (inside, outside) hours for the pie: 49.50 .. 50.50 Hz.
    pub fn inside_outside(&self) -> (f64, f64) {
        let h = self.hours();
        let inside: f64 = INSIDE.iter().map(|&i| h[i]).sum();
        (inside, h.iter().sum::<f64>() - inside)
    }
}

pub struct Geo {
    /// the trace, one path per status: 0 normal, 1 alert, 2 warning, 3 emergency
    pub lines: [String; 4],
    pub area: String,
    pub grid: String,
    pub refl: String, // solid 50 Hz base line
    /// dotted reference lines, high and low limit: 0 alert, 1 warning, 2 emergency
    pub limits: [String; 3],
    /// labels of those lines: (height 0 top .. 1 bottom, "ALERT 50.40", status 1..3)
    pub tags: Vec<(f32, String, usize, bool)>,
    pub xticks: Vec<(f32, String)>,
    pub yticks: Vec<(f32, String)>,
    pub ylo: f32, // the frequencies at the bottom and the top of the plot
    pub yhi: f32,
}

/// Trend paths in pixels of a w x h plot. Several seconds share a column; each
/// column is drawn as a min..max stroke so spikes stay visible.
pub fn geometry(hs: &Hist, w: f32, h: f32) -> Geo {
    geometry_view(hs, 0, hs.vals.len(), w, h, None)
}

/// The same for seconds lo..hi only (the zoomed part).
pub fn geometry_view(hs: &Hist, lo: usize, hi: usize, w: f32, h: f32, lim: Option<&Lim>) -> Geo {
    let (w, h) = (w.max(10.0), h.max(10.0));
    let hi = hi.min(hs.vals.len()).max(lo + 2).min(hs.vals.len());
    let lo = lo.min(hi.saturating_sub(2));
    let vals = &hs.vals[lo..hi];
    let start = hs.start + lo as i64;
    let n = vals.len();
    let cols = (w as usize).clamp(2, 1400).min(n.max(2));

    let mut mm: Vec<Option<(f32, f32)>> = Vec::with_capacity(cols);
    let (mut dmin, mut dmax) = (f32::MAX, f32::MIN);
    for c in 0..cols {
        let a = (c * n / cols).min(n - 1);
        let b = ((c + 1) * n / cols).max(a + 1).min(n);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for &v in &vals[a..b] {
            if !v.is_nan() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if hi >= lo {
            dmin = dmin.min(lo);
            dmax = dmax.max(hi);
            mm.push(Some((lo, hi)));
        } else {
            mm.push(None);
        }
    }

    // y range: 49.0 .. 51.5 as before, widened (in 0.5 Hz steps) if the data goes outside
    if let Some(l) = lim {
        // every limit (and the label above it) stays inside the plot
        dmin = dmin.min(l.alert.0.min(l.warn.0).min(l.emerg.0) - 0.05);
        dmax = dmax.max(l.alert.1.max(l.warn.1).max(l.emerg.1) + 0.15);
    }
    let (mut ylo, mut yhi) = (49.0f32, 51.5f32);
    if dmin < ylo {
        ylo = (dmin * 2.0).floor() / 2.0;
    }
    if dmax > yhi {
        yhi = (dmax * 2.0).ceil() / 2.0;
    }
    let y = |f: f32| ((yhi - f) / (yhi - ylo) * h).clamp(0.0, h);

    let mut lines: [String; 4] = Default::default();
    let mut area = String::new();
    let mut run: Option<f32> = None;
    let mut last_x = 0.0;
    let mut prev: Option<(f32, f32, usize)> = None; // x, y, status of the previous column that had data
    let close = |area: &mut String, x0: f32, x1: f32| *area += &format!("L {x1:.1} {h:.1} L {x0:.1} {h:.1} Z ");
    for (c, m) in mm.iter().enumerate() {
        let x = c as f32 * w / (cols - 1) as f32;
        match m {
            Some((lo, hi)) => {
                let lv = lim.map(|l| level_of(*lo, l).max(level_of(*hi, l))).unwrap_or(0);
                let yc = y((lo + hi) / 2.0);
                if let Some((px, py, plv)) = prev {
                    // the piece between two columns gets the worse of the two statuses
                    lines[lv.max(plv)] += &format!("M {px:.1} {py:.1} L {x:.1} {yc:.1} ");
                }
                if hi - lo > 0.0005 {
                    lines[lv] += &format!("M {x:.1} {:.1} L {x:.1} {:.1} ", y(*hi), y(*lo));
                } else if prev.is_none() {
                    lines[lv] += &format!("M {x:.1} {yc:.1} L {:.1} {yc:.1} ", x + 0.6); // a lone point
                }
                let cmd = if run.is_none() { 'M' } else { 'L' };
                area += &format!("{cmd} {x:.1} {yc:.1} ");
                if run.is_none() {
                    run = Some(x);
                }
                last_x = x;
                prev = Some((x, yc, lv));
            }
            None => {
                prev = None;
                if let Some(x0) = run.take() {
                    close(&mut area, x0, last_x);
                }
            }
        }
    }
    if let Some(x0) = run {
        close(&mut area, x0, last_x);
    }

    // dotted grid at round frequencies (50.00 among them), one column per x label
    const DOT: f32 = 2.0;
    const STEP: f32 = 6.0;
    let mut grid = String::new();
    let mut yticks = Vec::new();
    let tick = if yhi - ylo <= 4.0 { 0.5 } else { 1.0 };
    let mut k = (yhi / tick + 0.001).floor() as i32;
    while k as f32 * tick >= ylo - 0.001 {
        let f = k as f32 * tick;
        let p = y(f);
        let mut x = 0.0;
        while x < w {
            grid += &format!("M {x:.1} {p:.1} L {:.1} {p:.1} ", (x + DOT).min(w));
            x += STEP;
        }
        yticks.push((p / h, format!("{f:.2}")));
        k -= 1;
    }
    let xticks = time_ticks(start, n);
    for (pos, _) in &xticks {
        let x = pos * w;
        let mut yy = 0.0;
        while yy < h {
            grid += &format!("M {x:.1} {yy:.1} L {x:.1} {:.1} ", (yy + DOT).min(h));
            yy += STEP;
        }
    }

    // solid 50 Hz base line
    let p = y(50.0);
    let refl = format!("M 0 {p:.1} L {w:.1} {p:.1}");

    // dotted reference lines of the configured limits, labelled "ALERT 50.40" above each
    let mut limits: [String; 3] = Default::default();
    let mut tags = Vec::new();
    if let Some(l) = lim {
        for (i, (name, (low, high))) in [("ALERT", l.alert), ("WARNING", l.warn), ("EMERGENCY", l.emerg)].into_iter().enumerate() {
            for v in [high, low] {
                let p = y(v);
                let mut x = 0.0;
                while x < w {
                    limits[i] += &format!("M {x:.1} {p:.1} L {:.1} {p:.1} ", (x + 3.0).min(w));
                    x += 7.0;
                }
                tags.push((p / h, format!("{name} {v:.2}"), i + 1, v > 50.0));
            }
        }
    }

    Geo { lines, area, grid, refl, limits, tags, xticks, yticks, ylo, yhi }
}

/// Labels at round times (at most about 8): "HH:MM", "MM-DD HH:MM" over more than a day, "MM-DD" for day steps.
pub fn time_ticks(start: i64, total: usize) -> Vec<(f32, String)> {
    const STEPS: [i64; 14] = [60, 120, 300, 600, 900, 1800, 3600, 7200, 10_800, 21_600, 43_200, 86_400, 172_800, 604_800];
    let span = (total as i64 - 1).max(1);
    let step = *STEPS.iter().find(|&&s| span / s <= 8).unwrap_or(&604_800);
    let mut out = Vec::new();
    let mut t = (start + step - 1).div_euclid(step) * step; // wall-clock seconds are multiples of the step from midnight
    while t <= start + span {
        let (_, m, d) = crate::civil_from_days(t.div_euclid(86_400));
        let sod = t.rem_euclid(86_400);
        let label = if step >= 86_400 {
            format!("{m:02}-{d:02}")
        } else if span > 86_400 {
            format!("{m:02}-{d:02} {:02}:{:02}", sod / 3600, (sod % 3600) / 60)
        } else {
            format!("{:02}:{:02}", sod / 3600, (sod % 3600) / 60)
        };
        out.push(((t - start) as f32 / span as f32, label));
        t += step;
    }
    out
}

/// Pie slices as SVG paths in a 100 x 100 box: (inside, outside).
pub fn pie(inside: f64, outside: f64) -> (String, String) {
    let total = inside + outside;
    if total <= 0.0 {
        return (String::new(), String::new());
    }
    let (cx, cy, r) = (50.0f64, 50.0f64, 46.0f64);
    let circle = format!("M {:.1} {cy} A {r} {r} 0 1 1 {:.1} {cy} A {r} {r} 0 1 1 {:.1} {cy} Z", cx - r, cx + r, cx - r);
    let f = inside / total;
    if f >= 0.9999 {
        return (circle, String::new());
    }
    if f <= 0.0001 {
        return (String::new(), circle);
    }
    let a0 = -std::f64::consts::FRAC_PI_2;
    let a1 = a0 + std::f64::consts::TAU * f;
    let a2 = a0 + std::f64::consts::TAU;
    let pt = |a: f64| (cx + r * a.cos(), cy + r * a.sin());
    let slice = |from: f64, to: f64| {
        let (x0, y0) = pt(from);
        let (x1, y1) = pt(to);
        let large = if to - from > std::f64::consts::PI { 1 } else { 0 };
        format!("M {cx} {cy} L {x0:.2} {y0:.2} A {r} {r} 0 {large} 1 {x1:.2} {y1:.2} Z")
    };
    (slice(a0, a1), slice(a1, a2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cal;

    fn day() -> Hist {
        let start = cal::naive_secs((2026, 11, 21), 0, 0, 0);
        Hist::new(start, start + 86_399)
    }

    #[test]
    fn bands_are_right_inclusive() {
        assert_eq!(band_of(48.86), 0);
        assert_eq!(band_of(48.87), 1);
        assert_eq!(band_of(50.00), 3);
        assert_eq!(band_of(50.01), 4);
        assert_eq!(band_of(51.00), 5);
        assert_eq!(band_of(51.01), 6);
    }

    #[test]
    fn hours_and_inside_outside() {
        let mut h = day();
        for s in 0..3600 {
            h.add(h.start + s, 50.0); // band 3, inside
        }
        for s in 3600..5400 {
            h.add(h.start + s, 51.5); // band 6, outside
        }
        assert_eq!(h.present, 5400);
        let (i, o) = h.inside_outside();
        assert!((i - 1.0).abs() < 1e-9 && (o - 0.5).abs() < 1e-9);
        assert!((h.no_data_hours() - (24.0 - 1.5)).abs() < 1e-9);
    }

    #[test]
    fn geometry_breaks_at_gaps_and_has_ticks() {
        let mut h = day();
        for s in 0..3600 {
            h.add(h.start + s, 50.0 + (s as f32 / 600.0).sin() * 0.1);
        }
        for s in 7200..10_800 {
            h.add(h.start + s, 49.9);
        }
        let g = geometry(&h, 800.0, 300.0);
        assert!(g.lines.concat().matches('M').count() >= 2, "gap must start a new stroke");
        assert_eq!(g.yticks.len(), 6); // 51.5 .. 49.0 in 0.5 steps
        assert!(g.yticks.iter().any(|t| t.1 == "50.00"));
        assert!(g.xticks.len() >= 5 && g.xticks.len() <= 10);
        assert_eq!(g.xticks[0].1, "00:00");
    }

    #[test]
    fn data_outside_range_widens_axis() {
        let mut h = day();
        h.add(h.start, 47.2);
        h.add(h.start + 1, 50.0);
        let g = geometry(&h, 400.0, 200.0);
        assert_eq!(g.yticks.last().unwrap().1, "47.00");
    }

    #[test]
    fn zoomed_view_shows_only_its_part() {
        let mut h = day();
        for s in 0..86_400 {
            h.add(h.start + s, if s < 43_200 { 50.0 } else { 50.4 });
        }
        // the second half only: the axis starts at 12:00 and the low part (50.0) is not in it
        let g = geometry_view(&h, 43_200, 86_400, 800.0, 300.0, None);
        assert_eq!(g.xticks[0].1, "12:00");
        assert!(g.xticks.len() >= 4);
        let whole = geometry(&h, 800.0, 300.0);
        assert_ne!(g.lines[0], whole.lines[0]);
        // a tiny part still works (no panic, ticks exist)
        let g = geometry_view(&h, 100, 160, 800.0, 300.0, None);
        assert!(!g.xticks.is_empty());
    }

    fn lim() -> Lim {
        Lim { alert: (49.85, 50.4), warn: (49.5, 51.0), emerg: (49.25, 51.25) }
    }

    #[test]
    fn reference_lines_follow_the_limits() {
        let mut h = day();
        h.add(h.start, 50.0);
        let g = geometry_view(&h, 0, h.total_s(), 700.0, 300.0, Some(&lim()));
        assert!(g.refl.starts_with("M 0 ") && g.refl.matches('M').count() == 1, "the 50 Hz line is solid");
        assert!(g.limits.iter().all(|p| p.matches('M').count() > 50), "dotted lines");
        let texts: Vec<&str> = g.tags.iter().map(|t| t.1.as_str()).collect();
        assert_eq!(texts, ["ALERT 50.40", "ALERT 49.85", "WARNING 51.00", "WARNING 49.50", "EMERGENCY 51.25", "EMERGENCY 49.25"]);
        // changed settings move the lines, and the axis grows so that they stay visible
        let wide = Lim { alert: (49.7, 50.6), warn: (49.0, 51.5), emerg: (48.4, 52.2) };
        let g2 = geometry_view(&h, 0, h.total_s(), 700.0, 300.0, Some(&wide));
        assert_eq!(g2.tags[4].1, "EMERGENCY 52.20");
        assert!(g2.ylo <= 48.4 && g2.yhi >= 52.2);
        assert!(g2.tags.iter().all(|t| (0.0..=1.0).contains(&t.0)));
        assert!(geometry_view(&h, 0, h.total_s(), 700.0, 300.0, None).tags.is_empty());
    }

    #[test]
    fn trace_is_coloured_by_status() {
        assert_eq!((level_of(50.0, &lim()), level_of(50.5, &lim()), level_of(51.0, &lim()), level_of(49.2, &lim())), (0, 1, 2, 3));
        let mut h = day();
        for s in 0..3000 {
            let f = if s < 1000 { 50.0 } else if s < 2000 { 51.1 } else { 51.3 };
            h.add(h.start + s, f);
        }
        let g = geometry_view(&h, 0, 3000, 600.0, 300.0, Some(&lim()));
        assert!(!g.lines[0].is_empty() && g.lines[1].is_empty(), "normal part only in the normal path");
        assert!(!g.lines[2].is_empty(), "warning part");
        assert!(!g.lines[3].is_empty(), "emergency part");
    }

    #[test]
    fn window_is_padded_at_the_start() {
        let mut h = day();
        for s in 0..100 {
            h.add(h.start + s, 50.0 + s as f32 * 0.001);
        }
        let w = h.window(-50, 120); // 50 seconds before the range, then 70 real ones
        assert_eq!(w.total_s(), 120);
        assert!(w.vals[10].is_nan() && !w.vals[60].is_nan());
        assert_eq!(w.present, 70);
        assert_eq!(w.start, h.start - 50);
    }

    #[test]
    fn range_statistics() {
        let mut h = day();
        h.add(h.start + 10, 50.0);
        h.add(h.start + 20, 49.5);
        h.add(h.start + 30, 50.5);
        let (min, min_t, max, max_t, avg) = h.stats().unwrap();
        assert_eq!((min, max), (49.5, 50.5));
        assert_eq!((min_t - h.start, max_t - h.start), (20, 30));
        assert!((avg - 50.0).abs() < 1e-4);
        assert!(day().stats().is_none());
    }

    #[test]
    fn pie_paths() {
        let (i, o) = pie(1.0, 0.0);
        assert!(!i.is_empty() && o.is_empty());
        let (i, o) = pie(3.0, 1.0);
        assert!(i.contains('A') && o.contains('A'));
    }

    #[test]
    fn multi_day_labels() {
        let start = cal::naive_secs((2026, 11, 20), 0, 0, 0);
        let t = time_ticks(start, 3 * 86_400);
        assert!(t.iter().all(|(_, l)| l.contains('-')));
    }
}
