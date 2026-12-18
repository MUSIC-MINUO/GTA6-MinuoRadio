// ─────────────────────────────────────────────────────────────────────────────
// MinuoRadio · GTA VI 车载电台 · 全音乐平台版（minuo_radio.asi）
//
// 本项目是「VI Radio / Apple Music 电台」的全音乐平台改造版，
// 由 MINUØ 与豆包（Doubao）共同完成：
//   · 原作：VI-Radio-Apple-Music（MIT）© Emerydomic，其上游是 c4k3ss 的
//     GTA-VI-Spotify-Radio；本站台克隆、轮盘行、注入式混音等底层思路都来自他们。
//   · 全平台音乐接入（网易云 / QQ音乐 / 酷狗 / 酷我 / Spotify / Apple Music / 任意 SMTC 播放器 / 本机音乐库）、游戏内扫码登录、专辑封面、免客户端流播放、预取缓冲、
//     音量对齐（stream_gain_db），以及中文站名适配、防崩校验等，由 MINUØ 与豆包
//     一起移植、实现、调试。
//
// 用得开心的话，欢迎去网易云音乐搜音乐人「MINUØ」听一听、点个关注——
// 这是对作者最直接的支持。
// ─────────────────────────────────────────────────────────────────────────────

//! NetEase Cloud Music's Win32 client, read from its caption and driven with the media keys.
//!
//! The Windows media session API (link.rs's usual way in, and what the Apple Music version of this mod was built
//! on) is not an option here: 网易云音乐 3.1.x has an "开启SMTC" switch (设置 → 系统) and the code for it in
//! `cloudmusic.dll`, but nothing ever reaches the session manager — with a song playing, a probe enumerating
//! `GlobalSystemMediaTransportControlsSessionManager` still sees zero sessions from it, and `cloudmusic.elog`
//! holds no `[SMTCWrapper]` line at all (measured 2026-12-15, client 3.1.44.205670). Its Chromium page would have
//! the same information, but the client renders off-screen with accessibility off, so an outside UI Automation
//! client reads an empty tree.
//!
//! What is left works on every 3.x build: the main window's caption is `歌名 - 歌手`, the app's global media
//! hotkeys still do transport (`keybd_event(VK_MEDIA_*)` starts, pauses and skips it — the OS has no session to
//! route them to, so they land on the app), and Core Audio's per-session meter says whether it is playing.
use crate::log;
use crate::player::{self, Player};
use std::time::{Duration, Instant};

/// A quiet passage (or the meter's own rounding) must not read as "stopped": the last time audio was seen.
const SOUND_HOLD: Duration = Duration::from_secs(4);
/// After a transport command the last asked-for state stands until the meter catches up (this also keeps a broken
/// meter from toggling the client back and forth).
const COMMAND_HOLD: Duration = Duration::from_secs(4);
/// The meter is expensive (every audio session on the endpoint): read at most four times a second.
const POLL_EVERY: Duration = Duration::from_millis(250);

const VK_MEDIA_NEXT_TRACK: u8 = 0xB0;
const VK_MEDIA_PREV_TRACK: u8 = 0xB1;
const VK_MEDIA_STOP: u8 = 0xB2;
const VK_MEDIA_PLAY_PAUSE: u8 = 0xB3;

const KEYEVENTF_KEYUP: u32 = 0x0002;

pub struct Netease {
    hwnd: isize,
    title: String,
    song: Option<(String, String)>,
    sound_at: Option<Instant>,
    playing: bool,
    polled: Option<Instant>,
    sent: Option<(bool, Instant)>, // the state we asked for last (and when), while the meter catches up
}

impl Netease {
    /// The running client's main window, if it has one with a song in its caption.
    pub fn find() -> Option<Self> {
        let hwnd = main_window()?;
        Some(Self { hwnd, title: String::new(), song: None, sound_at: None, playing: false, polled: None, sent: None })
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// `(title, artist)` from the window caption, re-read every call (a song change only changes the caption).
    pub fn song(&mut self) -> Option<(String, String)> {
        let title = window_title(self.hwnd);
        if title != self.title {
            self.title = title;
            self.song = split_caption(&self.title);
        }
        self.song.clone()
    }

    /// Whether the client is playing: Core Audio's meter on its sessions, held through quiet passages and until a
    /// command sent in the last few seconds has had its effect (the tick runs many times a second; the meter is read
    /// four times a second at most).
    pub fn playing(&mut self) -> bool {
        let now = Instant::now();
        if let Some((want, at)) = self.sent {
            if now.duration_since(at) < COMMAND_HOLD {
                self.playing = want;
                return want;
            }
            self.sent = None;
        }
        if self.polled.is_some_and(|t| now.duration_since(t) < POLL_EVERY) {
            return self.playing;
        }
        self.polled = Some(now);
        let sounding = unsafe { player::audio_sessions(Player::Netease) }
            .iter()
            .any(|s| s.peak > 0.0);
        if sounding {
            self.sound_at = Some(now);
        }
        self.playing = sounding || self.sound_at.is_some_and(|t| now.duration_since(t) < SOUND_HOLD);
        self.playing
    }

    /// The transport keys the client's global hotkeys listen for.
    fn key(code: u8) {
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::keybd_event(code, 0, 0, 0);
            windows_sys::Win32::UI::Input::KeyboardAndMouse::keybd_event(code, 0, KEYEVENTF_KEYUP, 0);
        }
    }

    pub fn play(&mut self) -> bool {
        if self.playing {
            return true;
        }
        Self::key(VK_MEDIA_PLAY_PAUSE);
        self.sent = Some((true, Instant::now()));
        true
    }

    pub fn pause(&mut self) -> bool {
        if !self.playing {
            return true;
        }
        Self::key(VK_MEDIA_PLAY_PAUSE);
        self.sent = Some((false, Instant::now()));
        true
    }

    pub fn next(&mut self) -> bool {
        Self::key(VK_MEDIA_NEXT_TRACK);
        true
    }

    pub fn previous(&mut self) -> bool {
        Self::key(VK_MEDIA_PREV_TRACK);
        true
    }

    pub fn stop(&mut self) -> bool {
        Self::key(VK_MEDIA_STOP);
        self.sent = Some((false, Instant::now()));
        true
    }
}

/// Whether a window handle is still NetEase's (the client exits and restarts while the game runs).
pub fn alive(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
    unsafe { IsWindow(hwnd as *mut core::ffi::c_void) != 0 }
}

/// `歌名 - 歌手` (the client's caption while a song is loaded); None when it shows its own name ("网易云音乐").
fn split_caption(caption: &str) -> Option<(String, String)> {
    let (title, artist) = caption.rsplit_once(" - ")?;
    let (title, artist) = (title.trim(), artist.trim());
    if title.is_empty() {
        return None;
    }
    Some((title.to_string(), artist.to_string()))
}

fn window_title(hwnd: isize) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd as *mut core::ffi::c_void, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The client's main window: the visible top-level window of `cloudmusic.exe` with the longest caption (the playing
/// song's `歌名 - 歌手` is longer than the idle client's own name).
fn main_window() -> Option<isize> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };
    struct Found {
        pids: Vec<u32>,
        out: Vec<(bool, isize)>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp as *mut Found);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if f.pids.contains(&pid) && GetWindow(h, GW_OWNER).is_null() && GetWindowTextLengthW(h) > 0 {
            f.out.push((IsWindowVisible(h) != 0, h as isize));
        }
        1
    }
    let pids = player::pids_for(Player::Netease);
    if pids.is_empty() {
        return None;
    }
    let mut f = Found { pids, out: Vec::new() };
    unsafe { EnumWindows(Some(each), &mut f as *mut Found as LPARAM) };
    if f.out.is_empty() {
        return None;
    }
    // visible first, then the longest caption
    f.out.sort_by_key(|&(visible, hwnd)| (visible, window_title(hwnd).chars().count()));
    f.out.last().map(|&(_, hwnd)| hwnd)
}

/// Logged once when the fork is running without a readable client, so a silent station is diagnosable.
pub fn warn_once(already: &mut bool) {
    if *already {
        return;
    }
    *already = true;
    log("link: NetEase Music is running but no song shows in its window caption \
         (the client's own media session is not used: 3.1.x never publishes one)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions() {
        assert_eq!(split_caption("两 难 - 加木"), Some(("两 难".into(), "加木".into())));
        assert_eq!(split_caption("Get Rhythm - 马赫mood/艾达AYDA"), Some(("Get Rhythm".into(), "马赫mood/艾达AYDA".into())));
        assert_eq!(split_caption("Song - A - B"), Some(("Song - A".into(), "B".into())));
        assert_eq!(split_caption("网易云音乐"), None);
        assert_eq!(split_caption(" - 歌手"), None);
    }

    /// Against the client running on this PC: what the station would read and drive (`cargo test -- --ignored
    /// --nocapture live_client`).
    #[test]
    #[ignore]
    fn live_client() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let Some(mut n) = Netease::find() else {
            println!("no NetEase window");
            return;
        };
        println!("hwnd {:#x} caption {:?} song {:?}", n.hwnd(), window_title(n.hwnd()), n.song());
        println!("playing: {}", n.playing());
        for s in unsafe { player::audio_sessions(Player::Netease) } {
            println!("  session {} pid {} active {} peak {:.6}", s.session_id, s.pid, s.active, s.peak);
        }
        if !n.playing() {
            println!("asking it to play");
            n.play();
            std::thread::sleep(Duration::from_secs(3));
            println!("playing after play: {}", n.playing());
            for s in unsafe { player::audio_sessions(Player::Netease) } {
                println!("  session {} pid {} active {} peak {:.6}", s.session_id, s.pid, s.active, s.peak);
            }
        }
        let before = n.song();
        n.next();
        std::thread::sleep(Duration::from_secs(3));
        println!("after next: {:?}", n.song());
        assert!(before != n.song(), "the media key must change the song");
    }
}
