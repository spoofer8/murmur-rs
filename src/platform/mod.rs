//! Everything that talks to the operating system. `mac.rs` and `windows.rs` offer the same functions.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

/// The app in front when a dictation starts or stops.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// "com.tinyspeck.slackmacgap" on a Mac, "slack.exe" on Windows.
    pub id: String,
    pub name: String,
    pub pid: u32,
}
