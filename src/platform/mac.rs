//! macOS: keyboard events, the pasteboard, Accessibility, output volume, the keychain and permissions.

use super::App;
use crate::hotkeys::{ALT, CMD, CTRL, SHIFT};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::string::{CFString, CFStringRef};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_app_kit::{NSApplicationActivationPolicy, NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSData, NSPoint, NSRect, NSSize, NSString};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant};

type Ref = *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: extern "C" fn(Ref, u32, Ref, Ref) -> Ref, info: Ref) -> Ref;
    fn CGEventTapEnable(tap: Ref, on: bool);
    fn CGEventGetFlags(e: Ref) -> u64;
    fn CGEventSetFlags(e: Ref, flags: u64);
    fn CGEventGetIntegerValueField(e: Ref, field: u32) -> i64;
    fn CGEventSetIntegerValueField(e: Ref, field: u32, v: i64);
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventPost(tap: u32, e: Ref);
    fn CGEventSourceFlagsState(state: i32) -> u64;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(alloc: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, source: Ref, mode: CFStringRef);
    fn CFRunLoopRun();
    fn CFRelease(r: CFTypeRef);
    static kCFRunLoopCommonModes: CFStringRef;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(e: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(e: CFTypeRef, name: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(e: CFTypeRef, name: CFStringRef, value: CFTypeRef) -> i32;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(v: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}
#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

// MARK: keyboard

const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const MOUSE_DOWN: u32 = 25;
const MOUSE_UP: u32 = 26;
const FIELD_BUTTON: u32 = 3;
const FIELD_REPEAT: u32 = 8;
const FIELD_KEY: u32 = 9;
const FIELD_USER_DATA: u32 = 42;
const F_SHIFT: u64 = 0x2_0000;
const F_CTRL: u64 = 0x4_0000;
const F_ALT: u64 = 0x8_0000;
const F_CMD: u64 = 0x10_0000;
/// Marks Murmur's own key presses, so its shortcuts ignore them.
const OURS: i64 = 0x4D55_524D;

static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TYPED: AtomicU32 = AtomicU32::new(0);

fn mods(flags: u64) -> u8 {
    [(F_CMD, CMD), (F_ALT, ALT), (F_CTRL, CTRL), (F_SHIFT, SHIFT)].iter().filter(|m| flags & m.0 != 0).map(|m| m.1).sum()
}

/// A modifier's key code → its name and the bit that is set while that exact key is down.
fn modifier(code: i64) -> Option<(&'static str, u64)> {
    Some(match code {
        54 => ("RightCmd", 0x10),
        55 => ("LeftCmd", 0x08),
        61 => ("RightAlt", 0x40),
        58 => ("LeftAlt", 0x20),
        60 => ("RightShift", 0x04),
        56 => ("LeftShift", 0x02),
        62 => ("RightCtrl", 0x2000),
        59 => ("LeftCtrl", 0x01),
        63 => ("Fn", 0x80_0000),
        _ => return None,
    })
}

fn key_name(code: i64) -> &'static str {
    const NAMES: [(i64, &str); 73] = [
        (0, "A"), (11, "B"), (8, "C"), (2, "D"), (14, "E"), (3, "F"), (5, "G"), (4, "H"), (34, "I"), (38, "J"), (40, "K"), (37, "L"),
        (46, "M"), (45, "N"), (31, "O"), (35, "P"), (12, "Q"), (15, "R"), (1, "S"), (17, "T"), (32, "U"), (9, "V"), (13, "W"),
        (7, "X"), (16, "Y"), (6, "Z"), (29, "0"), (18, "1"), (19, "2"), (20, "3"), (21, "4"), (23, "5"), (22, "6"), (26, "7"),
        (28, "8"), (25, "9"), (49, "Space"), (53, "Escape"), (36, "Return"), (48, "Tab"), (51, "Delete"), (122, "F1"), (120, "F2"),
        (99, "F3"), (118, "F4"), (96, "F5"), (97, "F6"), (98, "F7"), (100, "F8"), (101, "F9"), (109, "F10"), (103, "F11"),
        (111, "F12"), (105, "F13"), (107, "F14"), (113, "F15"), (106, "F16"), (64, "F17"), (79, "F18"), (80, "F19"), (123, "Left"),
        (124, "Right"), (125, "Down"), (126, "Up"), (27, "-"), (24, "="), (33, "["), (30, "]"), (41, ";"), (39, "'"), (43, ","),
        (47, "."), (44, "/"),
    ];
    NAMES.iter().find(|n| n.0 == code).map_or("Other", |n| n.1)
}

extern "C" fn on_event(_: Ref, kind: u32, e: Ref, _: Ref) -> Ref {
    if kind >= 0xFFFF_FFFE {
        // The system turns a tap off after a hiccup; turn it back on.
        unsafe { CGEventTapEnable(TAP.load(Ordering::Relaxed), true) };
        return e;
    }
    let (flags, code, ours) = unsafe { (CGEventGetFlags(e), CGEventGetIntegerValueField(e, FIELD_KEY), CGEventGetIntegerValueField(e, FIELD_USER_DATA) == OURS) };
    if ours {
        return e;
    }
    let swallow = match kind {
        FLAGS_CHANGED => modifier(code).is_some_and(|(name, bit)| {
            let down = flags & bit != 0;
            crate::hotkeys::on_key(name, down, mods(flags));
            false // other apps must always see modifiers change
        }),
        KEY_DOWN | KEY_UP => {
            if kind == KEY_DOWN && unsafe { CGEventGetIntegerValueField(e, FIELD_REPEAT) } == 0 {
                TYPED.fetch_add(1, Ordering::Relaxed);
            }
            crate::hotkeys::on_key(key_name(code), kind == KEY_DOWN, mods(flags))
        }
        MOUSE_DOWN | MOUSE_UP => {
            let name = match unsafe { CGEventGetIntegerValueField(e, FIELD_BUTTON) } {
                2 => "Mouse3",
                3 => "Mouse4",
                4 => "Mouse5",
                _ => return e,
            };
            crate::hotkeys::on_key(name, kind == MOUSE_DOWN, mods(flags))
        }
        _ => false,
    };
    if swallow { std::ptr::null_mut() } else { e }
}

/// The tap only ever sees mouse buttons, so there's nothing to turn off.
pub fn watch_mouse(_on: bool) {}

/// Listens for shortcuts on its own thread. Waits for the Accessibility permission if it isn't there yet.
pub fn install_key_hook() {
    std::thread::Builder::new()
        .name("keyboard".into())
        .spawn(|| unsafe {
            let mask = [KEY_DOWN, KEY_UP, FLAGS_CHANGED, MOUSE_DOWN, MOUSE_UP].iter().fold(0u64, |m, k| m | 1 << k);
            let tap = loop {
                if can_paste() {
                    let t = CGEventTapCreate(1, 0, 0, mask, on_event, std::ptr::null_mut());
                    if !t.is_null() {
                        break t;
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            };
            TAP.store(tap, Ordering::Relaxed);
            let source = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            log::info!("shortcuts ready");
            CFRunLoopRun();
        })
        .expect("keyboard thread");
}

fn press(key: u16, flags: u64) {
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(std::ptr::null_mut(), key, down);
            if e.is_null() {
                return;
            }
            CGEventSetFlags(e, flags);
            CGEventSetIntegerValueField(e, FIELD_USER_DATA, OURS);
            CGEventPost(0, e);
            CFRelease(e);
        }
    }
}

pub fn send_paste() {
    press(9, F_CMD);
}

pub fn send_copy() {
    press(8, F_CMD);
}

pub fn send_enter() {
    press(36, 0);
}

fn held() -> u8 {
    mods(unsafe { CGEventSourceFlagsState(0) })
}

pub fn shift_down() -> bool {
    held() & SHIFT != 0
}

/// Waits up to `ms` for shortcut keys to be let go, so they don't combine with the keys Murmur sends.
pub fn wait_modifiers_released(ms: u64) {
    let t = Instant::now();
    while held() != 0 && t.elapsed() < Duration::from_millis(ms) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Starts counting the keys you press, for "undo last dictation".
pub fn mark_typing() {
    TYPED.store(0, Ordering::Relaxed);
}

// MARK: clipboard

/// Everything on the clipboard (images and files too), one list of types per item.
pub struct Clipboard(Vec<Vec<(String, Vec<u8>)>>);

pub fn clipboard_seq() -> i64 {
    NSPasteboard::generalPasteboard().changeCount() as i64
}

pub fn clipboard_text() -> String {
    autoreleasepool(|_| NSPasteboard::generalPasteboard().stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string()).unwrap_or_default())
}

pub fn clipboard_set(text: &str) -> bool {
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
    })
}

pub fn clipboard_save() -> Clipboard {
    autoreleasepool(|_| {
        let items = NSPasteboard::generalPasteboard().pasteboardItems();
        let read = |i: Retained<NSPasteboardItem>| i.types().iter().filter_map(|t| Some((t.to_string(), i.dataForType(&t)?.to_vec()))).collect();
        Clipboard(items.map(|a| a.iter().map(read).collect()).unwrap_or_default())
    })
}

pub fn clipboard_restore(saved: Clipboard) {
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let items: Vec<Retained<AnyObject>> = saved.0.into_iter().map(|types| {
            let item = NSPasteboardItem::new();
            for (t, d) in types {
                item.setData_forType(&NSData::with_bytes(&d), &NSString::from_str(&t));
            }
            Retained::into_super(Retained::into_super(item))
        }).collect();
        if !items.is_empty() {
            let array = NSArray::from_retained_slice(&items);
            let _: bool = unsafe { msg_send![&*pb, writeObjects: &*array] };
        }
    })
}

// MARK: Accessibility

pub fn can_paste() -> bool {
    unsafe { AXIsProcessTrusted() }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Range {
    location: isize,
    length: isize,
}
const AX_RANGE: u32 = 4;

/// The text field that has the cursor.
pub struct Field(CFType);
unsafe impl Send for Field {}

impl Field {
    fn attribute(&self, name: &str) -> Option<CFType> {
        copy_attribute(self.0.as_CFTypeRef(), name)
    }

    pub fn text(&self) -> Option<String> {
        self.attribute("AXValue")?.downcast::<CFString>().map(|s| s.to_string())
    }

    fn selection(&self) -> Option<Range> {
        let v = self.attribute("AXSelectedTextRange")?;
        let mut r = Range::default();
        unsafe { AXValueGetValue(v.as_CFTypeRef(), AX_RANGE, &mut r as *mut Range as Ref) }.then_some(r)
    }
}

fn copy_attribute(element: CFTypeRef, name: &str) -> Option<CFType> {
    let mut out: CFTypeRef = std::ptr::null();
    let rc = unsafe { AXUIElementCopyAttributeValue(element, CFString::new(name).as_concrete_TypeRef(), &mut out) };
    (rc == 0 && !out.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(out) })
}

pub fn focused_field() -> Option<Field> {
    let system = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateSystemWide()) };
    // A frozen app must not freeze Murmur with it.
    unsafe { AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), 0.4) };
    copy_attribute(system.as_CFTypeRef(), "AXFocusedUIElement").map(Field)
}

pub fn focused_selection() -> Option<String> {
    focused_field()?.attribute("AXSelectedText")?.downcast::<CFString>().map(|s| s.to_string())
}

/// The text left of the cursor in the focused field, when the app shares it.
pub fn text_before_cursor() -> Option<String> {
    let f = focused_field()?;
    let units: Vec<u16> = f.text()?.encode_utf16().collect();
    let at = f.selection()?.location;
    (at >= 0 && at as usize <= units.len()).then(|| String::from_utf16_lossy(&units[..at as usize]))
}

/// Removes text Murmur just pasted, only if it's still right before the cursor.
pub fn remove_just_pasted(text: &str) -> bool {
    let remove = || -> Option<bool> {
        let f = focused_field()?;
        let (all, text): (Vec<u16>, Vec<u16>) = (f.text()?.encode_utf16().collect(), text.encode_utf16().collect());
        let r = f.selection()?;
        let end = usize::try_from(r.location).ok().filter(|e| r.length == 0 && *e <= all.len())?;
        let start = end.checked_sub(text.len())?;
        if all[start..end] != text[..] {
            return None;
        }
        let range = Range { location: start as isize, length: text.len() as isize };
        let v = unsafe { CFType::wrap_under_create_rule(AXValueCreate(AX_RANGE, &range as *const Range as *const c_void)) };
        let rc = unsafe { AXUIElementSetAttributeValue(f.0.as_CFTypeRef(), CFString::new("AXSelectedTextRange").as_concrete_TypeRef(), v.as_CFTypeRef()) };
        if rc != 0 {
            return None;
        }
        press(51, 0);
        Some(true)
    };
    remove().unwrap_or(false)
}

// MARK: apps

fn describe(a: &NSRunningApplication) -> App {
    let s = |v: Option<Retained<NSString>>| v.map(|s| s.to_string()).unwrap_or_default();
    App { id: s(a.bundleIdentifier()), name: s(a.localizedName()), pid: a.processIdentifier().max(0) as u32 }
}

pub fn foreground_app() -> Option<App> {
    autoreleasepool(|_| NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| describe(&a)))
}

/// Ordinary apps that are open, for "use this mode in" and "record this app".
pub fn visible_apps() -> Vec<App> {
    let me = std::process::id();
    let mut out: Vec<App> = autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace().runningApplications().iter().filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular).map(|a| describe(&a)).collect()
    });
    out.retain(|a| a.pid != me && !a.id.is_empty());
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Opens a web page, a file or a folder with the app the system would use.
pub fn open(target: &str) {
    let _ = std::process::Command::new("/usr/bin/open").arg(target).spawn();
}

// MARK: updates

/// Only an app signed by the maker of this one may replace it. macOS ties your permissions to the same two facts.
const MAKER: &str = "=identifier \"dev.umair.murmur-rs\" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
    and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"37A9CY6R6P\"";
const APP: &str = "Murmur RS.app";

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = std::process::Command::new(program).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

fn signed_by_us(app: &std::path::Path) -> Result<(), String> {
    run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), "-R".as_ref(), MAKER.as_ref(), app.as_ref()])
}

fn bundle() -> Option<std::path::PathBuf> {
    let app = std::env::current_exe().ok()?.ancestors().nth(3)?.to_path_buf();
    app.extension().is_some_and(|e| e == "app").then_some(app)
}

pub fn can_update() -> Result<(), String> {
    let app = bundle().filter(|a| signed_by_us(a).is_ok()).ok_or("This copy was built from source, so it doesn't update itself.")?;
    // Opened from the disk image, or from Downloads, which macOS runs from a hidden read-only place.
    if app.starts_with("/Volumes") || app.components().any(|c| c.as_os_str() == "AppTranslocation") {
        return Err("Drag Murmur RS to your Applications folder so it can update itself.".into());
    }
    Ok(())
}

/// Takes the app out of the downloaded disk image and checks who made it.
pub fn unpack_update(dir: &std::path::Path) -> Result<(), String> {
    let (disk, app) = (dir.join("disk"), dir.join(APP));
    std::fs::create_dir_all(&disk).map_err(|e| e.to_string())?;
    let image = dir.join(crate::updates::FILE);
    let open = ["attach".as_ref(), "-quiet".as_ref(), "-nobrowse".as_ref(), "-readonly".as_ref(), "-mountpoint".as_ref(), disk.as_os_str(), image.as_os_str()];
    run("/usr/bin/hdiutil", &open).map_err(|e| format!("Couldn't open the update: {e}"))?;
    let copied = run("/usr/bin/ditto", &[disk.join(APP).as_ref(), app.as_ref()]);
    let _ = run("/usr/bin/hdiutil", &["detach".as_ref(), "-quiet".as_ref(), "-force".as_ref(), disk.as_ref()]);
    copied.map_err(|e| format!("Couldn't unpack the update: {e}"))?;
    let _ = std::fs::remove_file(image);
    signed_by_us(&app).map_err(|e| format!("The update isn't signed by Murmur's maker, so it wasn't installed. {e}"))
}

/// Swaps the new app in and opens it once this one has quit. The old one stays in `dir` until then.
/// shortcut: both are moved, not copied, so it needs your home and Applications folders on one disk.
pub fn install_update(dir: &std::path::Path) -> Result<(), String> {
    let (new, old) = (dir.join(APP), dir.join("old.app"));
    let here = bundle().ok_or("Murmur isn't running as an app.")?;
    signed_by_us(&new)?;
    std::fs::rename(&here, &old).map_err(|e| format!("Couldn't replace Murmur in {}: {e}", here.display()))?;
    if let Err(e) = std::fs::rename(&new, &here) {
        let _ = std::fs::rename(&old, &here);
        return Err(format!("Couldn't put the new version in place: {e}"));
    }
    let wait = r#"while kill -0 "$0" 2>/dev/null; do sleep 0.1; done; exec /usr/bin/open "$1""#;
    let opened = std::process::Command::new("/bin/sh").args(["-c", wait, &std::process::id().to_string()]).arg(&here).spawn();
    opened.map(drop).map_err(|e| format!("The new version is in place. Open Murmur again to use it. {e}"))
}

pub fn clear_update(dir: &std::path::Path) {
    if dir.join("disk").exists() {
        let _ = run("/usr/bin/hdiutil", &["detach".as_ref(), "-quiet".as_ref(), "-force".as_ref(), dir.join("disk").as_ref()]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The system's file chooser. Waits for an answer, so never call it on the main thread.
pub fn pick_file(extensions: &[&str]) -> Option<std::path::PathBuf> {
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
    let kinds: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
    let (tx, rx) = std::sync::mpsc::channel();
    let show = move || {
        let Some(mtm) = objc2::MainThreadMarker::new() else { return };
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setMessage(Some(&NSString::from_str("Choose an audio or video file")));
        let kinds: Vec<_> = kinds.iter().map(|k| NSString::from_str(k)).collect();
        #[allow(deprecated)] // the replacement needs another framework to turn extensions into types
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&kinds)));
        let chosen = panel.clone();
        // The panel stays open beside Murmur's window, which keeps working.
        panel.beginWithCompletionHandler(&block2::RcBlock::new(move |answer: NSModalResponse| {
            let file = chosen.URL().filter(|_| answer == NSModalResponseOK).and_then(|u| u.path());
            let _ = tx.send(file.map(|p| p.to_string().into()));
        }));
    };
    slint::invoke_from_event_loop(show).ok()?;
    rx.recv().ok().flatten()
}

/// Your settings in the original Murmur, under the names used here.
pub fn original_settings() -> serde_json::Value {
    translate(|key| {
        let out = std::process::Command::new("/usr/bin/defaults").args(["read", "dev.umair.murmur", key]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    })
}

fn translate(read: impl Fn(&str) -> Option<String>) -> serde_json::Value {
    let (mut all, mut meetings) = (serde_json::Map::new(), serde_json::Map::new());
    for (theirs, ours) in [("activeModeKey", "activeModeKey"), ("appTheme", "theme"), ("playbackWhileRecording", "playbackWhileRecording")] {
        // Pausing and muffling aren't offered here; turning it down comes closest.
        all.extend(read(theirs).map(|v| (ours.into(), if v == "pause" || v == "muffle" { "lower".into() } else { v.into() })));
    }
    for (theirs, ours) in [
        ("pasteResult", "pasteResult"), ("holdShiftAutoSend", "holdShiftAutoSend"), ("silenceRemoval", "silenceRemoval"),
        ("dynamicNormalization", "dynamicNormalization"), ("voiceCommands", "voiceCommands"), ("learnFromCorrections", "learnCorrections"), ("liveDictationText", "liveText"),
    ] {
        all.extend(read(theirs).map(|v| (ours.into(), (v == "1").into())));
    }
    all.extend(read("soundVolume").and_then(|v| v.parse::<f64>().ok()).map(|v| ("soundVolume".into(), v.clamp(0.0, 1.0).into())));
    all.extend(read("soundEffectTheme").map(|v| ("sounds".into(), (v != "off").into())));
    all.extend(read("clipboardContent").map(|v| ("keepClipboard".into(), (v == "keep").into())));
    all.extend(read("pushToTalkKeyCode").and_then(|v| v.parse().ok()).map(|c| {
        let name = modifier(c).map_or_else(|| key_name(c), |m| m.0);
        ("pushToTalk".into(), if name == "Other" { "" } else { name }.into())
    }));
    for (theirs, ours) in [("toggleRecording", "shortcutToggle"), ("editSelection", "shortcutEdit"), ("pasteLastDictation", "shortcutPasteLast"), ("undoLastDictation", "shortcutUndoLast")] {
        // {"carbonKeyCode":14,"carbonModifiers":2304}, or 0 when you cleared it.
        all.extend(read(&format!("KeyboardShortcuts_{theirs}")).and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok()).map(|v| {
            let held = v["carbonModifiers"].as_i64().unwrap_or(0);
            let mods = [(256, CMD), (512, SHIFT), (2048, ALT), (4096, CTRL)].iter().filter(|m| held & m.0 != 0).fold(0, |a, m| a | m.1);
            (ours.into(), v["carbonKeyCode"].as_i64().map_or(String::new(), |c| crate::hotkeys::format(mods, key_name(c))).into())
        }));
    }
    if read("autoWatch").is_some_and(|v| v == "0") {
        meetings.insert("detect".into(), "off".into());
    }
    let writer = |v: String| match v.as_str() { "claudeCLI" => "claude", "openAICompatible" => "openai", "none" => "none", _ => "aya" };
    meetings.extend(read("protocolProvider").map(|v| ("notes".into(), writer(v).into())));
    meetings.extend(read("protocolLanguage").map(|v| ("notesLanguage".into(), v.into())));
    meetings.extend(read("liveTranscriptionEnabled").map(|v| ("liveTranscript".into(), (v == "1").into())));
    all.insert("meetings".into(), meetings.into());
    all.into()
}

/// A command that runs `program` as its own app. Otherwise macOS counts what it does as Murmur's, and asks you
/// to give Murmur permissions it doesn't need.
pub fn separate(program: &std::path::Path) -> std::process::Command {
    let mut c = std::process::Command::new(std::env::current_exe().unwrap_or_default());
    c.arg(SEPARATE).arg(program);
    c
}

pub const SEPARATE: &str = "--separate";

/// The other half of `separate`: turns this process into the program. Only returns when that fails.
pub fn become_program(args: &[String]) {
    extern "C" {
        fn posix_spawnattr_init(a: *mut *mut c_void) -> i32;
        fn posix_spawnattr_setflags(a: *mut *mut c_void, flags: i16) -> i32;
        fn responsibility_spawnattrs_setdisclaim(a: *mut *mut c_void, on: i32) -> i32;
        fn posix_spawn(pid: *mut i32, path: *const i8, files: *const c_void, a: *const *mut c_void, argv: *const *const i8, env: *const *const i8) -> i32;
        fn _NSGetEnviron() -> *const *const *const i8;
    }
    const SETEXEC: i16 = 0x40;
    let args: Vec<_> = args.iter().filter_map(|a| std::ffi::CString::new(a.as_str()).ok()).collect();
    let mut argv: Vec<*const i8> = args.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    let mut attributes = std::ptr::null_mut();
    let error = unsafe {
        posix_spawnattr_init(&mut attributes);
        posix_spawnattr_setflags(&mut attributes, SETEXEC);
        responsibility_spawnattrs_setdisclaim(&mut attributes, 1);
        posix_spawn(std::ptr::null_mut(), argv[0], std::ptr::null(), &attributes, argv.as_ptr(), *_NSGetEnviron())
    };
    eprintln!("couldn't start it: {}", std::io::Error::from_raw_os_error(error));
}

/// macOS itself never starts an app twice.
pub fn is_first_copy() -> bool {
    true
}

/// Calls `f` when you open Murmur again while it's running, from the Dock, Finder or Spotlight.
pub fn on_reopen(f: fn()) {
    use objc2::runtime::{Bool, Imp, Sel};
    static REOPEN: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
    extern "C-unwind" fn reopened(_: &AnyObject, _: Sel, _: &AnyObject, _: Bool) -> Bool {
        if let Some(f) = REOPEN.get() {
            f();
        }
        Bool::NO
    }
    let _ = REOPEN.set(f);
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![&*app, delegate] };
    let Some(delegate) = delegate else { return log::warn!("the app has no delegate") };
    // The window library owns the delegate and doesn't handle this message, so it's added here.
    unsafe {
        let imp: Imp = std::mem::transmute(reopened as extern "C-unwind" fn(_, _, _, _) -> _);
        let class = delegate.class() as *const AnyClass as *mut AnyClass;
        objc2::ffi::class_addMethod(class, sel!(applicationShouldHandleReopen:hasVisibleWindows:), imp, c"B@:@B".as_ptr());
        // The system looked at what the delegate can do when it was set; setting it again looks again.
        let none: Option<&AnyObject> = None;
        let _: () = msg_send![&*app, setDelegate: none];
        let _: () = msg_send![&*app, setDelegate: &*delegate];
    }
}

pub fn reveal(path: &std::path::Path) {
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
}

/// Ends a program that doesn't notice Murmur is gone, also when Murmur crashed or was killed: a shell waits on
/// a pipe that closes with Murmur.
pub struct Leash(Option<std::process::Child>);

pub fn bind_child_to_app(child: &std::process::Child) -> Leash {
    use std::process::{Command, Stdio};
    let mut wait = Command::new("/bin/sh");
    wait.args(["-c", "read -r _; kill $0 2>/dev/null", &child.id().to_string()]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    Leash(wait.spawn().map_err(|e| log::warn!("couldn't watch the language engine: {e}")).ok())
}

impl Drop for Leash {
    fn drop(&mut self) {
        if let Some(w) = &mut self.0 {
            let _ = w.wait(); // closes the pipe first
        }
    }
}

/// Game mode is only for Windows, where games and models compete for graphics memory.
pub fn running_game() -> Option<String> {
    None
}

pub fn set_launch_at_login(on: bool) {
    let Some(class) = AnyClass::get(c"SMAppService") else { return };
    unsafe {
        let service: Retained<AnyObject> = msg_send![class, mainAppService];
        let mut err: *mut AnyObject = std::ptr::null_mut();
        let ok: bool = if on { msg_send![&*service, registerAndReturnError: &mut err] } else { msg_send![&*service, unregisterAndReturnError: &mut err] };
        if !ok {
            log::warn!("couldn't change the login item");
        }
    }
}

// MARK: output volume

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(id: u32, a: *const Address, qs: u32, q: *const c_void, size: *mut u32, out: *mut c_void) -> i32;
    fn AudioObjectSetPropertyData(id: u32, a: *const Address, qs: u32, q: *const c_void, size: u32, v: *const c_void) -> i32;
}

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Turns the speakers down to `level` × the current volume while you dictate; None puts them back.
pub fn set_output_volume(level: Option<f32>) {
    static SAVED: std::sync::Mutex<Option<(u32, f32)>> = std::sync::Mutex::new(None);
    let volume = Address { selector: code(b"vmvc"), scope: code(b"outp"), element: 0 };
    let set = |dev: u32, v: f32| unsafe { AudioObjectSetPropertyData(dev, &volume, 0, std::ptr::null(), 4, &v as *const f32 as *const c_void) };
    let mut saved = SAVED.lock().unwrap();
    match level {
        Some(l) if saved.is_none() => unsafe {
            let default = Address { selector: code(b"dOut"), scope: code(b"glob"), element: 0 };
            let (mut dev, mut now, mut size) = (0u32, 0f32, 4u32);
            if AudioObjectGetPropertyData(1, &default, 0, std::ptr::null(), &mut size, &mut dev as *mut u32 as Ref) == 0
                && AudioObjectGetPropertyData(dev, &volume, 0, std::ptr::null(), &mut size, &mut now as *mut f32 as Ref) == 0
            {
                *saved = Some((dev, now));
                set(dev, now * l);
            }
        },
        Some(_) => {}
        None => {
            if let Some((dev, v)) = saved.take() {
                set(dev, v);
            }
        }
    }
}

// MARK: keychain

fn service(name: &str) -> String {
    format!("Murmur RS {name} API key")
}

pub fn secret(name: &str) -> Option<String> {
    if crate::prefs::is_preview() {
        return None;
    }
    let raw = security_framework::passwords::get_generic_password(&service(name), &name.to_lowercase()).ok()?;
    String::from_utf8(raw).ok().filter(|s| !s.is_empty())
}

/// Saves a key, or removes it when `value` is empty.
pub fn set_secret(name: &str, value: &str) -> Result<(), String> {
    let (service, account) = (service(name), name.to_lowercase());
    if value.trim().is_empty() {
        let _ = security_framework::passwords::delete_generic_password(&service, &account);
        return Ok(());
    }
    security_framework::passwords::set_generic_password(&service, &account, value.trim().as_bytes()).map_err(|e| format!("Couldn't save the key: {e}"))
}

// MARK: calls

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(id: u32, a: *const Address, qn: u32, q: *const c_void, size: *mut u32) -> i32;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMCopyAssertionsByProcess(out: *mut CFTypeRef) -> i32;
}

fn audio_property<T>(id: u32, selector: &[u8; 4], empty: T) -> Option<T> {
    let a = Address { selector: u32::from_be_bytes(*selector), scope: u32::from_be_bytes(*b"glob"), element: 0 };
    let (mut v, mut size) = (empty, std::mem::size_of::<T>() as u32);
    let rc = unsafe { AudioObjectGetPropertyData(id, &a, 0, std::ptr::null(), &mut size, &mut v as *mut T as *mut c_void) };
    (rc == 0).then_some(v)
}

/// Apps using a microphone, by bundle ID.
fn microphone_users() -> Vec<(String, u32)> {
    let a = Address { selector: u32::from_be_bytes(*b"prs#"), scope: u32::from_be_bytes(*b"glob"), element: 0 };
    let mut size = 0u32;
    if unsafe { AudioObjectGetPropertyDataSize(1, &a, 0, std::ptr::null(), &mut size) } != 0 {
        return vec![];
    }
    let mut ids = vec![0u32; size as usize / 4];
    if ids.is_empty() || unsafe { AudioObjectGetPropertyData(1, &a, 0, std::ptr::null(), &mut size, ids.as_mut_ptr() as *mut c_void) } != 0 {
        return vec![];
    }
    ids.into_iter().filter(|id| audio_property(*id, b"piri", 0u32) == Some(1)).filter_map(|id| {
        let name: CFTypeRef = audio_property(id, b"pbid", std::ptr::null()).filter(|n: &CFTypeRef| !n.is_null())?;
        let name = unsafe { CFString::wrap_under_create_rule(name as CFStringRef) }.to_string();
        Some((name, audio_property(id, b"ppid", 0u32)?)).filter(|(n, _)| !n.is_empty())
    }).collect()
}

/// Processes keeping the Mac awake for a call, by process name.
fn call_assertions() -> Vec<(String, u32)> {
    use core_foundation::{array::CFArray, dictionary::CFDictionary, number::CFNumber};
    let mut raw: CFTypeRef = std::ptr::null();
    if unsafe { IOPMCopyAssertionsByProcess(&mut raw) } != 0 || raw.is_null() {
        return vec![];
    }
    let all: CFDictionary<CFNumber, CFArray<CFDictionary<CFString, CFType>>> = unsafe { CFDictionary::wrap_under_create_rule(raw as _) };
    let (pids, lists) = all.get_keys_and_values();
    let mut out = vec![];
    for (pid, list) in pids.into_iter().zip(lists) {
        let pid = unsafe { CFNumber::wrap_under_get_rule(pid as _) }.to_i64().unwrap_or(0) as u32;
        let list: CFArray<CFDictionary<CFString, CFType>> = unsafe { CFArray::wrap_under_get_rule(list as _) };
        for a in list.iter() {
            let text = |k: &str| a.find(CFString::new(k)).and_then(|v| v.downcast::<CFString>()).map(|s| s.to_string()).unwrap_or_default();
            let (process, name, kind) = (text("Process Name"), text("AssertName").to_lowercase(), text("AssertType"));
            let p = process.to_lowercase();
            let call = if p.contains("teams") {
                name.contains("call in progress")
            } else if p == "zoom.us" {
                name.contains("zoom") || kind.contains("DisplaySleep")
            } else if p.contains("webex") {
                name.contains("webex") || name.contains("on a call")
            } else {
                name.contains("webrtc") || name.contains("peerconnection")
            };
            if call {
                // "Google Chrome Helper (Renderer)" is Chrome.
                out.push((process.split(" Helper").next().unwrap_or(&process).to_string(), pid));
            }
        }
    }
    out
}

/// Everything that looks like a call right now: (bundle ID or process name, pid).
pub fn call_signals() -> Vec<(String, u32)> {
    let mut all = microphone_users();
    all.extend(call_assertions());
    all
}

/// Titles of an app's windows, the one in front first. A helper process has none, so its app is asked.
pub fn window_titles(pid: u32) -> Vec<String> {
    let running = |p: u32| NSRunningApplication::runningApplicationWithProcessIdentifier(p as i32);
    let bundle = running(pid).and_then(|a| a.bundleIdentifier()).map(|b| b.to_string()).unwrap_or_default();
    let apps = visible_apps();
    let owner = apps.iter().find(|a| a.pid == pid || (!a.id.is_empty() && bundle.starts_with(&format!("{}.", a.id)))).map_or(pid, |a| a.pid);
    let app = unsafe { CFType::wrap_under_create_rule(AXUIElementCreateApplication(owner as i32)) };
    unsafe { AXUIElementSetMessagingTimeout(app.as_CFTypeRef(), 1.0) };
    let title = |w: CFTypeRef| copy_attribute(w, "AXTitle").and_then(|t| t.downcast::<CFString>()).map(|t| t.to_string());
    let mut out: Vec<String> = copy_attribute(app.as_CFTypeRef(), "AXFocusedWindow").and_then(|w| title(w.as_CFTypeRef())).into_iter().collect();
    if let Some(all) = copy_attribute(app.as_CFTypeRef(), "AXWindows").and_then(|w| w.downcast::<core_foundation::array::CFArray>()) {
        out.extend(all.iter().filter_map(|w| title(*w)));
    }
    out
}

// MARK: permissions

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Permission {
    Microphone,
    Accessibility,
    SystemAudio,
}

fn system_audio_status() -> Option<isize> {
    unsafe {
        // Apple has no public way to ask; if this one goes away the permission simply shows as not granted.
        let lib = libloading::Library::new("/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC").ok()?;
        let f: libloading::Symbol<unsafe extern "C" fn(CFStringRef, CFTypeRef) -> isize> = lib.get(b"TCCAccessPreflight\0").ok()?;
        Some(f(CFString::new("kTCCServiceAudioCapture").as_concrete_TypeRef(), std::ptr::null()))
    }
}

pub fn permitted(p: Permission) -> bool {
    match p {
        Permission::Microphone => microphone_status() == 3,
        Permission::Accessibility => can_paste(),
        Permission::SystemAudio => system_audio_status() == Some(0),
    }
}

/// 0 not asked yet, 1 restricted, 2 denied, 3 allowed.
fn microphone_status() -> isize {
    let Some(class) = AnyClass::get(c"AVCaptureDevice") else { return 0 };
    unsafe { msg_send![class, authorizationStatusForMediaType: &*NSString::from_str("soun")] }
}

/// Shows the system's question, or opens System Settings when it was already answered.
pub fn request(p: Permission) {
    let settings = |pane: &str| open(&format!("x-apple.systempreferences:com.apple.preference.security?{pane}"));
    match p {
        // Opening the microphone makes the system ask.
        Permission::Microphone if microphone_status() == 0 => drop(std::thread::spawn(crate::audio::touch_microphone)),
        Permission::Microphone => settings("Privacy_Microphone"),
        Permission::Accessibility => {
            use core_foundation::{boolean::CFBoolean, dictionary::CFDictionary};
            let o = CFDictionary::from_CFType_pairs(&[(CFString::new("AXTrustedCheckOptionPrompt"), CFBoolean::true_value())]);
            if !unsafe { AXIsProcessTrustedWithOptions(o.as_CFTypeRef()) } {
                settings("Privacy_Accessibility");
            }
        }
        // Recording the speakers makes the system ask.
        Permission::SystemAudio if system_audio_status() == Some(2) => drop(std::thread::spawn(crate::audio::touch_speakers)),
        Permission::SystemAudio => settings("Privacy_AudioCapture"),
    }
}

// MARK: windows

/// Makes a window float above everything on liquid glass, without taking the keyboard.
pub fn float_window(view: *mut c_void) {
    unsafe {
        let view = &*(view as *const AnyObject);
        let window: Option<Retained<AnyObject>> = msg_send![view, window];
        let Some(window) = window else { return };
        // Join all spaces, stay put in Mission Control, sit beside full-screen apps, skip ⌘`.
        let behaviour: usize = 1 | 1 << 4 | 1 << 6 | 1 << 8;
        let _: () = msg_send![&*window, setCollectionBehavior: behaviour];
        let _: () = msg_send![&*window, setLevel: 25isize];
        let _: () = msg_send![&*window, setHidesOnDeactivate: false];
        let _: () = msg_send![&*window, setHasShadow: true];
        glass_behind(view, true);
        let _: () = msg_send![&*window, orderFrontRegardless];
    }
}

/// Rounds a floating window's glass and fades the whole window, 0 to 1.
pub fn shape_window(view: *mut c_void, radius: f64, alpha: f64) {
    unsafe {
        let view = &*(view as *const AnyObject);
        let window: Option<Retained<AnyObject>> = msg_send![view, window];
        let Some(window) = window else { return };
        let _: () = msg_send![&*window, setAlphaValue: alpha];
        let Some(glass) = glass_behind(view, true) else { return };
        if msg_send![&*glass, respondsToSelector: sel!(setCornerRadius:)] {
            let _: () = msg_send![&*glass, setCornerRadius: radius];
        } else {
            let _: () = msg_send![&*glass, setWantsLayer: true];
            let layer: Option<Retained<AnyObject>> = msg_send![&*glass, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setCornerRadius: radius];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        let _: () = msg_send![&*window, invalidateShadow];
    }
}

/// What's behind a window's see-through pixels, made the first time. The floating ones get Liquid Glass (macOS 26 and
/// later). A whole window gets a wash of the system's window colour, which follows the theme by itself, over the blur
/// that `main_window` asks for: clear Liquid Glass that size doesn't blur, so you'd read the window behind through it.
unsafe fn glass_behind(view: &AnyObject, liquid: bool) -> Option<Retained<AnyObject>> {
    unsafe {
        let window: Option<Retained<AnyObject>> = msg_send![view, window];
        let window = window?;
        if let Some(there) = beside(view, "glass") {
            return Some(there);
        }
        let colours = AnyClass::get(c"NSColor")?;
        // Not quite clear for the main window, or the system blurs a square and leaves corners sticking out.
        let clear: Retained<AnyObject> = msg_send![colours, colorWithWhite: 1.0f64, alpha: if liquid { 0.0f64 } else { 0.001 }];
        let _: () = msg_send![&*window, setOpaque: false];
        let _: () = msg_send![&*window, setBackgroundColor: &*clear];
        let modern = AnyClass::get(c"NSGlassEffectView").filter(|_| liquid);
        let class = if liquid { modern.or(AnyClass::get(c"NSVisualEffectView"))? } else { AnyClass::get(c"NSBox")? };
        let glass = put_behind(view, class, "glass", msg_send![view, frame])?;
        if modern.is_some() {
            let _: () = msg_send![&*glass, setStyle: CLEAR];
        } else if liquid {
            let _: () = msg_send![&*glass, setMaterial: 13isize]; // HUD
            let _: () = msg_send![&*glass, setBlendingMode: 0isize]; // what's behind the window
            let _: () = msg_send![&*glass, setState: 1isize]; // also while another app is in front
        } else {
            let colour: Retained<AnyObject> = msg_send![colours, windowBackgroundColor];
            let _: () = msg_send![&*glass, setBoxType: 4isize]; // plain
            let _: () = msg_send![&*glass, setBorderWidth: 0.0f64];
            let _: () = msg_send![&*glass, setFillColor: &*colour];
        }
        let _: () = msg_send![&*glass, setAutoresizingMask: 18usize]; // grows with the window
        Some(glass)
    }
}

/// How much of what's behind the main window its wash covers.
const WASH: f64 = 0.25;
/// The clear style of `NSGlassEffectView`; 0 is the regular, cloudier one.
const CLEAR: isize = 1;

/// One of our own views behind `view`, by name.
unsafe fn beside(view: &AnyObject, name: &str) -> Option<Retained<AnyObject>> {
    unsafe {
        let frame_view: Option<Retained<AnyObject>> = msg_send![view, superview];
        let all: Retained<AnyObject> = msg_send![&*frame_view?, subviews];
        let (count, wanted): (usize, _) = (msg_send![&*all, count], NSString::from_str(&format!("murmur-{name}")));
        (0..count).map(|i| -> Retained<AnyObject> { msg_send![&*all, objectAtIndex: i] }).find(|v| {
            let id: Option<Retained<NSString>> = msg_send![&**v, identifier];
            id.is_some_and(|id| id.isEqualToString(&wanted))
        })
    }
}

/// Adds a view just behind `view`, in front of any that are there already.
unsafe fn put_behind(view: &AnyObject, class: &AnyClass, name: &str, frame: NSRect) -> Option<Retained<AnyObject>> {
    unsafe {
        let frame_view: Option<Retained<AnyObject>> = msg_send![view, superview];
        let new: *mut AnyObject = msg_send![class, alloc];
        let new: *mut AnyObject = msg_send![new, initWithFrame: frame];
        let new = Retained::from_raw(new)?;
        let _: () = msg_send![&*new, setIdentifier: &*NSString::from_str(&format!("murmur-{name}"))];
        let _: () = msg_send![&*frame_view?, addSubview: &*new, positioned: -1isize, relativeTo: view];
        Some(new)
    }
}

pub fn has_glass() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// Puts a pane of Liquid Glass behind part of the main window: x, y, width and height from the top left. It fades in,
/// changes shape smoothly, and fades out when it has no width.
pub fn glass_pane(view: *mut c_void, name: &str, [x, y, width, height]: [f64; 4], radius: f64) {
    unsafe {
        let view = &*(view as *const AnyObject);
        let Some(class) = AnyClass::get(c"NSGlassEffectView") else { return };
        glass_behind(view, false); // first, or it would end up in front of the panes
        let frame_view: Option<Retained<AnyObject>> = msg_send![view, superview];
        let Some(frame_view) = frame_view else { return };
        let there = beside(view, name);
        let seen = there.as_ref().is_some_and(|p| -> bool { let a: f64 = msg_send![&**p, alphaValue]; a > 0.0 });
        let still = reduce_motion();
        let fade = |pane: &AnyObject, to: f64| {
            let moving: Retained<AnyObject> = msg_send![pane, animator];
            let _: () = msg_send![if still { pane } else { &*moving }, setAlphaValue: to];
        };
        if width <= 0.0 {
            if let Some(pane) = there.filter(|_| seen) {
                fade(&pane, 0.0);
            }
            return;
        }
        let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        let frame: NSRect = msg_send![view, convertRect: frame, toView: &*frame_view];
        let Some(pane) = there.or_else(|| put_behind(view, class, name, frame)) else { return };
        let _: () = msg_send![&*pane, setStyle: CLEAR];
        let _: () = msg_send![&*pane, setCornerRadius: radius];
        // The sidebar grows with the window, the tools stay at its right edge, and all of them at its top.
        let sticks: usize = match name { "side" => 16 | 4, "tools" | "search" => 8 | 1, "stage" => 8 | 1 | 4, _ => 8 | 4 };
        let _: () = msg_send![&*pane, setAutoresizingMask: sticks];
        let was: NSRect = msg_send![&*pane, frame];
        let resized = was.size.width != frame.size.width && was.size.height == frame.size.height;
        if seen && resized && !still && (name == "tools" || name == "back") {
            let target: Retained<AnyObject> = msg_send![&*pane, animator];
            let _: () = msg_send![&*target, setFrame: frame];
        } else {
            let _: () = msg_send![&*pane, setFrame: frame];
        }
        if !seen {
            let _: () = msg_send![&*pane, setAlphaValue: 0.0f64];
            fade(&pane, 1.0);
        }
    }
}

/// The system's Reduce Motion setting.
pub fn reduce_motion() -> bool {
    let Some(class) = AnyClass::get(c"NSWorkspace") else { return false };
    unsafe {
        let all: Retained<AnyObject> = msg_send![class, sharedWorkspace];
        msg_send![&*all, accessibilityDisplayShouldReduceMotion]
    }
}

/// The system's Reduce Transparency setting.
fn reduce_transparency() -> bool {
    let Some(class) = AnyClass::get(c"NSWorkspace") else { return false };
    unsafe {
        let all: Retained<AnyObject> = msg_send![class, sharedWorkspace];
        msg_send![&*all, accessibilityDisplayShouldReduceTransparency]
    }
}

/// The main window: glass all over, with an empty toolbar so the system makes room around its three buttons.
pub fn glass_window(view: *mut c_void) {
    unsafe {
        let view = &*(view as *const AnyObject);
        if let Some(wash) = glass_behind(view, false) {
            // The blur doesn't follow Reduce Transparency the way Liquid Glass does.
            let _: () = msg_send![&*wash, setAlphaValue: if reduce_transparency() { 1.0 } else { WASH }];
        }
        let window: Option<Retained<AnyObject>> = msg_send![view, window];
        let Some(window) = window else { return };
        let bar: Option<Retained<AnyObject>> = msg_send![&*window, toolbar];
        if bar.is_none() {
            let Some(class) = AnyClass::get(c"NSToolbar") else { return };
            let bar: Retained<AnyObject> = msg_send![class, new];
            let _: () = msg_send![&*window, setToolbar: &*bar];
            let _: () = msg_send![&*window, setToolbarStyle: 3isize]; // unified
            let _: () = msg_send![&*window, setTitlebarSeparatorStyle: 1isize]; // none
        }
    }
}

/// Shows Murmur in the Dock while its window is open, and only in the menu bar otherwise.
pub fn set_in_dock(on: bool) {
    if crate::prefs::is_preview() {
        return;
    }
    use objc2::MainThreadMarker;
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if on { NSApplicationActivationPolicy::Regular } else { NSApplicationActivationPolicy::Accessory });
    if on {
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_over_settings() {
        let theirs = [
            ("appTheme", "dark"), ("playbackWhileRecording", "keep"), ("KeyboardShortcuts_toggleRecording", "0"),
            ("KeyboardShortcuts_editSelection", r#"{"carbonKeyCode":14,"carbonModifiers":2304}"#), ("pushToTalkKeyCode", "54"),
            ("voiceCommands", "0"), ("protocolProvider", "claudeCLI"), ("autoWatch", "1"),
        ];
        let p: crate::prefs::Prefs = serde_json::from_value(translate(|k| theirs.iter().find(|t| t.0 == k).map(|t| t.1.to_string()))).unwrap();
        assert_eq!((p.theme.as_str(), p.playback_while_recording.as_str(), p.shortcut_toggle.as_str()), ("dark", "keep", ""));
        assert_eq!((p.shortcut_edit.as_str(), p.push_to_talk.as_str()), ("Alt+Cmd+E", "RightCmd"));
        assert_eq!((p.voice_commands, p.paste_result), (false, true), "what they don't say stays as it was");
        assert_eq!((p.meetings.notes.as_str(), p.meetings.detect.as_str()), ("claude", "ask"));
        let nothing: crate::prefs::Prefs = serde_json::from_value(translate(|_| None)).unwrap();
        assert_eq!(nothing, Default::default());
    }
}
