//! The recorder and notifications: glass that floats above every app. A timer moves, fades and sizes them, and
//! draws your voice. It only runs while one of them is on screen.

use super::visualizer::{self, Canvas, Voice};
use super::{native, theme, App, Recorder, Toast};
use crate::audio::BANDS;
use crate::platform;
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;
use std::time::{Duration, Instant};

const TALLER_FOR_WORDS: f32 = 40.0;
const WIDE_FOR_WORDS: f32 = 420.0;
const ROUND: f32 = 28.0;
/// How round the glass is, at most `round` unless it's a circle. Windows rounds these windows itself, by 8.
fn corner((width, height): (f32, f32), round: f32) -> f32 {
    let round = if width < height * 1.2 { height } else { round };
    if cfg!(windows) { 8.0 } else { (height / 2.0).min(round) }
}

const TOAST: (f32, f32) = (400.0, 78.0);

/// Where one window is on its way to.
struct Glide {
    /// 0 gone, 1 fully here.
    here: f32,
    open: bool,
    size: (f32, f32),
    to: (f32, f32),
    above_bottom: f64,
    clicks: bool,
    round: f32,
}

impl Glide {
    fn new(size: (f32, f32), above_bottom: f64, clicks: bool) -> Self {
        Self { here: 0.0, open: false, size, to: size, above_bottom, clicks, round: ROUND }
    }

    /// Moves on by `dt` seconds. False once it's gone.
    fn step(&mut self, dt: f32, still: bool) -> bool {
        let pace = if still { 1.0 } else if self.open { dt / 0.24 } else { dt / 0.15 };
        self.here = (self.here + if self.open { pace } else { -pace }).clamp(0.0, 1.0);
        // Reaches a new size in about a quarter of a second, and exactly.
        let ease = if still { 1.0 } else { 1.0 - (-dt * 18.0).exp() };
        for (now, to) in [(&mut self.size.0, self.to.0), (&mut self.size.1, self.to.1)] {
            *now = if (to - *now).abs() < 0.5 { to } else { *now + (to - *now) * ease };
        }
        self.open || self.here > 0.0
    }

    fn place(&self, window: &slint::Window, still: bool) {
        // Quick at first, then settling.
        let here = 1.0 - (1.0 - self.here).powi(3);
        let size = (self.size.0.round(), self.size.1.round());
        window.set_size(slint::LogicalSize::new(size.0, size.1));
        window.with_winit_window(|w| {
            if let Some(m) = w.current_monitor().or_else(|| w.primary_monitor()) {
                let (screen, at, scale) = (m.size(), m.position(), m.scale_factor());
                let sink = if still { 0.0 } else { 22.0 * (1.0 - here as f64) };
                let x = at.x + ((screen.width as f64 - size.0 as f64 * scale) / 2.0) as i32;
                let y = at.y + (screen.height as f64 - (size.1 as f64 + self.above_bottom - sink) * scale) as i32;
                w.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
            }
            if let Some(v) = native(w) {
                platform::shape_window(v, corner(size, self.round) as f64, here as f64);
            }
        });
    }

    fn settled(&self) -> bool {
        self.open && self.here == 1.0 && self.size == self.to
    }

    fn appear(&mut self, window: &slint::Window, still: bool) {
        self.open = true;
        if !window.is_visible() {
            (self.here, self.size) = (0.0, self.to);
            self.place(window, still);
            if let Err(e) = window.show() {
                return log::error!("window: {e}");
            }
            let clicks = self.clicks;
            window.with_winit_window(|w| {
                super::set_look(w);
                let _ = w.set_cursor_hittest(clicks);
                if let Some(v) = native(w) {
                    platform::float_window(v);
                }
            });
            self.place(window, still);
        }
    }
}

pub struct Floating {
    pub recorder: Recorder,
    pub toast: Toast,
    recorder_glide: Glide,
    toast_glide: Glide,
    voice: Voice,
    canvas: Option<(Canvas, String)>,
    colours: [[f32; 3]; 3],
    thinking: bool,
    /// The system's Reduce Motion.
    still: bool,
    timer: slint::Timer,
    last: Instant,
}

impl Floating {
    pub fn new() -> Result<Self, slint::PlatformError> {
        let (recorder, toast) = (Recorder::new()?, Toast::new()?);
        for w in [recorder.window(), toast.window()] {
            w.on_winit_window_event(|w, e| {
                super::redraw_once_visible(w, e);
                EventResult::Propagate
            });
        }
        Ok(Self {
            recorder,
            toast,
            recorder_glide: Glide::new((0.0, 0.0), 84.0, false),
            toast_glide: Glide::new(TOAST, 196.0, true),
            voice: Voice::default(),
            canvas: None,
            colours: Default::default(),
            thinking: false,
            still: false,
            timer: Default::default(),
            last: Instant::now(),
        })
    }

    pub fn hear(&mut self, level: f32, bands: [f32; BANDS]) {
        self.voice.hear(level, bands);
    }

    fn step(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let still = self.still;
        let recorder = self.recorder.window().is_visible() && {
            if self.thinking {
                self.voice.think();
            }
            self.voice.tick(dt);
            if let Some((c, style)) = &mut self.canvas {
                c.draw(style, &self.voice, &self.colours);
                self.recorder.set_picture(c.image());
            }
            let there = glide(&mut self.recorder_glide, self.recorder.window(), dt, still);
            self.recorder.set_corner(corner(self.recorder_glide.size, self.recorder_glide.round));
            if !there {
                self.canvas = None;
            }
            there
        };
        let toast = self.toast.window().is_visible() && {
            // Nothing moves while you read it.
            glide(&mut self.toast_glide, self.toast.window(), dt, still) && !self.toast_glide.settled()
        };
        if !recorder && !toast {
            self.timer.stop();
        }
    }
}

/// Moves a window one step, and hides it when it's gone.
fn glide(g: &mut Glide, window: &slint::Window, dt: f32, still: bool) -> bool {
    if g.settled() {
        return true;
    }
    let there = g.step(dt, still);
    g.place(window, still);
    if !there {
        let _ = window.hide();
    }
    there
}

fn run(a: &mut App) {
    if !a.floating.timer.running() {
        a.floating.last = Instant::now();
        a.floating.timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), || super::with_app(|a| a.floating.step()));
    }
}

/// Shows a window with `show`. If you're typing in Murmur's own window, the keyboard goes back there.
fn keep_keyboard(a: &mut App, show: impl FnOnce(&mut App)) {
    let typing = a.main.as_ref().is_some_and(|w| w.window().with_winit_window(|w| w.has_focus()).unwrap_or(false));
    a.floating.still = platform::reduce_motion();
    show(a);
    if typing {
        a.main.as_ref().map(|w| w.window().with_winit_window(|w| w.focus_window()));
    }
}

/// The recorder: listening, or `thinking` until the words are ready.
pub fn show_recorder(a: &mut App, thinking: bool) {
    let p = crate::prefs::get();
    let f = &mut a.floating;
    let fresh = !f.recorder.window().is_visible() || !f.recorder_glide.open;
    f.recorder.global::<super::Theme>().set_choice(theme());
    f.thinking = thinking;
    f.colours = visualizer::colours(&p.visualizer_colour, f.recorder.global::<super::Theme>().get_dark());
    if fresh || !thinking {
        f.recorder.set_live("".into());
    }
    if fresh {
        f.voice = Voice::default();
        let scale = if p.small_recorder { visualizer::SMALL } else { 1.0 };
        let (width, height) = visualizer::size(&p.visualizer);
        let size = ((width * scale).round(), (height * scale).round());
        f.recorder.set_scale(scale);
        f.recorder_glide.round = ROUND * scale;
        f.canvas = Some((Canvas::new(size, f.recorder.window().scale_factor()), p.visualizer));
        f.recorder.set_picture_width(size.0);
        f.recorder.set_picture_height(size.1);
        f.recorder_glide.to = size;
    } else if thinking {
        // The words have been heard: the pill draws itself back in.
        f.recorder.set_live("".into());
        f.recorder_glide.to = (f.recorder.get_picture_width(), f.recorder.get_picture_height());
    }
    keep_keyboard(a, |a| a.floating.recorder_glide.appear(a.floating.recorder.window(), a.floating.still));
    run(a);
}

pub fn hide_recorder(a: &mut App) {
    a.floating.recorder_glide.open = false;
}

pub fn show_words(a: &mut App, text: &str) {
    let f = &mut a.floating;
    if !text.is_empty() && f.recorder_glide.open && !f.thinking {
        let scale = f.recorder.get_scale();
        f.recorder_glide.to = (WIDE_FOR_WORDS * scale, f.recorder.get_picture_height() + TALLER_FOR_WORDS * scale);
        f.recorder.set_live(text.into());
    }
}

pub fn show_toast(a: &mut App) {
    a.floating.toast.set_corner(corner(TOAST, ROUND));
    a.floating.toast.global::<super::Theme>().set_choice(theme());
    keep_keyboard(a, |a| a.floating.toast_glide.appear(a.floating.toast.window(), a.floating.still));
    run(a);
}

pub fn hide_toast(a: &mut App) {
    a.floating.toast_glide.open = false;
    run(a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comes_grows_and_leaves() {
        let mut g = Glide::new((200.0, 50.0), 80.0, false);
        g.open = true;
        let steps = (0..60).take_while(|_| g.step(1.0 / 60.0, false) && g.here < 1.0).count();
        assert!(steps < 18, "here within 0.3 s: {steps}");
        g.to = (420.0, 90.0);
        (0..30).for_each(|_| assert!(g.step(1.0 / 60.0, false)));
        assert_eq!(g.size, (420.0, 90.0), "ends exactly at its size");
        g.open = false;
        let steps = (0..60).take_while(|_| g.step(1.0 / 60.0, false)).count();
        assert!(steps < 12, "leaves faster than it came: {steps}");
        g.open = true;
        assert!(g.step(0.016, true) && g.here == 1.0, "no movement with Reduce Motion");
    }
}
