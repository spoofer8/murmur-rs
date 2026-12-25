//! Windows: keyboard and mouse hooks, the clipboard, UI Automation, apps and games, output volume, saved
//! keys and calls. Offers the same functions as `mac.rs`.

use super::App;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eCapture, eConsole, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
use windows::Win32::Security::Credentials::{CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard, SetClipboardData};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{RegCloseKey, RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, ShellExecuteW, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

// MARK: child processes

pub type Leash = ();

/// Puts llama-server in a job that is killed when Murmur exits, even if Murmur crashes.
pub fn bind_child_to_app(child: &std::process::Child) {
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else { return 0 };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32);
        job.0 as usize
    });
    if job == 0 {
        return;
    }
    unsafe {
        if let Ok(p) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, child.id()) {
            let _ = AssignProcessToJobObject(HANDLE(job as _), p);
            let _ = CloseHandle(p);
        }
    }
}

// MARK: foreground app

fn exe_name(pid: u32) -> Option<String> {
    exe_path(pid).and_then(|p| std::path::Path::new(&p).file_name().map(|f| f.to_string_lossy().to_lowercase()))
}

fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn app_for(hwnd: HWND) -> Option<App> {
    if hwnd.is_invalid() {
        return None;
    }
    let pid = window_pid(hwnd);
    let exe = exe_name(pid)?;
    let name = pretty_name(&exe);
    Some(App { id: exe, name, pid })
}

/// "msedge.exe" → "Microsoft Edge"; others become their exe name, capitalised, without ".exe".
fn pretty_name(exe: &str) -> String {
    let known = [
        ("msedge.exe", "Microsoft Edge"), ("chrome.exe", "Google Chrome"), ("firefox.exe", "Firefox"),
        ("ms-teams.exe", "Microsoft Teams"), ("teams.exe", "Microsoft Teams"), ("outlook.exe", "Outlook"),
        ("olk.exe", "Outlook"), ("winword.exe", "Word"), ("excel.exe", "Excel"), ("powerpnt.exe", "PowerPoint"),
        ("code.exe", "Visual Studio Code"), ("explorer.exe", "File Explorer"), ("notepad.exe", "Notepad"),
        ("windowsterminal.exe", "Windows Terminal"), ("discord.exe", "Discord"), ("slack.exe", "Slack"),
    ];
    if let Some((_, n)) = known.iter().find(|(e, _)| *e == exe) {
        return n.to_string();
    }
    let stem = exe.trim_end_matches(".exe");
    let mut c = stem.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn foreground_app() -> Option<App> {
    app_for(unsafe { GetForegroundWindow() })
}

// MARK: game detection

/// Programs that cover the screen but aren't games.
const NOT_GAMES: [&str; 14] = [
    "explorer.exe", "msedge.exe", "chrome.exe", "firefox.exe", "brave.exe", "opera.exe", "vlc.exe",
    "mpc-hc64.exe", "wmplayer.exe", "applicationframehost.exe", "powerpnt.exe", "murmur-rs.exe",
    "lockapp.exe", "searchhost.exe",
];

/// The game that's running, if any: one Windows or Steam knows, even in a window or minimised, or else whatever
/// fills the screen in front.
pub fn running_game() -> Option<String> {
    let running = processes();
    let steam = || running.iter().any(|p| p.2.eq_ignore_ascii_case("steam.exe")).then(|| steam_game(w!(r"Software\Valve\Steam\Apps")))?;
    known_game_among(&running, &known_games(), exe_path).or_else(steam).or_else(full_screen_game)
}

/// Every program Windows has noticed is a game, as full paths. It adds a game the first time you play it.
fn known_games() -> Vec<String> {
    let mut out = vec![];
    each_subkey(w!(r"System\GameConfigStore\Children"), |list, name| out.extend(reg_text(list, name, w!("MatchedExeFullPath"))));
    out
}

/// Wallpaper Engine is on Steam and runs all day.
const NOT_STEAM_GAMES: [&str; 1] = ["431960"];

/// What Steam says is running. Windows' list misses games whose anti-cheat hides them, such as EA SPORTS FC.
/// Only true while Steam is open: a crash can leave its notes behind.
fn steam_game(apps: PCWSTR) -> Option<String> {
    let mut found = None;
    each_subkey(apps, |list, app| {
        let id = unsafe { app.to_string() }.unwrap_or_default();
        let (mut on, mut size) = (0u32, 4u32);
        let to = Some(&mut on as *mut u32 as *mut c_void);
        let read = unsafe { RegGetValueW(list, app, w!("Running"), RRF_RT_REG_DWORD, None, to, Some(&mut size)) };
        if read.is_ok() && on != 0 && !NOT_STEAM_GAMES.contains(&id.as_str()) {
            found = Some(reg_text(list, app, w!("Name")).map_or("A Steam game".into(), |n| n.replace(['™', '®'], "")));
        }
    });
    found
}

fn each_subkey(path: PCWSTR, mut f: impl FnMut(HKEY, PCWSTR)) {
    unsafe {
        let mut list = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_READ, &mut list).is_err() {
            return;
        }
        let mut name = [0u16; 256];
        for i in 0.. {
            let mut len = name.len() as u32;
            if RegEnumKeyExW(list, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            f(list, PCWSTR(name.as_ptr()));
        }
        let _ = RegCloseKey(list);
    }
}

fn reg_text(key: HKEY, subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut size = std::mem::size_of_val(&text) as u32;
    let to = Some(text.as_mut_ptr() as *mut c_void);
    unsafe { RegGetValueW(key, subkey, value, RRF_RT_REG_SZ, None, to, Some(&mut size)) }.is_ok()
        .then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

/// Compares names first, so only a likely game is opened to see its path: Minecraft is `javaw.exe`, and so is much
/// else. A game whose anti-cheat hides its path goes by its name.
fn known_game_among(running: &[(u32, u32, String)], games: &[String], path_of: impl Fn(u32) -> Option<String>) -> Option<String> {
    running.iter().find_map(|(pid, _, exe)| {
        let mut same_name = games.iter().filter(|g| g.rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(exe))).peekable();
        same_name.peek()?;
        if NOT_GAMES.contains(&exe.to_lowercase().as_str()) {
            return None;
        }
        let path = path_of(*pid);
        let it_is = path.is_none_or(|p| same_name.any(|g| g.to_lowercase() == p.to_lowercase()));
        it_is.then(|| exe.trim_end_matches(".exe").trim_end_matches("-Win64-Shipping").to_string())
    })
}

/// Exclusive full screen, or a borderless window covering its monitor.
fn full_screen_game() -> Option<String> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd == unsafe { GetShellWindow() } || is_desktop(hwnd) {
        return None;
    }
    let app = app_for(hwnd).filter(|a| !NOT_GAMES.contains(&a.id.as_str()))?;
    let exclusive = unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN);
    (exclusive || covers_monitor(hwnd)).then_some(app.name)
}

fn is_desktop(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    matches!(String::from_utf16_lossy(&buf[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd")
}

fn covers_monitor(hwnd: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        // A maximised window stops at the taskbar; only a full-screen window covers the whole monitor.
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

// MARK: keyboard output

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let extended = matches!(vk, VK_RCONTROL | VK_RMENU);
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) } | if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: INJECTED_TAG,
            },
        },
    }
}

/// Marks Murmur's own key presses so the push-to-talk hook ignores them.
const INJECTED_TAG: usize = 0x4D55524D; // "MURM"

/// Releases modifiers still held down (push-to-talk's Right Ctrl, the shortcut's Shift) so they don't
/// combine with the keys Murmur sends, then sends `combo` with Ctrl.
fn send_ctrl(letter: VIRTUAL_KEY) {
    let mut seq = vec![];
    for m in [VK_RCONTROL, VK_LCONTROL, VK_RSHIFT, VK_LSHIFT, VK_RMENU, VK_LMENU, VK_LWIN, VK_RWIN] {
        if unsafe { GetAsyncKeyState(m.0 as i32) } < 0 {
            seq.push(key(m, true));
        }
    }
    seq.extend([key(VK_LCONTROL, false), key(letter, false), key(letter, true), key(VK_LCONTROL, true)]);
    unsafe { SendInput(&seq, std::mem::size_of::<INPUT>() as i32) };
}

pub fn send_paste() {
    send_ctrl(VK_V);
}

pub fn send_copy() {
    send_ctrl(VK_C);
}

// MARK: clipboard

/// Everything on the clipboard that can be copied as bytes, by format.
pub struct Clipboard(Vec<(u32, Vec<u8>)>);

/// Opens the clipboard, waiting briefly while another app has it, and closes it afterwards.
fn with_clipboard<T>(f: impl FnOnce() -> T) -> Option<T> {
    for _ in 0..20 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            let r = f();
            let _ = unsafe { CloseClipboard() };
            return Some(r);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    log::warn!("another app is holding the clipboard");
    None
}

fn read_format(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = HGLOBAL(GetClipboardData(format).ok()?.0);
        let p = GlobalLock(h);
        if p.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(p as *const u8, GlobalSize(h)).to_vec();
        let _ = GlobalUnlock(h);
        Some(bytes)
    }
}

fn write_format(format: u32, bytes: &[u8]) -> bool {
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else { return false };
        let p = GlobalLock(h);
        if p.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
        let _ = GlobalUnlock(h);
        SetClipboardData(format, Some(HANDLE(h.0))).is_ok() // the clipboard owns the memory from here
    }
}

const UNICODE_TEXT: u32 = 13;

pub fn clipboard_text() -> String {
    let bytes = with_clipboard(|| read_format(UNICODE_TEXT)).flatten().unwrap_or_default();
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units).replace("\r\n", "\n")
}

pub fn clipboard_set(text: &str) -> bool {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    with_clipboard(|| unsafe { EmptyClipboard() }.is_ok() && write_format(UNICODE_TEXT, &bytes)).unwrap_or(false)
}

pub fn clipboard_save() -> Clipboard {
    // Bitmaps, palettes and metafiles are handles, not memory. Windows makes them again from the other formats.
    const HANDLES: [u32; 8] = [2, 3, 9, 14, 0x80, 0x82, 0x83, 0x8E];
    let read = || {
        let (mut all, mut format) = (vec![], unsafe { EnumClipboardFormats(0) });
        while format != 0 {
            if !HANDLES.contains(&format) {
                all.extend(read_format(format).map(|b| (format, b)));
            }
            format = unsafe { EnumClipboardFormats(format) };
        }
        all
    };
    Clipboard(with_clipboard(read).unwrap_or_default())
}

pub fn clipboard_restore(saved: Clipboard) {
    with_clipboard(|| {
        let _ = unsafe { EmptyClipboard() };
        for (format, bytes) in &saved.0 {
            write_format(*format, bytes);
        }
    });
}

/// Changes whenever anything is copied (Windows' clipboard sequence number).
pub fn clipboard_seq() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Waits up to `ms` for the user to let go of Ctrl/Alt/Shift/Win (held from a shortcut) before Murmur types.
pub fn wait_modifiers_released(ms: u64) {
    let t = std::time::Instant::now();
    let held = || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
    while held() && t.elapsed().as_millis() < ms as u128 {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

static TYPED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Starts counting keys you type (after a paste), for "undo last dictation".
pub fn mark_typing() {
    TYPED.store(0, Ordering::Relaxed);
}

pub fn send_enter() {
    unsafe { SendInput(&[key(VK_RETURN, false), key(VK_RETURN, true)], std::mem::size_of::<INPUT>() as i32) };
}

pub fn shift_down() -> bool {
    unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 }
}

// MARK: output volume (sound while recording)

/// Turns the speakers down to `level` (0…1) of where they are, or back up with None.
pub fn set_output_volume(level: Option<f32>) {
    static SAVED: std::sync::Mutex<Option<f32>> = std::sync::Mutex::new(None);
    let mut saved = SAVED.lock().unwrap();
    if level.is_none() && saved.is_none() {
        return;
    }
    let volume = || -> windows::core::Result<IAudioEndpointVolume> { unsafe { devices()?.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None) } };
    let change = |volume: IAudioEndpointVolume, saved: &mut Option<f32>| -> windows::core::Result<()> {
        unsafe {
            match level {
                Some(l) => {
                    let now = volume.GetMasterVolumeLevelScalar()?;
                    volume.SetMasterVolumeLevelScalar(l * *saved.get_or_insert(now), std::ptr::null())
                }
                None => volume.SetMasterVolumeLevelScalar(saved.take().unwrap_or(1.0), std::ptr::null()),
            }
        }
    };
    if let Err(e) = volume().and_then(|v| change(v, &mut saved)) {
        log::warn!("volume: {e}");
    }
}

fn devices() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
}

// MARK: keyboard hook

fn key_name(vk: u32) -> &'static str {
    const LETTERS: [&str; 26] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z"];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const F: [&str; 19] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19"];
    match vk {
        0x41..=0x5A => LETTERS[vk as usize - 0x41],
        0x30..=0x39 => DIGITS[vk as usize - 0x30],
        0x70..=0x82 => F[vk as usize - 0x70],
        0xA0 => "LeftShift", 0xA1 => "RightShift", 0xA2 => "LeftCtrl", 0xA3 => "RightCtrl", 0xA4 => "LeftAlt", 0xA5 => "RightAlt",
        0x5B => "LeftWin", 0x5C => "RightWin", 0x20 => "Space", 0x1B => "Escape", 0x0D => "Return", 0x09 => "Tab", 0x08 => "Delete",
        0x25 => "Left", 0x26 => "Up", 0x27 => "Right", 0x28 => "Down", 0xBD => "-", 0xBB => "=", 0xDB => "[", 0xDD => "]",
        0xBA => ";", 0xDE => "'", 0xBC => ",", 0xBE => ".", 0xBF => "/",
        _ => "Other",
    }
}

fn mods() -> u8 {
    use crate::hotkeys::{ALT, CMD, CTRL, SHIFT};
    let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
    let mut m = 0;
    for (on, bit) in [(down(VK_LWIN) || down(VK_RWIN), CMD), (down(VK_MENU), ALT), (down(VK_CONTROL), CTRL), (down(VK_SHIFT), SHIFT)] {
        if on {
            m |= bit;
        }
    }
    m
}

static WATCH_MOUSE: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);

/// A mouse hook runs for every movement, up to 8,000 times a second, so it's only there while a shortcut needs it.
pub fn watch_mouse(on: bool) {
    WATCH_MOUSE.store(on, Ordering::SeqCst);
    let thread = HOOK_THREAD.load(Ordering::SeqCst);
    if thread != 0 {
        let _ = unsafe { PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0)) };
    }
}

/// Listens for shortcuts on its own thread, which needs a message loop for the hooks to be called.
pub fn install_key_hook() {
    std::thread::Builder::new()
        .name("keyboard".into())
        .spawn(|| unsafe {
            let hook = |kind, f| SetWindowsHookExW(kind, Some(f), None, 0).inspect_err(|e| log::error!("shortcuts: {e}")).ok();
            hook(WH_KEYBOARD_LL, keyboard);
            let (mut msg, mut on_mouse) = (MSG::default(), None);
            // Asking for a message gives the thread its queue; before that, nothing can be posted to it.
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            HOOK_THREAD.store(windows::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
            loop {
                match (WATCH_MOUSE.load(Ordering::SeqCst), on_mouse) {
                    (true, None) => on_mouse = hook(WH_MOUSE_LL, mouse),
                    (false, Some(h)) => {
                        let _ = UnhookWindowsHookEx(h);
                        on_mouse = None;
                    }
                    _ => {}
                }
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
            }
        })
        .expect("keyboard thread");
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if k.dwExtraInfo != INJECTED_TAG {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let name = key_name(k.vkCode);
            let modifier = matches!(k.vkCode, 0xA0..=0xA5 | 0x5B | 0x5C);
            if down && !modifier {
                TYPED.fetch_add(1, Ordering::Relaxed);
            }
            if crate::hotkeys::on_key(name, down, mods()) && !modifier {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let extra = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).mouseData } >> 16;
        let button = match (wparam.0 as u32, extra) {
            (WM_MBUTTONDOWN, _) => Some(("Mouse3", true)),
            (WM_MBUTTONUP, _) => Some(("Mouse3", false)),
            (WM_XBUTTONDOWN, 1) => Some(("Mouse4", true)),
            (WM_XBUTTONUP, 1) => Some(("Mouse4", false)),
            (WM_XBUTTONDOWN, 2) => Some(("Mouse5", true)),
            (WM_XBUTTONUP, 2) => Some(("Mouse5", false)),
            _ => None,
        };
        if button.is_some_and(|(name, down)| crate::hotkeys::on_key(name, down, mods())) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

// MARK: windows

/// Makes a borderless window float on top on acrylic, without taking the keyboard. Windows rounds the corners.
pub fn float_window(hwnd: *mut c_void) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let hwnd = HWND(hwnd);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const c_void, std::mem::size_of_val(&round) as u32);
        acrylic(hwnd);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// The official backdrop turns solid in a window that's never in front, like these, so this asks for acrylic the
/// way the taskbar does. Where it's missing, the window just isn't blurred.
unsafe fn acrylic(hwnd: HWND) {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    #[repr(C)]
    struct Accent {
        state: u32,
        flags: u32,
        colour: u32,
        animation: u32,
    }
    #[repr(C)]
    struct Data {
        what: u32,
        value: *mut Accent,
        size: usize,
    }
    unsafe {
        let Ok(user32) = GetModuleHandleW(windows::core::w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(user32, windows::core::s!("SetWindowCompositionAttribute")) else { return };
        let set: extern "system" fn(HWND, *mut Data) -> i32 = std::mem::transmute(f);
        let mut accent = Accent { state: 4, flags: 0, colour: 0x01_00_00_00, animation: 0 };
        set(hwnd, &mut Data { what: 19, value: &mut accent, size: std::mem::size_of::<Accent>() });
    }
}

/// Windows rounds these itself. They slide without fading: acrylic and a see-through window don't mix.
pub fn shape_window(_: *mut c_void, _radius: f64, _alpha: f64) {}

/// The main window's acrylic covers its whole inside, not just the title bar.
pub fn glass_window(hwnd: *mut c_void) {
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::UI::Controls::MARGINS;
    let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    let _ = unsafe { DwmExtendFrameIntoClientArea(HWND(hwnd), &all) };
}

/// Windows has no glass for part of a window; the window paints its own panes on the acrylic.
pub fn has_glass() -> bool {
    false
}

pub fn glass_pane(_: *mut c_void, _name: &str, _place: [f64; 4], _radius: f64) {}

/// The system's "Animation effects" setting, turned off.
pub fn reduce_motion() -> bool {
    let mut on = windows::core::BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut c_void), Default::default()) };
    !on.as_bool()
}

/// The taskbar shows Murmur's window by itself.
pub fn set_in_dock(_: bool) {}

/// Your settings in the original Murmur, under the names used here.
pub fn original_settings() -> serde_json::Value {
    let file = std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("Murmur").join("prefs.json"));
    let mut all: serde_json::Value = file.and_then(|f| std::fs::read(f).ok()).and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_else(|| serde_json::json!({}));
    if let Some(all) = all.as_object_mut() {
        all.extend(all.get("appTheme").cloned().map(|v| ("theme".into(), v)));
        all.extend(all.get("soundTheme").map(|v| ("sounds".into(), (v != "off").into())));
        // Two apps starting with Windows would both answer to the same keys.
        all.remove("launchAtLogin");
    }
    all
}

/// Only macOS holds an app responsible for the programs it starts.
pub fn separate(program: &std::path::Path) -> std::process::Command {
    std::process::Command::new(program)
}

// MARK: one copy at a time

static OPEN: OnceLock<usize> = OnceLock::new();

/// False when Murmur is already running; that copy is asked to show its window.
pub fn is_first_copy() -> bool {
    unsafe {
        let Ok(event) = CreateEventW(None, false, false, w!("Local\\MurmurRSOpen")) else { return true };
        let first = GetLastError() != ERROR_ALREADY_EXISTS;
        if first {
            let _ = OPEN.set(event.0 as usize);
        } else {
            let _ = SetEvent(event);
        }
        first
    }
}

/// Calls `f` when you start Murmur again while it's running.
pub fn on_reopen(f: fn()) {
    if let Some(event) = OPEN.get().copied() {
        std::thread::spawn(move || {
            while unsafe { WaitForSingleObject(HANDLE(event as _), INFINITE) }.0 == 0 {
                f();
            }
        });
    }
}

// MARK: files, links and starting with Windows

pub fn open(target: &str) {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL) };
}

// MARK: updates

pub fn can_update() -> Result<(), String> {
    let installed = std::env::current_exe().is_ok_and(|e| e.with_file_name("uninstall.exe").exists());
    if installed { Ok(()) } else { Err("This copy wasn't installed with the installer, so it doesn't update itself.".into()) }
}

/// The download is the installer itself.
pub fn unpack_update(_dir: &std::path::Path) -> Result<(), String> {
    Ok(())
}

/// Runs the installer without its window. It closes Murmur, replaces it and opens it again.
pub fn install_update(dir: &std::path::Path) -> Result<(), String> {
    let installer = std::process::Command::new(dir.join(crate::updates::FILE)).arg("/S").spawn();
    installer.map(drop).map_err(|e| format!("Couldn't start the installer: {e}"))
}

/// The installer is still finishing when the new version starts; what's left then goes next time.
pub fn clear_update(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir);
}

pub fn reveal(path: &std::path::Path) {
    let _ = std::process::Command::new("explorer.exe").arg("/select,").arg(path).spawn();
}

/// The system's file chooser. Waits for an answer, so never call it on the main thread.
pub fn pick_file(extensions: &[&str]) -> Option<std::path::PathBuf> {
    let kinds = extensions.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";");
    let filter: Vec<u16> = format!("Audio and video\0{kinds}\0\0").encode_utf16().collect();
    let mut name = [0u16; 2048];
    let mut ask = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(name.as_mut_ptr()),
        nMaxFile: name.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let chosen = unsafe { GetOpenFileNameW(&mut ask) }.as_bool();
    let len = name.iter().position(|c| *c == 0).unwrap_or(0);
    chosen.then(|| String::from_utf16_lossy(&name[..len]).into())
}

pub fn set_launch_at_login(on: bool) {
    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    unsafe {
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Murmur RS"));
        } else if let Ok(exe) = std::env::current_exe() {
            let line: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            let rc = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Murmur RS"), REG_SZ.0, Some(line.as_ptr() as *const c_void), line.len() as u32 * 2);
            if rc.is_err() {
                log::error!("couldn't set Murmur to open at login: {rc:?}");
            }
        }
    }
}

// MARK: saved keys

fn target(name: &str) -> HSTRING {
    HSTRING::from(format!("Murmur RS/{name} API key"))
}

/// A key from Windows Credential Manager.
pub fn secret(name: &str) -> Option<String> {
    unsafe {
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(&target(name), CRED_TYPE_GENERIC, None, &mut found).ok()?;
        let c = &*found;
        let raw = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec();
        CredFree(found as *const c_void);
        String::from_utf8(raw).ok().filter(|s| !s.is_empty())
    }
}

/// Saves a key, or removes it when `value` is empty.
pub fn set_secret(name: &str, value: &str) -> Result<(), String> {
    let (target, value) = (target(name), value.trim());
    unsafe {
        if value.is_empty() {
            let _ = CredDeleteW(&target, CRED_TYPE_GENERIC, None);
            return Ok(());
        }
        let mut bytes = value.as_bytes().to_vec();
        let c = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_ptr() as *mut u16),
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        CredWriteW(&c, 0).map_err(|e| format!("Couldn't save the key: {e}"))
    }
}

// MARK: permissions

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Permission {
    Microphone,
    Accessibility,
    SystemAudio,
}

/// Windows only asks about the microphone.
pub fn permitted(p: Permission) -> bool {
    p != Permission::Microphone || microphone_allowed()
}

pub fn request(p: Permission) {
    if p == Permission::Microphone {
        open("ms-settings:privacy-microphone");
    }
}

// MARK: the text field you're in

/// Works in any app: a paste is only key presses.
pub fn can_paste() -> bool {
    true
}

/// The text field that has the cursor, through UI Automation.
pub struct Field(IUIAutomationElement);
// UI Automation objects may be used from any thread that has joined the multithreaded apartment.
unsafe impl Send for Field {}

impl Field {
    fn text_pattern(&self) -> Option<IUIAutomationTextPattern> {
        unsafe { self.0.GetCurrentPatternAs(UIA_TextPatternId).ok() }
    }

    fn selection(&self) -> Option<IUIAutomationTextRange> {
        unsafe { self.text_pattern()?.GetSelection().ok()?.GetElement(0).ok() }
    }

    pub fn text(&self) -> Option<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Some(t) = self.text_pattern() {
                return Some(t.DocumentRange().ok()?.GetText(100_000).ok()?.to_string());
            }
            let v: IUIAutomationValuePattern = self.0.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            Some(v.CurrentValue().ok()?.to_string())
        }
    }
}

pub fn focused_field() -> Option<Field> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let a: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
        a.GetFocusedElement().ok().map(Field)
    }
}

pub fn focused_selection() -> Option<String> {
    unsafe { Some(focused_field()?.selection()?.GetText(-1).ok()?.to_string()) }
}

/// The text left of the cursor in the focused field, when the app shares it.
pub fn text_before_cursor() -> Option<String> {
    before_cursor(200)
}

fn before_cursor(characters: i32) -> Option<String> {
    unsafe {
        let selection = focused_field()?.selection()?;
        let before = selection.Clone().ok()?;
        before.MoveEndpointByRange(TextPatternRangeEndpoint_End, &selection, TextPatternRangeEndpoint_Start).ok()?;
        before.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -characters).ok()?;
        Some(before.GetText(-1).ok()?.to_string())
    }
}

/// Takes back text Murmur just pasted: the app's own undo, if you haven't typed since and the app doesn't say
/// that something else is before the cursor.
pub fn remove_just_pasted(text: &str) -> bool {
    let plain = |s: &str| s.replace(['\r', '\n'], "");
    let text = plain(text);
    let moved = before_cursor(text.chars().count() as i32 + 50).is_some_and(|b| !plain(&b).ends_with(&text));
    if moved || TYPED.load(Ordering::Relaxed) > 0 {
        return false;
    }
    send_ctrl(VK_Z);
    true
}

// MARK: calls

/// Programs using a microphone right now: (program name, pid).
pub fn call_signals() -> Vec<(String, u32)> {
    let find = || -> windows::core::Result<Vec<u32>> {
        let mut pids = vec![];
        unsafe {
            let all = devices()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            for i in 0..all.GetCount()? {
                let sessions = all.Item(i)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
                for j in 0..sessions.GetCount()? {
                    let s = sessions.GetSession(j)?;
                    if s.GetState()? == AudioSessionStateActive {
                        pids.push(s.cast::<IAudioSessionControl2>()?.GetProcessId()?);
                    }
                }
            }
        }
        Ok(pids)
    };
    let pids = find().unwrap_or_default();
    if pids.is_empty() {
        return vec![];
    }
    let parents = processes();
    pids.into_iter().filter_map(|mut pid| {
        // New Teams and WhatsApp run inside Edge WebView; the app is the process that started it.
        let mut name = exe_name(pid)?;
        for _ in 0..4 {
            if name != "msedgewebview2.exe" {
                break;
            }
            pid = parents.iter().find(|p| p.0 == pid)?.1;
            name = exe_name(pid)?;
        }
        Some((name, pid))
    }).collect()
}

/// (process, the one that started it, its program's name) for everything running.
fn processes() -> Vec<(u32, u32, String)> {
    let mut out = vec![];
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
            more = Process32NextW(all, &mut e).is_ok();
        }
        let _ = CloseHandle(all);
    }
    out
}

/// Titles of a program's windows, front to back. Its helpers' windows count too.
pub fn window_titles(pid: u32) -> Vec<String> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let (exe, out) = unsafe { &mut *(lparam.0 as *mut (String, Vec<String>)) };
        if unsafe { IsWindowVisible(hwnd) }.as_bool() && exe_name(window_pid(hwnd)).is_some_and(|n| n == *exe) {
            let mut buf = [0u16; 512];
            let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
            if n > 0 {
                out.push(String::from_utf16_lossy(&buf[..n]));
            }
        }
        true.into()
    }
    let Some(exe) = exe_name(pid) else { return vec![] };
    let mut found: (String, Vec<String>) = (exe, vec![]);
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found.1
}

/// Apps with a visible, titled top-level window (for "Activate for apps" and the game lists).
pub fn visible_apps() -> Vec<App> {
    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<App>) };
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let titled = unsafe { GetWindowTextLengthW(hwnd) } > 0;
        let owned = unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|o| !o.is_invalid());
        if visible && titled && !owned {
            if let Some(a) = app_for(hwnd) {
                if !out.iter().any(|x| x.id == a.id) && a.id != "murmur-rs.exe" && a.id != "explorer.exe" {
                    out.push(a);
                }
            }
        }
        true.into()
    }
    let mut out: Vec<App> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Windows' "Let desktop apps access your microphone" (and the overall microphone switch).
fn microphone_allowed() -> bool {
    let denied = |key: PCWSTR| {
        let mut buf = [0u16; 16];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("Value"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut len)) };
        rc.is_ok() && String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]) == "Deny"
    };
    !denied(w!(r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone"))
        && !denied(w!(r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_is_known_by_its_whole_path() {
        let running = |exe: &str| vec![(1, 0, "System".to_string()), (7, 1, exe.to_string())];
        let games = [r"C:\Games\RL\RocketLeague.exe", r"C:\MC\bin\javaw.exe", r"C:\Web\chrome.exe", r"C:\F\Fort-Win64-Shipping.exe"].map(String::from);
        let at = |path: &'static str| move |pid| (pid == 7).then(|| path.to_string());
        let found = |exe, path| known_game_among(&running(exe), &games, at(path));
        assert_eq!(found("RocketLeague.exe", r"c:\games\rl\rocketleague.exe").as_deref(), Some("RocketLeague"));
        assert_eq!(found("Fort-Win64-Shipping.exe", r"C:\F\Fort-Win64-Shipping.exe").as_deref(), Some("Fort"));
        // Another Java program, a browser that once ran a game, and something that isn't a game at all.
        assert_eq!(found("javaw.exe", r"C:\Work\javaw.exe"), None);
        assert_eq!(found("chrome.exe", r"C:\Web\chrome.exe"), None);
        assert_eq!(found("notepad.exe", r"C:\Windows\notepad.exe"), None);
        // Anti-cheat can hide where a game is.
        assert_eq!(known_game_among(&running("RocketLeague.exe"), &games, |_| None).as_deref(), Some("RocketLeague"));
    }

    #[test]
    fn a_steam_game_goes_by_its_running_flag() {
        let key = format!(r"Software\Murmur RS test {}", std::process::id());
        let reg = |args: &[&str]| assert!(std::process::Command::new("reg").args(args).output().unwrap().status.success());
        let set = |app: &str, value, kind, data| reg(&["add", &format!(r"HKCU\{key}\{app}"), "/v", value, "/t", kind, "/d", data, "/f"]);
        let look = || steam_game(PCWSTR(HSTRING::from(&key).as_ptr()));
        set("10", "Name", "REG_SZ", "Football 27");
        set("10", "Running", "REG_DWORD", "0");
        set("431960", "Running", "REG_DWORD", "1");
        let before = look();
        set("10", "Running", "REG_DWORD", "1");
        let during = look();
        reg(&["delete", &format!(r"HKCU\{key}"), "/f"]);
        assert_eq!((before, during.as_deref(), look()), (None, Some("Football 27"), None));
    }

    /// A real program, started and stopped, in a window that isn't full screen.
    #[test]
    fn notices_a_game_start_and_stop() {
        let exe = std::env::temp_dir().join(format!("murmur-game-{}.exe", std::process::id()));
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        let games = [exe.to_string_lossy().to_string()];
        let look = || known_game_among(&processes(), &games, exe_path);
        assert_eq!(look(), None);
        let mut game = std::process::Command::new(&exe).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let started = look();
        game.kill().unwrap();
        game.wait().unwrap();
        assert!(started.is_some_and(|n| n.starts_with("murmur-game-")));
        assert_eq!(look(), None);
        let _ = std::fs::remove_file(exe);
        let t = std::time::Instant::now();
        println!("{} games known to Windows; running now: {:?}; a look takes {:?}", known_games().len(), running_game(), t.elapsed());
    }
}
