//! The tray icon, the recorder and notifications (the main window is in `main_window.rs`). Windows live on
//! the main thread; every function here can be called from any thread.

mod float;
mod home;
mod main_window;
mod settings;
mod setup;
mod visualizer;

pub use main_window::{history_changed, live_lines_changed, meetings_changed, open, settings_changed};
pub use setup::wrote;

use crate::dictation::{self, Phase};
use slint::{winit_030::winit, ComponentHandle};
use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Duration;

slint::include_modules!();

struct App {
    tray: Tray,
    floating: float::Floating,
    toast_timer: slint::Timer,
    /// Only exists while it's open: closing it gives its memory back.
    main: Option<MainWindow>,
    clock: slint::Timer,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Only on the main thread.
fn with_app(f: impl FnOnce(&mut App)) {
    APP.with_borrow_mut(|a| a.as_mut().map(f)).unwrap_or(())
}

fn on_ui(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_app(f));
}

/// Runs the app until Quit. `started` runs once the interface can take calls.
pub fn run(started: impl FnOnce() + 'static) -> Result<(), slint::PlatformError> {
    #[cfg_attr(windows, allow(unused_mut))]
    let mut events = winit::event_loop::EventLoop::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        events.with_activation_policy(ActivationPolicy::Accessory).with_activate_ignoring_other_apps(false);
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_event_loop_builder(events)
        // The app you're dictating into keeps the keyboard when the recorder or a notification appears.
        .with_winit_window_attributes_hook(|a| if a.title.starts_with("Murmur ") { quiet(a.with_active(false)) } else { glassy(a) })
        .select()?;
    let tray = Tray::new()?;
    tray.set_ink_glyph(tray_icon(0));
    tray.set_white_glyph(tray_icon(255));
    tray.on_open(|page| open(&page));
    tray.on_meeting(|| match crate::meetings::recording() {
        Some(_) => crate::meetings::stop(true),
        None => crate::meetings::start("", "", false),
    });
    tray.on_use_mode(|key| settings::set("/activeModeKey", &key));
    tray.on_dictate(|| drop(std::thread::spawn(|| dictation::toggle(None))));
    tray.on_paste_last(|| drop(std::thread::spawn(dictation::paste_last)));
    tray.on_undo_last(|| drop(std::thread::spawn(dictation::undo_last)));
    tray.on_quit(|| drop(slint::quit_event_loop()));
    // The recorder and notifications exist from the start: a new window is only real a moment later, too late
    // to tell the system it isn't an ordinary one.
    APP.set(Some(App { tray, floating: float::Floating::new()?, toast_timer: Default::default(), main: None, clock: Default::default() }));
    settings_changed();
    slint::Timer::single_shot(Duration::ZERO, started);
    let ended = slint::run_event_loop_until_quit();
    APP.set(None);
    ended
}

#[cfg(windows)]
fn quiet(a: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    winit::platform::windows::WindowAttributesExtWindows::with_skip_taskbar(a, true)
}

#[cfg(not(windows))]
fn quiet(a: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    a
}

/// The main window: glass from edge to edge, with the system's buttons on top of it.
#[cfg(target_os = "macos")]
fn glassy(a: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    use winit::platform::macos::WindowAttributesExtMacOS;
    a.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true)
}

#[cfg(windows)]
fn glassy(a: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    use winit::platform::windows::{BackdropType, IconExtWindows, WindowAttributesExtWindows};
    // Number 1 in packaging/windows/app.rc. The taskbar wants a bigger one than the title bar.
    let icon = |size: u32| winit::window::Icon::from_resource(1, Some((size, size).into())).ok();
    a.with_transparent(true).with_system_backdrop(BackdropType::TransientWindow).with_window_icon(icon(32)).with_taskbar_icon(icon(64))
}

/// The app icon's two arches, the back one fainter.
fn tray_icon(shade: u8) -> slint::Image {
    let mut px = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(36, 36);
    for (i, p) in px.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % 36) as f32 + 0.5, (i / 36) as f32 + 0.5);
        // How much of this pixel an arch covers: a half circle on two legs.
        let arch = |cx: f32| {
            let away = if y < 15.0 { ((x - cx).hypot(y - 15.0) - 6.0).abs() } else { ((x - cx).abs() - 6.0).hypot((y - 27.0).max(0.0)) };
            (2.9 - away).clamp(0.0, 1.0)
        };
        *p = slint::Rgba8Pixel::new(shade, shade, shade, (arch(24.0).max(arch(12.0) * 0.55) * 255.0) as u8);
    }
    slint::Image::from_rgba8(px)
}

fn theme() -> i32 {
    match crate::prefs::get().theme.as_str() {
        "light" => 1,
        "dark" => 2,
        _ => 0,
    }
}

/// Matches a window's title bar and glass to the chosen appearance; None follows the system.
fn set_look(w: &winit::window::Window) {
    use winit::window::Theme;
    w.set_theme([None, Some(Theme::Light), Some(Theme::Dark)][theme() as usize]);
}

/// When a window comes into view, Slint forgets which parts of it depend on what, so later changes wouldn't show
/// until something else drew the window again.
fn redraw_once_visible(w: &slint::Window, e: &winit::event::WindowEvent) {
    if matches!(e, winit::event::WindowEvent::Occluded(false)) {
        w.request_redraw();
    }
}

/// The system's own handle: a view on a Mac, a window on Windows.
fn native(w: &winit::window::Window) -> Option<*mut std::ffi::c_void> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr()),
        #[cfg(windows)]
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut _),
        _ => None,
    }
}

pub fn phase_changed(p: Phase) {
    on_ui(move |a| {
        a.tray.set_dictating(p == Phase::Recording);
        if let Some(w) = &a.main {
            let api = w.global::<Api>();
            if p == Phase::Recording {
                api.set_tried("".into());
            }
            api.set_phase(match p { Phase::Idle => "", Phase::Recording => "listening", _ => "thinking" }.into());
        }
        if p == Phase::Idle || !crate::prefs::get().show_recorder {
            float::hide_recorder(a);
        } else {
            float::show_recorder(a, p != Phase::Recording);
        }
    });
}

static HEARD: Mutex<(f32, [f32; crate::audio::BANDS])> = Mutex::new((0.0, [0.0; crate::audio::BANDS]));

/// What the microphone hears right now.
pub fn hear(level: f32, bands: [f32; crate::audio::BANDS]) {
    *HEARD.lock().unwrap() = (level, bands);
    on_ui(move |a| a.floating.hear(level, bands));
}

fn heard() -> (f32, [f32; crate::audio::BANDS]) {
    *HEARD.lock().unwrap()
}

pub fn live_text(text: &str) {
    let text = text.to_string();
    on_ui(move |a| float::show_words(a, &text));
}

/// Quits, from any thread.
pub fn quit() {
    on_ui(|_| drop(slint::quit_event_loop()));
}

pub fn game_changed() {
    main_window::pages(main_window::show_game);
}

pub fn updates_changed() {
    main_window::pages(main_window::show_updates);
}

pub fn toast(title: &str, body: &str) {
    show_toast(title, body, "", || {});
}

/// With a button that opens a page of the main window.
pub fn toast_open(title: &str, body: &str, page: &'static str) {
    show_toast(title, body, "Open", move || open(page));
}

pub fn toast_action(title: &str, body: &str, action: &str, act: impl FnOnce() + Send + 'static) {
    show_toast(title, body, action, act);
}

fn show_toast(title: &str, body: &str, action: &str, act: impl FnOnce() + Send + 'static) {
    let (title, body, action) = (title.to_string(), body.to_string(), action.to_string());
    on_ui(move |a| {
        let t = &a.floating.toast;
        t.set_heading(title.into());
        t.set_body(body.into());
        // Something to press needs longer than something to read.
        let secs = if action.is_empty() { 5 } else { 10 };
        t.set_action(action.into());
        t.on_dismiss(|| on_ui(float::hide_toast));
        let act = RefCell::new(Some(act));
        t.on_act(move || {
            if let Some(f) = act.take() {
                std::thread::spawn(f);
            }
            on_ui(float::hide_toast);
        });
        float::show_toast(a);
        a.toast_timer.start(slint::TimerMode::SingleShot, Duration::from_secs(secs), || on_ui(float::hide_toast));
    });
}
