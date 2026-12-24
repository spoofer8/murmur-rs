//! The moving pictures of your voice. Each style draws the same `Voice` its own way, pixel by pixel, so it looks
//! the same on every system and costs a fraction of a millisecond.

use crate::audio::BANDS;
use std::f32::consts::{PI, TAU};

/// Id, name, and the size of the recorder it goes in.
pub const STYLES: [(&str, &str, (f32, f32)); 6] = [
    ("aurora", "Aurora", (232.0, 56.0)),
    ("equaliser", "Equaliser", (204.0, 56.0)),
    ("wave", "Waveform", (220.0, 52.0)),
    ("orb", "Orb", (84.0, 84.0)),
    ("dots", "Dots", (204.0, 56.0)),
    ("strings", "Strings", (232.0, 56.0)),
];

type Rgb = [f32; 3];
pub const COLOURS: [(&str, &str, [u32; 3]); 5] = [
    ("lagoon", "Lagoon", [0x34e0a1, 0x22c3e6, 0x4f7dff]),
    ("ember", "Ember", [0xffc24b, 0xff7a4d, 0xff4d7e]),
    ("iris", "Iris", [0x5aa9ff, 0x8f7bff, 0xf07bd8]),
    ("meadow", "Meadow", [0xd6f25c, 0x5fe08a, 0x1fb5a3]),
    ("mono", "Mono", [0xffffff, 0xd4d9e0, 0x9aa3af]),
];

/// How much smaller the small recorder is.
pub const SMALL: f32 = 0.65;

pub fn size(style: &str) -> (f32, f32) {
    STYLES.iter().find(|s| s.0 == style).unwrap_or(&STYLES[0]).2
}

/// The three colours of a palette. On light glass they're deepened, and Mono turns to ink.
pub fn colours(id: &str, dark: bool) -> [Rgb; 3] {
    let c = COLOURS.iter().find(|c| c.0 == id).unwrap_or(&COLOURS[0]);
    let all = if c.0 == "mono" && !dark { [0x16181b, 0x4a515b, 0x7a828d] } else { c.2 };
    all.map(|v| [16, 8, 0].map(|s| (v >> s & 255) as f32 / 255.0 * if dark || c.0 == "mono" { 1.0 } else { 0.82 }))
}

const PAST: usize = 72;

/// What's being drawn: loudness, pitch bands and the last few seconds, all eased so nothing ever jumps.
pub struct Voice {
    level: f32,
    bands: [f32; BANDS],
    past: [f32; PAST],
    /// How far the past has scrolled towards its next step, 0…1.
    scroll: f32,
    /// Runs faster the louder you are.
    phase: f32,
    time: f32,
    target: (f32, [f32; BANDS]),
}

impl Default for Voice {
    fn default() -> Self {
        Self { level: 0.0, bands: [0.0; BANDS], past: [0.0; PAST], scroll: 0.0, phase: 0.0, time: 0.0, target: (0.0, [0.0; BANDS]) }
    }
}

impl Voice {
    pub fn hear(&mut self, level: f32, bands: [f32; BANDS]) {
        self.target = (level.clamp(0.0, 1.0), bands);
    }

    /// Thinking: a calm wave that travels across until the words are ready.
    pub fn think(&mut self) {
        let at = (self.time * 0.9).fract() * 1.6 - 0.3;
        let bands = std::array::from_fn(|i| 0.62 * (-((i as f32 / BANDS as f32 - at) * 5.0).powi(2)).exp());
        self.target = (0.26 + 0.08 * (self.time * 4.0).sin(), bands);
    }

    /// Something like speech, for the previews.
    pub fn pretend(&mut self, offset: f32) {
        let t = self.time + offset;
        let syllable = (0.5 + 0.5 * (t * 7.3).sin()) * (0.55 + 0.45 * (t * 3.1 + 1.0).sin());
        let phrase = ((t * 0.9).sin() * 1.8 + 1.1).clamp(0.0, 1.0);
        let level = (0.12 + 0.8 * syllable * phrase).clamp(0.0, 1.0);
        let bands = std::array::from_fn(|i| {
            let x = i as f32 / BANDS as f32;
            let near = |c: f32, w: f32| (-((x - c) / w).powi(2)).exp();
            let shape = near(0.18, 0.16) + 0.8 * near(0.45 + 0.16 * (t * 1.7).sin(), 0.12) + 0.5 * near(0.75, 0.14) * (0.5 + 0.5 * (t * 5.0).sin());
            level * shape * (0.75 + 0.25 * (t * 11.0 + i as f32 * 2.1).sin())
        });
        self.target = (level, bands);
    }

    pub fn tick(&mut self, dt: f32) {
        // Up quickly so every syllable shows, down slowly so it doesn't flicker.
        let ease = |now: &mut f32, to: f32| *now += (to - *now) * (1.0 - (-dt * if to > *now { 26.0 } else { 8.0 }).exp());
        ease(&mut self.level, self.target.0);
        for (b, t) in self.bands.iter_mut().zip(self.target.1) {
            ease(b, t.clamp(0.0, 1.0));
        }
        self.time += dt;
        self.phase += dt * (1.1 + 3.4 * self.level);
        self.scroll += dt * 24.0;
        while self.scroll >= 1.0 {
            self.scroll -= 1.0;
            self.past.rotate_left(1);
            // What was heard, not the eased value, so every syllable stays visible.
            self.past[PAST - 1] = self.target.0;
        }
    }

    /// A band by position, 0…1, smoothly between neighbours.
    fn band(&self, x: f32) -> f32 {
        let p = x.clamp(0.0, 1.0) * (BANDS - 1) as f32;
        let i = (p as usize).min(BANDS - 2);
        self.bands[i] + (self.bands[i + 1] - self.bands[i]) * (p - i as f32)
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0))
}

fn along(c: &[Rgb; 3], x: f32) -> Rgb {
    if x < 0.5 { mix(c[0], c[1], x * 2.0) } else { mix(c[1], c[2], x * 2.0 - 1.0) }
}

/// The height of a smooth line through `points` at `t`, counted in points. Between two of them it never leaves the
/// range they span (Fritsch and Carlson's monotone curve), so it doesn't show more or less than was really there.
fn between(points: &[f32], t: f32) -> f32 {
    let Some(last) = points.len().checked_sub(2) else { return points.first().copied().unwrap_or(0.0) };
    let i = (t.max(0.0) as usize).min(last);
    let rise = |i: usize| points[i + 1] - points[i];
    let lean = |i: usize| match i {
        0 => rise(0),
        i if i > last => rise(last),
        i if rise(i - 1) * rise(i) <= 0.0 => 0.0,
        i => 2.0 * rise(i - 1) * rise(i) / (rise(i - 1) + rise(i)),
    };
    let t = (t - i as f32).clamp(0.0, 1.0);
    let (t2, t3) = (t * t, t * t * t);
    points[i] * (2.0 * t3 - 3.0 * t2 + 1.0) + lean(i) * (t3 - 2.0 * t2 + t) + points[i + 1] * (3.0 * t2 - 2.0 * t3) + lean(i + 1) * (t3 - t2)
}

/// A picture with premultiplied alpha, at the screen's own resolution.
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    /// Pixels per point.
    scale: f32,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(size: (f32, f32), scale: f32) -> Self {
        let (width, height) = ((size.0 * scale).round().max(1.0) as usize, (size.1 * scale).round().max(1.0) as usize);
        Self { width, height, scale, px: vec![[0.0; 4]; width * height] }
    }

    fn over(&mut self, x: usize, y: usize, c: Rgb, a: f32) {
        let a = a.clamp(0.0, 1.0);
        let p = &mut self.px[y * self.width + x];
        for i in 0..3 {
            p[i] = c[i] * a + p[i] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    }

    /// A capsule standing on `x`, reaching `half` above and below `y`. In points.
    fn capsule(&mut self, x: f32, y: f32, half: f32, radius: f32, c: Rgb, alpha: f32) {
        let s = self.scale;
        let (cx, cy, half, r) = (x * s, y * s, (half - radius).max(0.0) * s, radius * s);
        let span = |c: f32, r: f32, max: usize| ((c - r).floor().max(0.0) as usize)..((c + r).ceil().max(0.0) as usize).min(max);
        for py in span(cy, half + r + 1.0, self.height) {
            for px in span(cx, r + 1.0, self.width) {
                let (dx, dy) = (px as f32 + 0.5 - cx, ((py as f32 + 0.5 - cy).abs() - half).max(0.0));
                let away = (dx * dx + dy * dy).sqrt() - r;
                let a = (0.5 - away).clamp(0.0, 1.0) * alpha;
                if a > 0.004 {
                    self.over(px, py, c, a);
                }
            }
        }
    }

    /// A line through `shares` (0 to 1) that fades out below. The first and last sit `edge` points from the sides, and
    /// so do the highest and lowest from the top and bottom.
    pub fn curve(&mut self, shares: &[f32], edge: f32, c: Rgb) {
        let (edge, half) = (edge * self.scale, self.scale);
        let (wide, tall) = (self.width as f32 - 2.0 * edge, self.height as f32 - 2.0 * edge);
        let bottom = edge + tall;
        let at = |x: f32| bottom - between(shares, (x - edge) / wide * (shares.len() as f32 - 1.0)) * tall;
        for x in edge as usize..((edge + wide).max(0.0) as usize).min(self.width) {
            let line = at(x as f32 + 0.5);
            // A steep line covers more of a column than a flat one.
            let steep = (at(x as f32 + 1.0) - at(x as f32)).hypot(1.0);
            for y in (line - (half + 1.0) * steep).max(0.0) as usize..self.height {
                let p = y as f32 + 0.5;
                let fade = if p > line { 0.3 * ((bottom - p) / tall).max(0.0) } else { 0.0 };
                self.over(x, y, c, (half + 0.5 - (p - line).abs() / steep).clamp(0.0, 1.0).max(fade));
            }
        }
    }

    pub fn image(&self) -> slint::Image {
        let mut out = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(self.width as u32, self.height as u32);
        for (o, p) in out.make_mut_slice().iter_mut().zip(&self.px) {
            // Most of a picture is empty, and the buffer starts out that way.
            if p[3] > 0.0 {
                let [r, g, b, a] = p.map(|v| (v * 255.0 + 0.5) as u8);
                *o = slint::Rgba8Pixel::new(r.min(a), g.min(a), b.min(a), a);
            }
        }
        slint::Image::from_rgba8_premultiplied(out)
    }

    pub fn draw(&mut self, style: &str, v: &Voice, c: &[Rgb; 3]) {
        self.px.fill([0.0; 4]);
        match style {
            "equaliser" => self.equaliser(v, c),
            "wave" => self.wave(v, c),
            "orb" => self.orb(v, c),
            "dots" => self.dots(v, c),
            "strings" => self.strings(v, c),
            _ => self.aurora(v, c),
        }
    }

    fn points(&self) -> (f32, f32) {
        (self.width as f32 / self.scale, self.height as f32 / self.scale)
    }

    /// Folded ribbons of light, crossing each other.
    fn aurora(&mut self, v: &Voice, c: &[Rgb; 3]) {
        let (w, h) = (self.width as f32, self.height as f32);
        const RIBBONS: [(f32, f32, f32, f32); 4] = [(1.15, 1.0, 0.0, 0.0), (1.65, -1.35, 1.9, 0.5), (0.85, 0.75, 3.7, 1.0), (2.3, -1.9, 5.2, 0.3)];
        for x in 0..self.width {
            let at = (x as f32 + 0.5) / w;
            let narrow = (1.0 - (2.0 * at - 1.0).powi(2)).powi(2);
            for (k, &(waves, speed, start, tint)) in RIBBONS.iter().enumerate() {
                let loud = 0.05 + 0.6 * v.level + 0.35 * v.band(k as f32 * 0.24 + 0.08);
                let turn = at * waves * TAU + v.phase * speed * 1.6 + start;
                let a = turn.sin() * narrow * loud * h * 0.46;
                let b = (turn * 0.93 + 1.1).sin() * narrow * loud * h * -0.3;
                let (top, bottom) = (a.min(b) + h / 2.0, a.max(b) + h / 2.0);
                let colour = along(c, (tint * 0.7 + at * 0.3).fract().max(if tint == 1.0 { 0.85 } else { 0.0 }));
                let soft = 0.75 * self.scale;
                for y in (top - soft).max(0.0) as usize..((bottom + soft).max(0.0) as usize + 1).min(self.height) {
                    let p = y as f32 + 0.5;
                    let out = (top - p).max(p - bottom).max(0.0);
                    // Like silk: thin in the middle, gathered towards its lower edge.
                    let hang = ((p - top) / (bottom - top).max(1.0)).clamp(0.0, 1.0);
                    let body = (0.3 + 0.55 * hang * hang) * (1.0 - out / soft).clamp(0.0, 1.0);
                    self.over(x, y, colour, body * narrow.sqrt());
                }
            }
        }
    }

    /// Low notes in the middle, high ones at the ends.
    fn equaliser(&mut self, v: &Voice, c: &[Rgb; 3]) {
        let (w, h) = self.points();
        let n = ((w - 28.0) / 6.0).floor().max(1.0) as usize;
        for i in 0..n {
            let at = i as f32 / (n - 1).max(1) as f32;
            let out = (2.0 * at - 1.0).abs();
            let rest = 0.035 * (1.0 + (v.time * 2.4 - out * 5.0).sin());
            let tall = (v.band(0.08 + out * 0.85) * (1.0 - 0.35 * out) + rest).min(1.0);
            let half = 1.75 + tall * (h / 2.0 - 8.0);
            let x = w / 2.0 + (i as f32 - (n - 1) as f32 / 2.0) * 6.0;
            self.capsule(x, h / 2.0, half, 1.75, along(c, at), 0.55 + 0.45 * tall.sqrt());
        }
    }

    /// The last few seconds, newest on the right.
    fn wave(&mut self, v: &Voice, c: &[Rgb; 3]) {
        let (w, h) = self.points();
        let n = ((w - 24.0) / 5.0) as usize;
        for i in 0..n.min(PAST) {
            let from_right = i as f32 + v.scroll;
            let x = w - 14.0 - from_right * 5.0;
            let at = 1.0 - from_right / n as f32;
            // Strokes grow in at the right and fade out at the left.
            let born = (from_right / 1.5).min(1.0);
            let l = v.past[PAST - 1 - i] * born;
            let fade = (at * 4.0).clamp(0.0, 1.0) * born;
            self.capsule(x, h / 2.0, 1.4 + l * (h / 2.0 - 9.0), 1.4, along(c, at), fade * (0.4 + 0.6 * l.sqrt()));
        }
    }

    /// A drop of coloured glass that swells and wobbles.
    fn orb(&mut self, v: &Voice, c: &[Rgb; 3]) {
        let (w, h) = (self.width as f32, self.height as f32);
        let side = w.min(h);
        let base = side * (0.29 + 0.08 * v.level);
        let lobes: [(f32, f32, f32); 4] = std::array::from_fn(|k| (k as f32 + 2.0, (0.018 + 0.11 * v.band(k as f32 * 0.22)) / (1.0 + k as f32 * 0.45), v.phase * [0.9, -1.2, 1.5, -0.7][k] + k as f32 * 1.7));
        let lights: [(f32, f32); 3] = std::array::from_fn(|k| {
            let a = v.phase * [0.7, -0.5, 0.9][k] + k as f32 * TAU / 3.0;
            (a.cos() * base * 0.55, a.sin() * base * 0.55)
        });
        for y in 0..self.height {
            for x in 0..self.width {
                let (dx, dy) = (x as f32 + 0.5 - w / 2.0, y as f32 + 0.5 - h / 2.0);
                let far = (dx * dx + dy * dy).sqrt();
                if far > side / 2.0 {
                    continue;
                }
                let turn = dy.atan2(dx);
                let r = base * (1.0 + lobes.iter().map(|&(n, a, p)| a * (n * turn + p).sin()).sum::<f32>());
                let near = far / r;
                let cover = (r - far + 0.5).clamp(0.0, 1.0);
                if cover == 0.0 {
                    continue;
                }
                let (mut colour, mut sum) = ([0.0; 3], 0.0);
                for (k, l) in lights.iter().enumerate() {
                    let d = ((dx - l.0).powi(2) + (dy - l.1).powi(2)) / (base * base);
                    let part = 1.0 / (0.12 + d);
                    sum += part;
                    (0..3).for_each(|i| colour[i] += c[k][i] * part);
                }
                let colour = colour.map(|x| x / sum);
                // Darker at the edge and a soft light at the top left.
                let edge = near.powi(4);
                let shine = (1.0 - ((dx + base * 0.32).powi(2) + (dy + base * 0.42).powi(2)).sqrt() / (base * 0.6)).max(0.0).powi(2);
                let colour = mix(mix(colour, [0.0; 3], 0.16 * edge), [1.0; 3], 0.3 * shine + 0.18 * (near * PI).sin().max(0.0) * v.level);
                self.over(x, y, colour, cover);
            }
        }
    }

    /// A board of small lights.
    fn dots(&mut self, v: &Voice, c: &[Rgb; 3]) {
        let (w, h) = self.points();
        let step = 7.0;
        let (cols, rows) = (((w - 24.0) / step) as usize, ((h - 12.0) / step) as usize);
        for i in 0..cols {
            let at = i as f32 / (cols - 1).max(1) as f32;
            let tall = v.band(0.08 + (2.0 * at - 1.0).abs() * 0.85);
            for j in 0..rows {
                let out = ((j as f32 - (rows - 1) as f32 / 2.0) / (rows as f32 / 2.0)).abs();
                let lit = ((tall * 1.25 - out) * 3.0 + 0.4).clamp(0.0, 1.0);
                let shimmer = 0.5 + 0.5 * (v.time * 2.2 - at * 7.0 + out * 2.0).sin();
                let (x, y) = (w / 2.0 + (i as f32 - (cols - 1) as f32 / 2.0) * step, h / 2.0 + (j as f32 - (rows - 1) as f32 / 2.0) * step);
                let r = 1.0 + 1.35 * lit;
                self.capsule(x, y, r, r, along(c, at), 0.16 + 0.12 * shimmer + 0.72 * lit);
            }
        }
    }

    /// Fine lines, plucked by your voice.
    fn strings(&mut self, v: &Voice, c: &[Rgb; 3]) {
        const LINES: usize = 9;
        let (w, h) = (self.width as f32, self.height as f32);
        for k in 0..LINES {
            let part = k as f32 / (LINES - 1) as f32;
            let loud = 0.1 + 0.95 * v.level + 0.5 * v.band(part * 0.8);
            let line = |x: f32| {
                let at = x / w;
                let narrow = (1.0 - (2.0 * at - 1.0).powi(2)).powf(1.5);
                let bend = (at * TAU * 1.25 + v.phase * 1.5 + part * 1.5).sin() + 0.45 * (at * TAU * 2.6 - v.phase * 2.1 + part * 2.6).sin();
                h / 2.0 + (bend * loud * (0.3 + 0.7 * part)).tanh() * narrow * h * 0.42
            };
            let colour = along(c, part);
            let half = 0.55 * self.scale;
            for x in 0..self.width {
                let (a, b) = (line(x as f32), line(x as f32 + 1.0));
                let (top, bottom) = (a.min(b) - half, a.max(b) + half);
                let ends = (x as f32 / w * 7.0).min((1.0 - x as f32 / w) * 7.0).clamp(0.0, 1.0);
                for y in (top - 1.0).max(0.0) as usize..((bottom + 1.0).max(0.0) as usize + 1).min(self.height) {
                    let cover = ((y as f32 + 1.0).min(bottom) - (y as f32).max(top)).clamp(0.0, 1.0);
                    self.over(x, y, colour, cover * ends * (0.35 + 0.6 * part));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(c: &Canvas) -> f32 {
        c.px.iter().map(|p| p[3]).sum()
    }

    #[test]
    fn every_style_shows_your_voice() {
        for ((id, _, (w, h)), scale) in STYLES.into_iter().flat_map(|s| [(s, 1.0), (s, SMALL)]) {
            let size = (w * scale, h * scale);
            let (mut quiet, mut loud) = (Voice::default(), Voice::default());
            for _ in 0..90 {
                loud.hear(0.9, [0.8; BANDS]);
                quiet.tick(1.0 / 60.0);
                loud.tick(1.0 / 60.0);
            }
            let mut c = Canvas::new(size, 2.0);
            c.draw(id, &quiet, &colours("lagoon", true));
            let still = light(&c);
            c.draw(id, &loud, &colours("lagoon", true));
            assert!(still > 20.0 * scale, "{id} is never blank");
            assert!(light(&c) > still * 1.25, "{id} at {scale} grows with your voice: {still} → {}", light(&c));
            assert!(c.px.iter().flatten().all(|v| (0.0..=1.001).contains(v)), "{id}");
            // Any size, however small.
            Canvas::new((3.0, 2.0), 1.0).draw(id, &loud, &colours("mono", false));
        }
    }

    #[test]
    fn a_curve_shows_what_was_there() {
        let days = [0.0, 0.0, 1.0, 0.1, 0.1, 0.6, 0.8, 0.0];
        for (i, d) in days.iter().enumerate() {
            assert!((between(&days, i as f32) - d).abs() < 1e-5, "day {i}");
        }
        for step in 0..=700 {
            let t = step as f32 / 100.0;
            let (a, b) = (days[(t as usize).min(6)], days[(t as usize + 1).min(7)]);
            assert!((a.min(b) - 1e-5..=a.max(b) + 1e-5).contains(&between(&days, t)), "{t}: {}", between(&days, t));
        }
        assert_eq!((between(&[], 0.0), between(&[0.4], 3.0)), (0.0, 0.4));
        for shares in [&days[..], &[0.0; 14], &[], &[1.0]] {
            for size in [(300.0, 90.0), (3.0, 2.0)] {
                let mut c = Canvas::new(size, 2.0);
                c.curve(shares, 5.0, [1.0; 3]);
                assert!(c.px.iter().flatten().all(|v| (0.0..=1.001).contains(v)));
            }
        }
    }

    /// Writes every style at a few moments to a picture: MURMUR_SHEET=/tmp/sheet.bmp cargo test sheet -- --ignored
    #[test]
    #[ignore]
    fn sheet() {
        let Ok(to) = std::env::var("MURMUR_SHEET") else { return };
        let (cell, moments) = ((250.0, 96.0), 4);
        let (w, h) = (cell.0 as usize * 2 * moments, cell.1 as usize * 2 * STYLES.len() * 2);
        let mut out = vec![0u8; w * h * 3];
        for (n, (id, _, size)) in STYLES.iter().enumerate() {
            for dark in [true, false] {
                let mut v = Voice::default();
                let ground = if dark { [0.13, 0.14, 0.16] } else { [0.93, 0.94, 0.95] };
                for m in 0..moments {
                    for _ in 0..[20, 45, 30, 60][m] {
                        if m == 3 { v.think() } else { v.pretend(0.4) }
                        v.tick(1.0 / 60.0);
                    }
                    let mut c = Canvas::new(*size, 2.0);
                    let t = std::time::Instant::now();
                    c.draw(id, &v, &colours(COLOURS[(n + m) % 5].0, dark));
                    if dark && m == 1 {
                        println!("{id}: {:.2} ms", t.elapsed().as_secs_f32() * 1000.0);
                    }
                    let (ox, oy) = (m * 500 + (500 - c.width) / 2, (n * 2 + !dark as usize) * 192 + (192 - c.height) / 2);
                    for y in 0..192 {
                        for x in 0..500 {
                            let (px, py) = (m * 500 + x, (n * 2 + !dark as usize) * 192 + y);
                            let p = if (ox..ox + c.width).contains(&px) && (oy..oy + c.height).contains(&py) { c.px[(py - oy) * c.width + px - ox] } else { [0.0; 4] };
                            for i in 0..3 {
                                out[((h - 1 - py) * w + px) * 3 + 2 - i] = ((p[i] + ground[i] * (1.0 - p[3])) * 255.0) as u8;
                            }
                        }
                    }
                }
            }
        }
        let mut bmp = b"BM".to_vec();
        for v in [54 + out.len() as u32, 0, 54, 40, w as u32, h as u32, 1 | 24 << 16, 0, out.len() as u32, 2835, 2835, 0, 0] {
            bmp.extend(v.to_le_bytes());
        }
        bmp.extend(out);
        std::fs::write(to, bmp).unwrap();
    }
}
