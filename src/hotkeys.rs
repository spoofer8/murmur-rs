//! Global shortcuts, shared by Mac and Windows. The system's keyboard hook calls `on_key` for every key;
//! it only matches and queues, because a slow hook gets removed by the system. A second thread runs the
//! actions and times push-to-talk.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const CMD: u8 = 1; // the Windows key on Windows
pub const ALT: u8 = 2;
pub const CTRL: u8 = 4;
pub const SHIFT: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    PushStart,
    PushEnd,
    Toggle,
    Cancel,
    Edit,
    PasteLast,
    UndoLast,
    Mode(String),
}

#[derive(Debug, PartialEq)]
enum Event {
    PushDown,
    PushUp,
    OtherKey,
    Run(Action),
}

type Captured = Box<dyn FnOnce(Option<String>) + Send>;

#[derive(Default)]
struct State {
    push: String,
    shortcuts: Vec<(u8, String, Action)>,
    recording: bool,
    push_down: bool,
    /// Keys whose press was swallowed; their release must be swallowed too.
    swallowed: Vec<&'static str>,
    capture: Option<Captured>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static EVENTS: OnceLock<Sender<Event>> = OnceLock::new();

/// "Alt+Cmd+E" → modifiers and key.
fn parse(s: &str) -> Option<(u8, String)> {
    let mut mods = 0;
    let mut key = None;
    for part in s.split('+') {
        match part {
            "Cmd" | "Win" => mods |= CMD,
            "Alt" => mods |= ALT,
            "Ctrl" => mods |= CTRL,
            "Shift" => mods |= SHIFT,
            "" => return None,
            k => key = Some(k.to_string()),
        }
    }
    key.map(|k| (mods, k))
}

pub fn format(mods: u8, key: &str) -> String {
    let cmd = if cfg!(windows) { "Win" } else { "Cmd" };
    let names = [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (CMD, cmd)];
    names.iter().filter(|m| mods & m.0 != 0).map(|m| m.1).chain([key]).collect::<Vec<_>>().join("+")
}

/// How a shortcut is shown: "⌥ Space" on a Mac, "Alt + Space" on Windows.
pub fn pretty(s: &str) -> String {
    if s.is_empty() {
        return "Not set".into();
    }
    let side = |k: &str| k.strip_prefix("Right").map(|r| ("Right ", r.to_string())).or_else(|| k.strip_prefix("Left").map(|r| ("Left ", r.to_string())));
    let one = |k: &str| -> String {
        let (side, k) = side(k).filter(|(_, r)| ["Cmd", "Alt", "Ctrl", "Shift"].contains(&r.as_str())).unwrap_or(("", k.to_string()));
        let k = if cfg!(windows) { k } else { k.replace("Cmd", "⌘").replace("Alt", "⌥").replace("Ctrl", "⌃").replace("Shift", "⇧").replace("Escape", "esc") };
        format!("{side}{k}")
    };
    s.split('+').map(one).collect::<Vec<_>>().join(if cfg!(windows) { " + " } else { " " })
}

/// Reads the shortcuts from the preferences. Call again whenever they change.
pub fn configure() {
    let p = crate::prefs::get();
    let mut list: Vec<(String, Action)> = vec![
        (p.shortcut_toggle, Action::Toggle),
        (p.shortcut_edit, Action::Edit),
        (p.shortcut_paste_last, Action::PasteLast),
        (p.shortcut_undo_last, Action::UndoLast),
    ];
    list.extend(p.mode_shortcuts.into_iter().map(|(k, s)| (s, Action::Mode(k))));
    let mut st = STATE.lock().unwrap();
    let st = st.get_or_insert_default();
    st.push = p.push_to_talk;
    st.shortcuts = list.into_iter().filter_map(|(s, a)| parse(&s).map(|(m, k)| (m, k, a))).collect();
    crate::platform::watch_mouse(st.uses_mouse());
}

/// Escape cancels, but only while recording, so it keeps working everywhere else.
pub fn set_recording(on: bool) {
    STATE.lock().unwrap().get_or_insert_default().recording = on;
}

/// Hands the next shortcut pressed to `done` instead of running it (None: cancelled with Escape).
pub fn capture(done: impl FnOnce(Option<String>) + Send + 'static) {
    STATE.lock().unwrap().get_or_insert_default().capture = Some(Box::new(done));
    crate::platform::watch_mouse(true);
}

pub fn stop_capture() {
    let mut st = STATE.lock().unwrap();
    let st = st.get_or_insert_default();
    st.capture = None;
    crate::platform::watch_mouse(st.uses_mouse());
}

fn is_modifier(key: &str) -> bool {
    ["Cmd", "Alt", "Ctrl", "Shift", "Win"].iter().any(|m| key.ends_with(m)) || key == "Fn"
}

/// Called by the system hook. Returns true when the key belongs to Murmur and other apps shouldn't see it.
pub fn on_key(key: &'static str, down: bool, mods: u8) -> bool {
    let mut guard = STATE.lock().unwrap();
    let Some(st) = guard.as_mut() else { return false };
    let (swallow, event) = st.on_key(key, down, mods);
    drop(guard);
    if let (Some(e), Some(tx)) = (event, EVENTS.get()) {
        let _ = tx.send(e);
    }
    swallow
}

impl State {
    fn uses_mouse(&self) -> bool {
        self.capture.is_some() || self.push.starts_with("Mouse") || self.shortcuts.iter().any(|s| s.1.starts_with("Mouse"))
    }

    fn on_key(&mut self, key: &'static str, down: bool, mods: u8) -> (bool, Option<Event>) {
        if self.capture.is_some() {
            // A lone modifier counts when it's let go, so ⌥Space isn't taken as just ⌥.
            let got = match (is_modifier(key), down) {
                (false, true) if key == "Escape" && mods == 0 => None,
                (false, true) => Some(format(mods, key)),
                (true, false) => Some(key.to_string()),
                _ => return (false, None),
            };
            if !is_modifier(key) {
                self.swallowed.push(key);
            }
            if let Some(done) = self.capture.take() {
                std::thread::spawn(move || {
                    done(got);
                    stop_capture();
                });
            }
            return (true, None);
        }
        if !down {
            if let Some(i) = self.swallowed.iter().position(|k| *k == key) {
                self.swallowed.remove(i);
                return (true, None);
            }
        }
        if key == self.push {
            if down == self.push_down {
                return (false, None); // key repeat
            }
            self.push_down = down;
            return (false, Some(if down { Event::PushDown } else { Event::PushUp }));
        }
        if !down {
            return (false, None);
        }
        if is_modifier(key) {
            return (false, None);
        }
        let hit = if self.recording && key == "Escape" && mods == 0 {
            Some(Action::Cancel)
        } else {
            self.shortcuts.iter().find(|(m, k, _)| *m == mods && k == key).map(|s| s.2.clone())
        };
        match hit {
            Some(_) if self.swallowed.contains(&key) => (true, None), // held down: run once
            Some(a) => {
                self.swallowed.push(key);
                (true, Some(Event::Run(a)))
            }
            None => (false, self.push_down.then_some(Event::OtherKey)),
        }
    }
}

/// Starts listening. `run` is called on Murmur's own thread, never inside the system hook.
pub fn install(run: impl Fn(Action) + Send + 'static) {
    let (tx, rx) = channel();
    if EVENTS.set(tx).is_err() {
        return;
    }
    configure();
    std::thread::Builder::new().name("hotkeys".into()).spawn(move || pump(rx, run)).expect("hotkey thread");
    crate::platform::install_key_hook();
}

/// Push-to-talk starts after the key has been held alone for 180 ms, so ⌘C never starts a recording.
fn pump(rx: Receiver<Event>, run: impl Fn(Action)) {
    const HOLD: Duration = Duration::from_millis(180);
    let (mut waiting, mut started) = (false, false);
    loop {
        let event = if waiting { rx.recv_timeout(HOLD) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match event {
            Err(RecvTimeoutError::Timeout) => {
                waiting = false;
                started = true;
                run(Action::PushStart);
            }
            Err(RecvTimeoutError::Disconnected) => return,
            Ok(Event::PushDown) => waiting = true,
            Ok(Event::OtherKey) => waiting = false,
            Ok(Event::PushUp) => {
                waiting = false;
                if std::mem::take(&mut started) {
                    run(Action::PushEnd);
                }
            }
            Ok(Event::Run(a)) => {
                waiting = false;
                run(a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State {
            push: "RightCmd".into(),
            shortcuts: vec![(ALT, "Space".into(), Action::Toggle), (ALT | CMD, "V".into(), Action::PasteLast)],
            ..Default::default()
        }
    }

    #[test]
    fn matches_and_swallows_shortcuts() {
        let mut s = state();
        assert_eq!(s.on_key("Space", true, ALT), (true, Some(Event::Run(Action::Toggle))));
        assert_eq!(s.on_key("Space", true, ALT), (true, None), "key repeat runs it once");
        assert_eq!(s.on_key("Space", false, 0), (true, None), "the release is swallowed too");
        assert_eq!(s.on_key("Space", true, 0), (false, None), "a plain space is typed");
        assert_eq!(s.on_key("V", true, CMD), (false, None), "⌘V still pastes");
        assert_eq!(s.on_key("Escape", true, 0), (false, None));
        s.recording = true;
        assert_eq!(s.on_key("Escape", true, 0), (true, Some(Event::Run(Action::Cancel))));
    }

    #[test]
    fn push_to_talk_timing() {
        let run = |steps: Vec<(u64, Event)>| {
            let (tx, rx) = channel();
            let (out, got) = channel();
            let t = std::thread::spawn(move || pump(rx, move |a| out.send(a).unwrap()));
            for (wait, e) in steps {
                std::thread::sleep(Duration::from_millis(wait));
                tx.send(e).unwrap();
            }
            drop(tx);
            t.join().unwrap();
            got.iter().collect::<Vec<_>>()
        };
        assert_eq!(run(vec![(0, Event::PushDown), (300, Event::PushUp)]), [Action::PushStart, Action::PushEnd]);
        assert_eq!(run(vec![(0, Event::PushDown), (40, Event::PushUp)]), [], "a tap does nothing");
        assert_eq!(run(vec![(0, Event::PushDown), (40, Event::OtherKey), (250, Event::PushUp)]), [], "⌘C does nothing");
    }

    #[test]
    fn listens_to_the_mouse_only_when_needed() {
        let mut s = state();
        assert!(!s.uses_mouse());
        s.capture = Some(Box::new(|_| ()));
        assert!(s.uses_mouse(), "the shortcut being chosen may be a mouse button");
        s.capture = None;
        s.shortcuts.push((0, "Mouse4".into(), Action::Edit));
        assert!(s.uses_mouse());
    }

    #[test]
    fn names() {
        assert_eq!(parse("Alt+Cmd+E"), Some((ALT | CMD, "E".into())));
        assert_eq!(parse(""), None);
        assert_eq!(parse(&format(CTRL | ALT, "F5")), Some((CTRL | ALT, "F5".into())));
        #[cfg(target_os = "macos")]
        assert_eq!((pretty("Alt+Space").as_str(), pretty("RightCmd").as_str()), ("⌥ Space", "Right ⌘"));
    }
}
