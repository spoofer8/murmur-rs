//! Notices calls. An app that's known for calls and is using the microphone is in one; on a Mac, the "don't
//! sleep, there's a call" requests that Teams, Zoom, Webex and browsers make count as well.

use crate::{platform, prefs};
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub app: &'static str,
    /// Browsers and remote desktops use the microphone for other things too, so these are never recorded
    /// without asking.
    pub ask: bool,
    pub pid: u32,
}

/// (name, always ask, the ids it goes by: Mac bundle IDs and process names, Windows programs), in lowercase.
const KNOWN: &[(&str, bool, &[&str])] = &[
    ("Microsoft Teams", false, &["com.microsoft.teams2", "com.microsoft.teams", "msteams", "microsoft teams", "microsoft teams webview", "microsoft teams (work or school)", "ms-teams.exe", "msteams.exe", "teams.exe"]),
    ("Zoom", false, &["us.zoom.xos", "us.zoom.caphost", "zoom.us", "zoom.exe"]),
    ("Webex", false, &["cisco-systems.spark", "com.webex.meetingmanager", "com.cisco.webexmeetingsapp", "webex", "cisco webex meetings", "webex.exe", "ciscocollabhost.exe", "atmgr.exe", "webexmta.exe"]),
    ("Slack", false, &["com.tinyspeck.slackmacgap", "slack.exe"]),
    ("FaceTime", false, &["com.apple.facetime", "com.apple.avconferenced"]),
    ("WhatsApp", false, &["net.whatsapp.whatsapp", "whatsapp.exe", "whatsapp.root.exe"]),
    ("WeChat", false, &["com.tencent.xinwechat", "wechat.exe", "weixin.exe"]),
    ("Tencent Meeting", false, &["com.tencent.meeting", "com.tencent.tencentmeeting", "wemeetapp.exe", "voovmeetingapp.exe"]),
    ("Citrix", true, &["com.citrix.receiver", "com.citrix.hdxrtcengine", "com.microsoft.vdi2.teams.citrix", "wfica32.exe", "hdxrtcengine.exe", "msteamsvdi.exe"]),
    ("Chrome", true, &["com.google.chrome", "google chrome", "chrome.exe"]),
    ("Edge", true, &["com.microsoft.edgemac", "microsoft edge", "msedge.exe"]),
    ("Safari", true, &["com.apple.safari", "com.apple.webkit.gpu"]),
    ("Firefox", true, &["org.mozilla.firefox", "firefox", "firefox.exe"]),
    ("Brave", true, &["com.brave.browser", "brave browser", "brave.exe"]),
    ("Arc", true, &["company.thebrowser.browser", "arc", "arc.exe"]),
    ("Opera", true, &["com.operasoftware.opera", "opera", "opera.exe"]),
    ("Vivaldi", true, &["com.vivaldi.vivaldi", "vivaldi", "vivaldi.exe"]),
    ("Zen", true, &["app.zen-browser.zen", "zen", "zen.exe"]),
];

/// Which call app an id belongs to. Helpers count as their app ("com.google.chrome.helper"), except WeChat's,
/// whose helpers record sound for mini programs.
fn known(id: &str) -> Option<(&'static str, bool)> {
    let id = id.to_lowercase();
    KNOWN.iter().find(|(name, _, ids)| {
        ids.iter().any(|k| id == *k || (*name != "WeChat" && !k.ends_with(".exe") && k.contains('.') && id.strip_prefix(k).is_some_and(|r| r.starts_with('.'))))
    }).map(|k| (k.0, k.1))
}

fn calls() -> Vec<Call> {
    let mut out: Vec<Call> = vec![];
    for (id, pid) in platform::call_signals() {
        if let Some((app, ask)) = known(&id).filter(|k| !out.iter().any(|c| c.app == k.0)) {
            out.push(Call { app, ask, pid });
        }
    }
    out
}

const EVERY: Duration = Duration::from_secs(3);
/// A call has to be seen twice in a row, and gone for 15 s before it counts as over (people switch rooms).
const SEEN: u32 = 2;
const GONE: u32 = 5;

#[derive(Debug, PartialEq)]
enum Event {
    Started(Call),
    Ended(&'static str),
}

/// Turns "who is using the microphone" polls into calls that start and end.
#[derive(Default)]
struct Watch {
    seen: HashMap<&'static str, (u32, u32)>, // app → polls seen in a row, polls missing in a row
}

impl Watch {
    fn poll(&mut self, now: &[Call]) -> Vec<Event> {
        let mut events = vec![];
        for c in now {
            let s = self.seen.entry(c.app).or_default();
            *s = (s.0 + 1, 0);
            if s.0 == SEEN {
                events.push(Event::Started(c.clone()));
            }
        }
        self.seen.retain(|app, s| {
            if now.iter().any(|c| c.app == *app) {
                return true;
            }
            s.1 += 1;
            if s.0 < SEEN {
                return false;
            }
            if s.1 >= GONE {
                events.push(Event::Ended(app));
            }
            s.1 < GONE
        });
        events
    }
}

/// The call's name from its window title: "Weekly sync | Microsoft Teams" → "Weekly sync".
pub fn title(call: &Call) -> String {
    let all = platform::window_titles(call.pid);
    all.iter().find_map(|t| clean(t)).unwrap_or_else(|| format!("{} call", call.app))
}

fn clean(title: &str) -> Option<String> {
    let mut t = title.trim();
    // "(3) Weekly sync" is an unread count.
    if let Some((n, rest)) = t.strip_prefix('(').and_then(|r| r.split_once(") ")) {
        if n.chars().all(|c| c.is_ascii_digit()) {
            t = rest;
        }
    }
    const TAILS: [&str; 14] = [" | Microsoft Teams", " - Zoom", " - Webex", " - Google Chrome", " - Brave", " - Microsoft Edge", " — Mozilla Firefox", " - Mozilla Firefox", " - Opera", " - Vivaldi", " - Slack", " - Audio playing", " - Microphone recording", " - Camera recording"];
    while let Some(rest) = TAILS.iter().find_map(|x| t.strip_suffix(x)) {
        t = rest.trim();
    }
    const DULL: [&str; 17] = ["", "Microsoft Teams", "Microsoft Teams (work or school)", "Zoom", "Zoom Workplace", "Zoom Meeting", "Zoom Webinar", "zoom.us", "Home", "Webex", "Cisco Webex Meetings", "Slack", "FaceTime", "WhatsApp", "WeChat", "New Tab", "Google Chrome"];
    const PAGES: [&str; 8] = ["Chat |", "Activity |", "Calendar |", "Teams |", "Files |", "Settings |", "Calls |", "People |"];
    (!DULL.contains(&t) && !PAGES.iter().any(|p| t.starts_with(p))).then(|| t.chars().take(120).collect())
}

/// Watches for calls until Murmur quits.
pub fn watch() {
    std::thread::spawn(|| {
        let mut watch = Watch::default();
        loop {
            std::thread::sleep(EVERY);
            let p = prefs::get().meetings;
            if p.detect == "off" {
                watch = Watch::default();
                continue;
            }
            for e in watch.poll(&calls()) {
                match e {
                    Event::Started(c) if p.never.iter().any(|n| n == c.app) || super::recording().is_some() => {}
                    Event::Started(c) => {
                        log::info!("{} is in a call", c.app);
                        if p.detect == "record" && !c.ask {
                            super::start(c.app, &title(&c), true);
                        } else {
                            offer(c);
                        }
                    }
                    Event::Ended(app) => super::call_ended(app),
                }
            }
        }
    });
}

fn offer(c: Call) {
    let asked = Instant::now();
    crate::ui::toast_action(&format!("You're on a {} call", c.app), "Record it and get notes afterwards?", "Record", move || {
        // An answer to a question that has been on screen since the last call ended means nothing.
        if asked.elapsed() < Duration::from_secs(60) {
            super::start(c.app, &title(&c), true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_call_apps_and_their_helpers() {
        assert_eq!(known("com.microsoft.teams2.helper"), Some(("Microsoft Teams", false)));
        assert_eq!(known("MSTeams"), Some(("Microsoft Teams", false)));
        assert_eq!(known("com.google.Chrome.helper"), Some(("Chrome", true)));
        assert_eq!(known("ms-teams.exe"), Some(("Microsoft Teams", false)));
        assert_eq!(known("com.tencent.xinWeChat"), Some(("WeChat", false)));
        assert_eq!(known("com.tencent.xinWeChat.MiniProgram"), None);
        assert_eq!(known("dev.umair.murmur-rs"), None);
        assert_eq!(known("obs64.exe"), None);
    }

    #[test]
    fn calls_start_and_end_once() {
        let zoom = Call { app: "Zoom", ask: false, pid: 1 };
        let mut w = Watch::default();
        assert!(w.poll(&[zoom.clone()]).is_empty(), "a voice message isn't a call");
        assert!(w.poll(&[]).is_empty());
        assert!(w.poll(&[zoom.clone()]).is_empty());
        assert_eq!(w.poll(&[zoom.clone()]), [Event::Started(zoom.clone())]);
        for _ in 0..10 {
            assert!(w.poll(&[zoom.clone()]).is_empty());
        }
        for _ in 0..4 {
            assert!(w.poll(&[]).is_empty(), "a short gap doesn't end it");
        }
        assert!(w.poll(&[zoom.clone()]).is_empty(), "nor start it again");
        let ended: Vec<_> = (0..6).flat_map(|_| w.poll(&[])).collect();
        assert_eq!(ended, [Event::Ended("Zoom")]);
    }

    #[test]
    fn titles() {
        assert_eq!(clean("Weekly sync | Microsoft Teams").as_deref(), Some("Weekly sync"));
        assert_eq!(clean("(3) Budget - Zoom").as_deref(), Some("Budget"));
        assert_eq!(clean("Meet - abc-defg-hij - Microphone recording - Google Chrome").as_deref(), Some("Meet - abc-defg-hij"));
        assert_eq!(clean("Chat | Sarah | Microsoft Teams"), None);
        assert_eq!(clean("Zoom Meeting"), None);
    }
}
