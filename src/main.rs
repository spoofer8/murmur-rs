#![cfg_attr(windows, windows_subsystem = "windows")]

mod audio;
mod corrections;
mod data;
mod dictation;
mod engine;
mod extras;
mod hotkeys;
mod meetings;
mod paster;
mod platform;
mod prefs;
mod prompts;
mod ui;
mod updates;

use std::io::Write;
use std::sync::Mutex;

/// Writes Murmur's own messages to `murmur.log`, started afresh on each launch.
struct Log(Mutex<std::fs::File>);

impl log::Log for Log {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target().starts_with("murmur") || m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let _ = writeln!(self.0.lock().unwrap(), "{} {} {}", chrono::Local::now().format("%H:%M:%S%.3f"), r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "macos")]
    if args.get(1).is_some_and(|a| a == platform::SEPARATE) {
        platform::become_program(&args[2..]);
        std::process::exit(1);
    }
    if let [_, flag, _, engines] = &args[..] {
        if flag == "--worker" {
            return engine::worker::serve(std::path::Path::new(engines));
        }
    }
    if !prefs::is_preview() && !platform::is_first_copy() {
        return;
    }
    let _ = std::fs::create_dir_all(prefs::app_dir());
    if let Ok(f) = std::fs::File::create(prefs::app_dir().join("murmur.log")) {
        let _ = log::set_boxed_logger(Box::new(Log(Mutex::new(f))));
        log::set_max_level(log::LevelFilter::Info);
    }
    let copied = prefs::on_first_run(data::import_original);
    log::info!("Murmur RS {} started; {copied} files brought over", updates::VERSION);
    if updates::install_waiting() {
        return;
    }
    use platform::Permission::*;
    let allowed: Vec<_> = [Microphone, Accessibility, SystemAudio].into_iter().filter(|p| platform::permitted(*p)).collect();
    log::info!("allowed: {allowed:?}; Deepgram key: {}", platform::secret("Deepgram").is_some());
    let ended = ui::run(|| {
        hotkeys::configure();
        hotkeys::install(dictation::run_action);
        meetings::detect::watch();
        engine::make_room_for_games();
        updates::watch();
        platform::on_reopen(|| ui::open(""));
        if !prefs::get().onboarded || prefs::is_preview() {
            ui::open("");
        }
    });
    if let Err(e) = ended {
        log::error!("interface: {e}");
    }
    engine::unload_all();
}
