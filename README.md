<div align="center">

<img src="docs/murmur-mark.png" alt="" width="80" height="80">

# Murmur RS

**Hold a key and speak. Your words land where you were typing.**

Dictation and meeting notes for macOS and Windows, written in Rust.

[![Download for Mac](https://img.shields.io/badge/Download-Mac%20(Apple%20silicon)-1f1f1f?style=for-the-badge)](https://github.com/spoofer8/murmur-rs/releases/latest/download/Murmur-RS-mac.dmg)
[![Download for Windows](https://img.shields.io/badge/Download-Windows%2011%20x64-1f1f1f?style=for-the-badge)](https://github.com/spoofer8/murmur-rs/releases/latest/download/Murmur-RS-windows-setup.exe)

[Quick start](#quick-start) · [Controls](#controls) · [Meetings](#meetings) · [Models](#models) · [Audio and privacy](#audio-and-privacy) · [Build from source](#build-from-source)

</div>

## From voice to text

| Speak | Tidy | Meet |
| :--- | :--- | :--- |
| Hold a key in any app and talk. Your words are transcribed on your own computer and pasted at the cursor, with a live glass recorder on screen while you speak. | Modes turn speech into a message, an email, a note or whatever you describe. Vocabulary, replacements and snippets get names and long phrases right. | Records both sides of a call, works out who said what, writes the notes, and answers questions about it afterwards. |

## Quick start

1. Download Murmur RS and open it.
   - **Mac:** open [Murmur-RS-mac.dmg](https://github.com/spoofer8/murmur-rs/releases/latest/download/Murmur-RS-mac.dmg) and drag the app to Applications. It is signed and notarised by Apple.
   - **Windows:** run [Murmur-RS-windows-setup.exe](https://github.com/spoofer8/murmur-rs/releases/latest/download/Murmur-RS-windows-setup.exe). It is unsigned, so Windows may warn you first, and it installs for your account only.
2. Allow the microphone. On a Mac, also allow **Accessibility**, which the shortcut and pasting need.
3. Install a voice model. **Parakeet** is the light one to start with. To skip the download, add your own [Deepgram](https://deepgram.com) key instead.
4. Click into any text box, hold <kbd>Right ⌘</kbd> (<kbd>Right Ctrl</kbd> on Windows), speak, and let go.

Murmur RS updates itself. It downloads a new version in the background, checks it, and installs it when you press **Restart** or the next time it starts. To check by hand or turn this off, go to **Settings → Updates**.

**Coming from the original Murmur?** The first launch copies your modes, vocabulary, history and meetings. The original's files are only read, never changed, and both apps can stay installed.

> [!NOTE]
> Murmur RS needs **an Apple silicon Mac with macOS 14.4 or later**, or **Windows 11 x64**. It has been tested on a Mac and on a Windows 11 PC with an NVIDIA graphics card. Meetings have not been tried on Windows yet.

## Controls

| Mac | Windows | Action |
| :--- | :--- | :--- |
| <kbd>Right ⌘</kbd> | <kbd>Right Ctrl</kbd> | Hold to talk, let go to paste |
| <kbd>⌥</kbd> + <kbd>Space</kbd> | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>Space</kbd> | Start or stop dictating |
| <kbd>⌥</kbd> + <kbd>⌘</kbd> + <kbd>E</kbd> | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>E</kbd> | Edit the selected text by voice |
| <kbd>⌥</kbd> + <kbd>⌘</kbd> + <kbd>V</kbd> | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>V</kbd> | Paste the last dictation again |
| <kbd>⌥</kbd> + <kbd>⌘</kbd> + <kbd>Z</kbd> | <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Z</kbd> | Undo the last dictation |
| <kbd>Esc</kbd> | <kbd>Esc</kbd> | Cancel the recording |

Every shortcut except <kbd>Esc</kbd> can be changed in **Settings**, and each mode can have its own shortcut or switch on by itself in the apps you pick. While dictating, say “new line”, “new paragraph” or “scratch that”.

**Settings** also has six recorder styles (Aurora, Equaliser, Waveform, Orb, Dots and Strings), a small recorder, and your words shown live as you speak.

## Meetings

Murmur RS notices calls in Teams, Zoom, Webex, Slack, FaceTime, WhatsApp and the main browsers, and offers to record them. You can have it record call apps by itself, or do nothing. Calls in a browser always ask first.

Afterwards you get a transcript with up to four speakers told apart, and notes in the style you choose. Notes are written by Tiny Aya on your computer, by Claude through your own Claude Code login, or by any OpenAI-compatible server. You can send the result to Notion.

Tell people before you record them.

## Models

| Model | What it's for | Download |
| :--- | :--- | ---: |
| **Parakeet** | Voice. Light and quick, for English and 24 other European languages | 485 MB |
| **Cohere Transcribe** | Voice. The most accurate offline, for 14 languages including Arabic, Chinese and Japanese | 2.4 GB |
| **Nemotron Streaming** | Your words on screen while you speak. English only | 730 MB |
| **Tiny Aya** | Tidies dictation and writes meeting notes. Non-commercial license | 2.1 GB |
| **Sortformer** | Tells speakers apart in meetings | 139 MB |
| **Nova 3** | Voice, in Deepgram's cloud, with your own key | None |

You only need one voice model. The rest are optional. Each download is checked against a pinned SHA-256 checksum.

**Game mode**, on Windows, frees every model as soon as a game is running. A game that Windows or Steam knows counts even in a window or minimised; any other counts while it fills the screen. You can still dictate: only the voice model loads, and it goes again a few seconds after you finish. Tidying and live words wait until you stop playing. It is on by default; the switch is at the bottom of **Models**.

To keep even the voice model out of a game, turn on **Use the cloud during games** below it. Dictation then goes to Nova 3 with your Deepgram key while a game is running, and back to your own model when it closes. It is off by default, because your recordings go to Deepgram.

## Audio and privacy

With the downloaded models, your voice and text stay on your computer. There is no account and no analytics. Models come from Hugging Face when you install them, and the app asks GitHub for new versions a few times a day. Only the features below send your voice or words anywhere, and each is off until you set it up:

| If you use | What is sent, and where |
| :--- | :--- |
| Nova 3 | The audio and your vocabulary, to Deepgram |
| Claude or another server for meeting notes | The transcript and your own notes, to that service |
| Notion | The meeting you choose to send |

API keys are kept in the Mac's Keychain or Windows Credential Manager. Recordings, transcripts, modes and models are in `murmur-rs` in your home folder. Preferences and the log are in `~/Library/Application Support/Murmur RS`, or `%APPDATA%\Murmur RS` on Windows.

## Build from source

[GitHub Actions](https://github.com/spoofer8/murmur-rs/actions/workflows/release.yml) tests every change on both systems and builds the Windows installer. `scripts/release.sh` makes a release: it signs and notarises the Mac app on the maintainer's Mac, then GitHub adds the installer and publishes both.

Install stable Rust. The scripts fetch the prebuilt speech and language engines and check them against pinned checksums.

**Mac**, with the Xcode command line tools:

```sh
scripts/bundle-mac.sh
```

The app is `dist/Murmur RS.app`. It is signed with your Developer ID certificate; set `SIGN_IDENTITY` to use another one.

**Windows**, in Git Bash with [NSIS](https://nsis.sourceforge.io) and the Visual Studio Build Tools, or on a Mac with `cargo-xwin`, and LLVM and `makensis` from Homebrew:

```sh
scripts/bundle-windows.sh
```

The installer is `dist/Murmur RS <version> setup.exe`. A copy you build yourself doesn't update itself on a Mac unless it has the maintainer's signature.

Run the tests with `cargo test`. The ones marked ignored need the downloaded models or a real microphone.

<details>
<summary>How it stays light</summary>

The window is drawn natively with [Slint](https://slint.dev), with no browser inside. The speech and language models run in helper processes that start when you speak and quit after five idle minutes, which hands all their memory back. On Windows they also make room as soon as a game starts. On the Mac it was built on, Murmur RS uses about 17 MB while it waits in the menu bar and about 68 MB with its window open. The models need far more than that while they are working.

</details>

<details>
<summary>Troubleshooting</summary>

- **Shortcut doesn't work:** on a Mac, check that Murmur RS is on under **System Settings → Privacy & Security → Accessibility**. Otherwise another app may be using it, so record a different one in Settings.
- **Nothing is pasted:** your words are still saved. Paste them again with the shortcut above, or copy them from History.
- **The other people in a call are missing:** on a Mac, allow **System audio** under Permissions in Settings.
- **Something else failed:** check `murmur.log` in the preferences folder above. It starts afresh on each launch. Remove personal details before posting it publicly.

</details>

<a href="https://slint.dev"><img src="docs/made-with-slint.svg" alt="Made with Slint" height="48"></a>

The source is public; no open-source license has been selected for Murmur RS. The engines, models, icons and logos have their own licenses; see `packaging/licenses`.
