//! The Home page: what you've dictated, and the moving pictures.

use super::visualizer::{self, Canvas, Voice, COLOURS, STYLES};
use super::{Api, Choice, Day, Stats, Swatch, Theme};
use crate::data::RecordingMeta;
use crate::dictation::{self, Phase};
use chrono::{Datelike, Days, NaiveDate};
use slint::{Image, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

thread_local! {
    static PREVIEWS: RefCell<HashMap<String, (Voice, Canvas, Instant)>> = RefCell::default();
}

/// When you last touched the window.
static TOUCHED: Mutex<Option<Instant>> = Mutex::new(None);

/// The pictures move while you're using the window, and rest 20 seconds after you stop.
pub fn touched(using: bool) {
    let was = std::mem::replace(&mut *TOUCHED.lock().unwrap(), using.then(Instant::now));
    if using != was.is_some() {
        super::main_window::pages(move |api| api.set_awake(using));
    }
}

fn rest_if_unused() {
    let last = *TOUCHED.lock().unwrap();
    if last.is_some_and(|t| t.elapsed().as_secs() >= 20) && dictation::phase() == Phase::Idle {
        touched(false);
    }
}

fn colour(c: [f32; 3]) -> slint::Color {
    slint::Color::from_rgb_f32(c[0], c[1], c[2])
}

/// Gives a window your colours.
pub fn dress(t: &Theme) {
    let [a, b, c] = visualizer::colours(&crate::prefs::get().visualizer_colour, t.get_dark());
    t.set_a(colour(a));
    t.set_b(colour(b));
    t.set_c(colour(c));
    // Whichever reads better on the accent.
    let bright = 0.2126 * b[0].powf(2.2) + 0.7152 * b[1].powf(2.2) + 0.0722 * b[2].powf(2.2);
    t.set_on_accent(if bright > 0.18 { slint::Color::from_rgb_u8(11, 15, 18) } else { slint::Color::from_rgb_u8(255, 255, 255) });
    t.set_still(crate::platform::reduce_motion());
}

pub fn connect(api: &Api, theme: slint::Weak<super::MainWindow>) {
    api.set_looks(ModelRc::new(VecModel::from_iter(STYLES.iter().map(|s| Choice { id: s.0.into(), label: s.1.into() }))));
    let swatch = |c: &(&str, &str, [u32; 3])| {
        let [a, b, d] = visualizer::colours(c.0, true).map(colour);
        Swatch { id: c.0.into(), label: c.1.into(), a, b, c: d }
    };
    api.set_colours(ModelRc::new(VecModel::from_iter(COLOURS.iter().map(swatch))));
    api.on_glow(|place, width, height, dark, _| {
        let [a, b, c] = visualizer::colours(&crate::prefs::get().visualizer_colour, true);
        let size = (width.clamp(1.0, 4000.0), height.clamp(1.0, 4000.0));
        if place == "home" {
            return visualizer::glow(size, [0.0; 4], &[(0.5, 0.36, 210.0, b, 0.3), (0.32, 0.5, 260.0, a, 0.12), (0.7, 0.5, 260.0, c, 0.16)]);
        }
        let ground = if dark { [0.07, 0.077, 0.095, 0.74] } else { [0.955, 0.962, 0.975, 0.7] };
        let s = if dark { 0.2 } else { 0.24 };
        visualizer::glow(size, ground, &[(0.0, 1.0, 620.0, a, s), (1.0, 0.0, 680.0, c, s * 1.1), (0.75, 1.1, 420.0, b, s * 0.5)])
    });
    api.on_visual(move |look, offset, width, height, _| {
        use slint::ComponentHandle;
        let Some(w) = theme.upgrade() else { return Image::default() };
        rest_if_unused();
        let dark = w.global::<Theme>().get_dark();
        let (width, height) = (width.min(visualizer::size(&look).0 * 2.0), height);
        PREVIEWS.with_borrow_mut(|all| {
            // One voice for each place it's shown, so two pictures of a style don't speed each other up.
            let scale = w.window().scale_factor();
            let (voice, canvas, last) = all.entry(format!("{look} {offset} {width} {height} {scale}")).or_insert_with(|| {
                let mut v = Voice::default();
                (0..90).for_each(|_| {
                    v.pretend(offset);
                    v.tick(1.0 / 30.0);
                });
                (v, Canvas::new((width, height), scale), Instant::now())
            });
            match (dictation::phase(), super::heard()) {
                (Phase::Recording, (level, bands)) => voice.hear(level, bands),
                (Phase::Idle, _) => voice.pretend(offset),
                _ => voice.think(),
            }
            voice.tick(last.elapsed().as_secs_f32().min(0.06));
            *last = Instant::now();
            canvas.draw(&look, voice, &visualizer::colours(&crate::prefs::get().visualizer_colour, dark));
            canvas.image()
        })
    });
}

pub fn forget_previews() {
    PREVIEWS.with_borrow_mut(HashMap::clear);
}

fn since(range: &str, today: NaiveDate) -> NaiveDate {
    match range {
        "today" => today,
        "week" => today - Days::new(today.weekday().num_days_from_monday() as u64),
        "month" => today.with_day(1).unwrap_or(today),
        "year" => today.with_ordinal(1).unwrap_or(today),
        _ => NaiveDate::MIN,
    }
}

fn words(m: &RecordingMeta) -> i64 {
    m.result.split_whitespace().count() as i64
}

fn thousands(n: i64) -> String {
    let s = n.to_string();
    s.bytes().enumerate().flat_map(|(i, b)| (i > 0 && (s.len() - i) % 3 == 0).then_some(',').into_iter().chain([b as char])).collect()
}

/// Time saved is the time to type the words at 40 a minute, less the time you spent speaking.
pub fn stats(all: &[RecordingMeta], range: &str, today: NaiveDate) -> Stats {
    let from = since(range, today);
    let mine: Vec<_> = all.iter().filter(|m| m.datetime.date() >= from).collect();
    let total: i64 = mine.iter().map(|m| words(m)).sum();
    let minutes = mine.iter().map(|m| m.duration).sum::<i64>() as f64 / 60_000.0;
    let saved = (total as f64 / 40.0 - minutes).max(0.0).round() as i64;
    let apps = mine.iter().map(|m| &m.app_name).filter(|a| !a.is_empty()).collect::<HashSet<_>>().len();
    Stats {
        words: thousands(total).into(),
        speed: if minutes > 0.0 { format!("{:.0}", total as f64 / minutes) } else { "–".into() }.into(),
        saved: if saved < 60 { format!("{saved} min") } else { format!("{} h {} min", saved / 60, saved % 60) }.into(),
        apps: apps.to_string().into(),
    }
}

pub fn days(all: &[RecordingMeta], today: NaiveDate) -> Vec<Day> {
    let first = today - Days::new(13);
    let mut counts = [0i64; 14];
    for m in all {
        if let Some(c) = usize::try_from((m.datetime.date() - first).num_days()).ok().and_then(|i| counts.get_mut(i)) {
            *c += words(m);
        }
    }
    let most = counts.iter().copied().max().unwrap_or(0).max(1) as f32;
    let name = |i: usize| (first + Days::new(i as u64)).format("%-d %b").to_string();
    counts.iter().enumerate().map(|(i, &n)| Day { name: name(i).into(), words: n as i32, share: n as f32 / most, today: i == 13 }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_your_dictation() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap(); // a Thursday
        let said = |days_ago: u64, n: usize, app: &str| RecordingMeta {
            datetime: (today - Days::new(days_ago)).and_hms_opt(9, 0, 0).unwrap(),
            result: vec!["word"; n].join(" "),
            duration: 30_000,
            app_name: app.into(),
            ..Default::default()
        };
        let all = [said(0, 80, "Mail"), said(2, 70, "Mail"), said(5, 60, "Notes"), said(40, 3_000, "")];
        let s = stats(&all, "week", today);
        assert_eq!((s.words.as_str(), s.speed.as_str(), s.saved.as_str(), s.apps.as_str()), ("150", "150", "3 min", "1"));
        let s = stats(&all, "all", today);
        assert_eq!((s.words.as_str(), s.saved.as_str(), s.apps.as_str()), ("3,210", "1 h 18 min", "2"));
        assert_eq!(stats(&[], "all", today).speed, "–");
        let d = days(&all, today);
        assert_eq!((d.len(), d[13].words, d[11].words, d[8].words), (14, 80, 70, 60));
        assert!(d[13].today && d[13].share == 1.0 && d[0].share == 0.0);
    }
}
