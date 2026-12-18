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

//! Media player selection (`player = "auto" | "apple_music" | "spotify"` in `minuo_radio.toml`) and process/SMTC matching.
//!
//! Pin Apple Music unless the user explicitly opts into another provider.
use crate::log;
use std::collections::HashMap;
use std::sync::OnceLock;
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, AudioSessionStateExpired, AudioSessionStateInactive,
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerMode {
    Auto,
    Netease,
    AppleMusic,
    Spotify,
    /// Any app named in `minuo_radio.toml` (`player_exe` / `player_name` / `player_match`): see [`custom`].
    Custom,
}

impl PlayerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayerMode::Auto => "auto",
            PlayerMode::Netease => "netease",
            PlayerMode::AppleMusic => "apple_music",
            PlayerMode::Spotify => "spotify",
            PlayerMode::Custom => "custom",
        }
    }

    /// Parse `player = ...` from `minuo_radio.toml` (comments, whitespace and surrounding quotes dropped, last line wins).
    /// Returns `(mode, bad_value)` where `bad_value` is `Some` if an unrecognized value was configured.
    pub fn parse_with_warning(toml: &str) -> (Self, Option<String>) {
        let Some(raw) = toml_string(toml, "player") else {
            // No `player` line at all: a `player_exe` names the player instead (any app with a media session).
            return (if has_player_exe(toml) { PlayerMode::Custom } else { PlayerMode::Netease }, None);
        };
        match raw.as_str() {
            "auto" => (PlayerMode::Auto, None),
            "netease" | "netease_music" | "netease-music" | "cloudmusic" | "网易云" | "网易云音乐" => {
                (PlayerMode::Netease, None)
            }
            "apple_music" | "applemusic" | "apple-music" | "apple" => (PlayerMode::AppleMusic, None),
            "spotify" => (PlayerMode::Spotify, None),
            "custom" | "other" | "any" | "player_exe" => (PlayerMode::Custom, None),
            _ => (PlayerMode::Netease, Some(raw)),
        }
    }

    pub fn parse(toml: &str) -> Self {
        Self::parse_with_warning(toml).0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Player {
    Netease,
    AppleMusic,
    Spotify,
    /// The player named in `minuo_radio.toml`: see [`custom`].
    Custom,
}

/// A player named entirely in `minuo_radio.toml`: any app Windows exposes as a media session (QQ音乐, 酷狗, 酷我,
/// Spotify, ...) is usable without a rebuild. Read once per process.
#[derive(Debug)]
pub struct CustomPlayer {
    /// Process file name, as Task Manager shows it.
    pub exe: String,
    /// Name on the radio wheel and in the logs (may be Chinese).
    pub name: String,
    /// Lower-case fragments that identify the player's media session and audio session.
    pub matches: Vec<String>,
}

/// Desktop players recognised with no configuration at all, in preference order. Browsers are deliberately absent:
/// capturing a browser hands us every tab's audio at once, so they are refused (see [`is_browser`]).
const KNOWN: &[(&str, &str)] = &[
    ("QQMusic.exe", "QQ音乐"),
    ("KuGou.exe", "酷狗音乐"),
    ("KwMusic.exe", "酷我音乐"),
    ("YesPlayMusic.exe", "YesPlayMusic"),
    ("Deezer.exe", "Deezer"),
    ("TIDAL.exe", "TIDAL"),
    ("MusicBee.exe", "MusicBee"),
    ("foobar2000.exe", "foobar2000"),
    ("AIMP.exe", "AIMP"),
    ("iTunes.exe", "iTunes"),
];

/// Anything that plays audio in a tab. Not "a player": one process, every website's sound.
const BROWSERS: &[&str] = &[
    "chrome.exe", "msedge.exe", "msedgewebview2.exe", "firefox.exe", "opera.exe", "brave.exe", "vivaldi.exe",
    "safari.exe", "iexplore.exe", "arc.exe", "yandex.exe", "thorium.exe", "librewolf.exe", "waterfox.exe",
    "floorp.exe",
];

pub fn is_browser(exe: &str) -> bool { BROWSERS.iter().any(|b| exe.eq_ignore_ascii_case(b)) }

/// Animated / sound-bearing wallpaper engines. They play background audio but are not a music player: never let the
/// auto picker mistake one for the desktop player (the same way browsers are refused).
const WALLPAPERS: &[&str] = &[
    "wallpaper32.exe", "wallpaper64.exe", "wallpaperengine.exe", "wallpaper_engine.exe",
    "lively.exe", "livelywpf.exe", "deskscapes.exe", "rainmeter.exe", "wallpaper.exe",
];

pub fn is_wallpaper(exe: &str) -> bool { WALLPAPERS.iter().any(|b| exe.eq_ignore_ascii_case(b)) }

/// A running desktop player we know, without any `player_exe`: the first name in [`KNOWN`] that is up.
fn detect() -> Option<(&'static str, &'static str)> {
    let running: Vec<String> = snapshot_processes().into_iter().map(|(exe, _, _)| exe).collect();
    pick_known(&running)
}

/// [`detect`] without the process snapshot: the first known player in `running`, preference order kept.
fn pick_known(running: &[String]) -> Option<(&'static str, &'static str)> {
    KNOWN.iter()
        .copied()
        .find(|(exe, _)| running.iter().any(|r| r.eq_ignore_ascii_case(exe)))
}

fn toml_path() -> std::path::PathBuf { crate::our_dir().join("minuo_radio.toml") }

fn read_toml() -> String { std::fs::read_to_string(toml_path()).unwrap_or_default() }

/// Is a custom player configured (`player_exe` in `minuo_radio.toml`)?
fn has_player_exe(toml: &str) -> bool { toml_value(toml, "player_exe").is_some() }

/// The player in use when `player = "custom"` / `"any"` (or a `player_exe` names one): resolved once per process.
///
/// Without a `player_exe`, this now *finds* the player: the first entry of [`KNOWN`] that is running. That is what makes
/// `player = "any"` work out of the box for QQ音乐 / 酷狗 / 酷我 / Spotify / ... — no exe name to look up. A browser is
/// refused outright, because its audio session is every tab at once.
pub fn custom() -> &'static CustomPlayer {
    static CFG: OnceLock<CustomPlayer> = OnceLock::new();
    CFG.get_or_init(|| {
        let toml = read_toml();
        let configured = toml_value(&toml, "player_exe").filter(|e| !e.trim().is_empty());
        let (exe, detected_name) = match configured {
            Some(e) if is_browser(&e) => {
                // the one thing we will not do: hand the user a browser's whole sound as if it were a radio station
                let fallback = detect().map(|(x, _)| x.to_string()).unwrap_or_else(|| "cloudmusic.exe".into());
                log(&format!(
                    "player: refusing {e}: it is a browser, and its audio is every tab at once. Using {fallback} instead \
                     (set player_exe to a desktop player's exe, or player = \"netease\")"
                ));
                (fallback, None)
            }
            Some(e) => (e, None),
            None => match detect() {
                Some((e, n)) => {
                    log(&format!("player: found {n} ({e}); no player_exe needed"));
                    (e.to_string(), Some(n))
                }
                // nothing else is up: keep the old default, which only matches NetEase's client
                None => ("cloudmusic.exe".into(), None),
            },
        };
        let stem = exe.trim_end_matches(".exe").to_ascii_lowercase();
        let name = toml_value(&toml, "player_name")
            .or_else(|| detected_name.map(|n| n.to_string()))
            .unwrap_or_else(|| if stem.is_empty() { exe.clone() } else { stem.clone() });
        let mut matches: Vec<String> = toml_value(&toml, "player_match")
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_ascii_lowercase())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if matches.is_empty() && !stem.is_empty() { matches.push(stem); }
        log(&format!("player: custom player \"{name}\" ({exe}), session matches {matches:?}"));
        CustomPlayer { exe, name, matches }
    })
}

impl Player {
    pub const APPLE_MUSIC_AUMID: &'static str = "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App";

    pub fn exe_name(self) -> &'static str {
        match self {
            Player::Netease => "cloudmusic.exe",
            Player::AppleMusic => "AppleMusic.exe",
            Player::Spotify => "Spotify.exe",
            Player::Custom => &custom().exe,
        }
    }

    /// The name the radio wheel shows for our station (and the label the volume HUD and the song line use): this is not
    /// a log-only string, `setup::set_name` / `update_name` write it into the game's own text object.
    pub fn display_name(self) -> &'static str {
        match self {
            Player::Netease => "MinuoRadio",
            Player::AppleMusic => "Apple Music",
            Player::Spotify => "Spotify",
            Player::Custom => &custom().name,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Player::Netease => "netease",
            Player::AppleMusic => "apple_music",
            Player::Spotify => "spotify",
            Player::Custom => "custom",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "netease" | "netease_music" | "netease-music" | "cloudmusic" | "网易云" | "网易云音乐" => {
                Some(Player::Netease)
            }
            "apple_music" | "applemusic" | "apple-music" | "apple" => Some(Player::AppleMusic),
            "spotify" => Some(Player::Spotify),
            "custom" => Some(Player::Custom),
            _ => None,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Player::Netease => 1,
            Player::AppleMusic => 2,
            Player::Spotify => 3,
            Player::Custom => 4,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Player::Netease),
            2 => Some(Player::AppleMusic),
            3 => Some(Player::Spotify),
            4 => Some(Player::Custom),
            _ => None,
        }
    }

    pub fn is_apple_music(self) -> bool {
        self == Player::AppleMusic
    }

    pub fn is_spotify(self) -> bool {
        self == Player::Spotify
    }

    /// True for players Windows sees as a standard media session (SMTC): the whole metadata/control path
    /// (title, artist, album, cover, play/pause, skip, shuffle) then comes from the media session API alone, with no
    /// UI Automation and no local files. NetEase Cloud Music (3.x+), Apple Music and a configured custom player are
    /// such players.
    pub fn is_smtc_native(self) -> bool {
        matches!(self, Player::Netease | Player::AppleMusic | Player::Custom)
    }

    /// Match a Windows SMTC `SourceAppUserModelId` for this player.
    pub fn matches_aumid(self, aumid: &str) -> bool {
        let lower = aumid.to_ascii_lowercase();
        match self {
            // The packaged/Store build reports its package AUMID, the plain installer build its exe name;
            // match both without assuming which one is installed.
            Player::Netease => {
                lower.contains("cloudmusic") || lower.contains("netease")
            }
            Player::AppleMusic => {
                lower == Self::APPLE_MUSIC_AUMID.to_ascii_lowercase()
                    || lower == "applemusic.exe"
                    || (lower.starts_with("appleinc.applemusicwin_") && lower.ends_with("!app"))
            }
            Player::Spotify => lower.contains("spotify"),
            // Whatever the user named: the exe without ".exe", or one of the configured fragments.
            Player::Custom => {
                let c = custom();
                let stem = c.exe.trim_end_matches(".exe").to_ascii_lowercase();
                (!stem.is_empty() && lower.contains(&stem)) || c.matches.iter().any(|m| lower.contains(m))
            }
        }
    }
}

/// Configured `player` mode from `minuo_radio.toml` next to the DLL (cached for the lifetime of the process).
pub fn configured_mode() -> PlayerMode {
    static MODE: OnceLock<PlayerMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let toml = read_toml();
        let (mode, bad) = PlayerMode::parse_with_warning(&toml);
        if let Some(v) = bad {
            log(&format!(
                "player: unknown minuo_radio.toml setting player = \"{v}\" (want auto, netease, apple_music, spotify, any or custom); using netease"
            ));
        } else {
            log(&format!("player: mode = {}", mode.as_str()));
        }
        mode
    })
}

/// The two big audio-source branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Client-free: the mod fetches/decodes audio itself (NetEase chart or local library).
    Stream,
    /// Capture a running desktop player.
    Client,
}

/// The source the station is running on right now: 0 stream, 1 client, 2 not resolved yet. Explicit `stream` /
/// `client` never change after the first read; `auto` can flip at runtime (see [`recheck_source`]).
static SOURCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

fn explicit_source() -> Option<SourceKind> {
    match toml_string(&read_toml(), "source").map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("stream") => Some(SourceKind::Stream),
        Some("client") => Some(SourceKind::Client),
        _ => None,
    }
}

fn source_byte(k: SourceKind) -> u8 { match k { SourceKind::Stream => 0, SourceKind::Client => 1 } }

/// Resolve the `source` toml value.
///   `stream`  → client-free stream (NetEase / local library, per `stream_mode`)
///   `client`  → capture a playing desktop player
///   auto / empty / unknown → capture a desktop player when one is actually playing (an Active Core Audio session,
///   not merely sitting in the tray); otherwise the client-free stream. An explicit `stream` / `client` always wins.
pub fn configured_source() -> SourceKind {
    use std::sync::atomic::Ordering;
    match SOURCE.load(Ordering::SeqCst) {
        0 => SourceKind::Stream,
        1 => SourceKind::Client,
        _ => {
            let k = match explicit_source() {
                Some(k) => k,
                None => {
                    let playing = any_player_playing();
                    let k = decide_source("auto", playing);
                    log(&format!("source: auto -> {} (desktop player {}playing)", if k == SourceKind::Client { "client" } else { "stream" }, if playing { "" } else { "not " }));
                    k
                }
            };
            SOURCE.store(source_byte(k), Ordering::SeqCst);
            k
        }
    }
}

/// `source = "auto"` only: re-probe whether a supported desktop player is playing right now and flip the source when
/// that changed (start or quit a player mid-game). Called throttled from the link tick; returns the new source when
/// it flipped. None for an explicit `stream` / `client` or when nothing changed.
pub fn recheck_source() -> Option<SourceKind> {
    use std::sync::atomic::Ordering;
    if explicit_source().is_some() { return None; }
    let cur = configured_source();
    let now = decide_source("auto", any_player_playing());
    if now == cur { return None; }
    SOURCE.store(source_byte(now), Ordering::SeqCst);
    log(&format!("source: auto switched to {}", match now {
        SourceKind::Client => "client (a desktop player is playing)",
        SourceKind::Stream => "stream (no desktop player is playing any more)",
    }));
    Some(now)
}

/// Pure decision for a source value and whether a desktop player is playing (separated out for tests).
fn decide_source(v: &str, playing: bool) -> SourceKind {
    match v {
        "stream" => SourceKind::Stream,
        "client" => SourceKind::Client,
        _ => if playing { SourceKind::Client } else { SourceKind::Stream },
    }
}

/// Is a desktop player rendering audio right now? An Active Core Audio session means sound is actually coming out of
/// it; a player only sitting in the tray with nothing playing does not count (client capture for it would be silent).
/// Every supported player is checked (not just the highest-priority running one), so "NetEase idle in tray while
/// Spotify plays" still counts as playing. Wallpaper engines and browsers never match a session (see
/// [`session_matches_player`] / [`is_wallpaper`]).
fn any_player_playing() -> bool {
    [Player::Netease, Player::AppleMusic, Player::Spotify, Player::Custom].into_iter().any(is_playing)
}

/// Is `player` playing right now (any Active audio session of its own)? The cheap process check comes first so an
/// idle player costs no audio-session enumeration.
pub fn is_playing(player: Player) -> bool {
    if pids_for(player).is_empty() { return false; }
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        audio_sessions(player).iter().any(|s| s.active && s.pid != 0)
    }
}

/// Is the client-free stream branch active (auto resolved to stream, or explicitly `stream`)?
pub fn source_is_stream() -> bool {
    matches!(configured_source(), SourceKind::Stream)
}

/// Initial station identity at start-up before SMTC is polled: respects explicit mode, and in `auto` picks whichever
/// supported player is running (preferring `cloudmusic.exe` when running, otherwise keeping NetEase as default).
pub fn initial_player(mode: PlayerMode) -> Player {
    match mode {
        PlayerMode::Netease => Player::Netease,
        PlayerMode::AppleMusic => Player::AppleMusic,
        PlayerMode::Spotify => Player::Spotify,
        PlayerMode::Custom => Player::Custom,
        PlayerMode::Auto => resolve_running(PlayerMode::Auto).unwrap_or(Player::Netease),
    }
}

/// All running PIDs for `player`.
pub fn pids_for(player: Player) -> Vec<u32> {
    let target = player.exe_name();
    snapshot_processes()
        .into_iter()
        .filter(|(exe, _, _)| exe.eq_ignore_ascii_case(target))
        .map(|(_, pid, _)| pid)
        .collect()
}

/// Root PID for `player` (the matching process whose parent is not also that executable, so its process tree holds the
/// audio for WASAPI process loopback).
pub fn root_pid_for(player: Player) -> Option<u32> {
    let target = player.exe_name();
    let procs: Vec<(u32, u32)> = snapshot_processes()
        .into_iter()
        .filter(|(exe, _, _)| exe.eq_ignore_ascii_case(target))
        .map(|(_, pid, parent)| (pid, parent))
        .collect();
    find_root(&procs)
}

/// Which configured player is currently running (`auto` prefers `AppleMusic.exe`, then falls back to `Spotify.exe`).
pub fn resolve_running(mode: PlayerMode) -> Option<Player> {
    resolve_root(mode).map(|(p, _)| p)
}

/// One Core Audio session belonging to a player (found via `IAudioSessionManager2` / `IAudioSessionEnumerator`).
pub struct AudioSession {
    pub pid: u32,
    pub exe: String,
    pub active: bool,
    pub peak: f32,
    pub session_id: String,
    pub volume: ISimpleAudioVolume,
}

/// Target process to capture with WASAPI process loopback (`beat.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTarget {
    pub player: Player,
    pub pid: u32,
    pub exe: String,
    pub active: bool,
    pub from_session: bool,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AudioSessionCandidate {
    pid: u32,
    exe: String,
    active: bool,
    peaking: bool,
    session_id: String,
}

const PEAK_EPS: f32 = 1e-7;

/// Does an audio session belong to `player` based on its process executable name or Core Audio session metadata
/// (`SessionIdentifier`, `SessionInstanceIdentifier`, `DisplayName`, `IconPath`)?
pub(crate) fn session_matches_player(
    player: Player,
    exe: &str,
    session_id: &str,
    instance_id: &str,
    display_name: &str,
    icon_path: &str,
) -> bool {
    let contains_any = |needles: &[&str]| {
        [session_id, instance_id, display_name, icon_path].iter().any(|field| {
            if field.is_empty() {
                return false;
            }
            let lower = field.to_ascii_lowercase();
            needles.iter().any(|n| lower.contains(n))
        })
    };
    match player {
        // NetEase Cloud Music renders inside cloudmusic.exe (its CEF helper processes share the name and the process
        // tree), so exe matching alone is enough; the session id is checked too for packaged builds.
        Player::Netease => {
            exe.eq_ignore_ascii_case("cloudmusic.exe")
                || [session_id, instance_id].iter().any(|field| {
                    let lower = field.to_ascii_lowercase();
                    lower.contains("cloudmusic") || lower.contains("netease")
                })
        }
        Player::AppleMusic => {
            exe.eq_ignore_ascii_case("AppleMusic.exe")
                || exe.eq_ignore_ascii_case("AMPLibraryAgent.exe")
                // A display name, artwork path or a browser tab title alone is not proof of ownership.
                || [session_id, instance_id].iter().any(|field| {
                    field.to_ascii_lowercase().contains("appleinc.applemusicwin_")
                })
        }
        Player::Spotify => exe.eq_ignore_ascii_case("Spotify.exe") || contains_any(&["spotify"]),
        // Whatever the user configured: its exe, or a fragment of its session identifiers.
        Player::Custom => {
            let c = custom();
            if exe.eq_ignore_ascii_case(&c.exe) { return true; }
            [session_id, instance_id].iter().any(|field| {
                let lower = field.to_ascii_lowercase();
                !lower.is_empty() && c.matches.iter().any(|m| lower.contains(m))
            })
        }
    }
}

unsafe fn take_pwstr(res: windows::core::Result<PWSTR>) -> String {
    let Ok(pw) = res else { return String::new() };
    if pw.is_null() {
        return String::new();
    }
    let s = pw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(pw.0 as *const _));
    s
}

/// Enumerate every non-expired Core Audio render session belonging to `player` across all active output devices.
///
/// Matches both direct UWP/MSIX session identifiers (e.g. `AppleInc.AppleMusicWin_nzyj5cx40ttqa!App`,
/// `AppleMusic.exe`, `AMPLibraryAgent.exe`) and sibling sessions grouped in the Windows Volume Mixer via the same
/// non-zero `GroupingParam` GUID (Spotify only) (such as out-of-process Media Foundation / UWP audio hosts whose PID differs from the
/// UI `AppleMusic.exe` process). Requires COM initialized on the calling thread.
pub unsafe fn audio_sessions(player: Player) -> Vec<AudioSession> {
    let pid_map: HashMap<u32, String> = snapshot_processes()
        .into_iter()
        .map(|(exe, pid, _)| (pid, exe))
        .collect();
    audio_sessions_with_pids(player, &pid_map)
}

unsafe fn audio_sessions_with_pids(player: Player, pid_map: &HashMap<u32, String>) -> Vec<AudioSession> {
    let mut out = Vec::new();
    let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
        return out;
    };
    let Ok(col) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
        return out;
    };
    struct Raw {
        pid: u32,
        exe: String,
        active: bool,
        peak: f32,
        session_id: String,
        group: GUID,
        direct: bool,
        volume: ISimpleAudioVolume,
    }
    let zero_guid = GUID::zeroed();
    for i in 0..col.GetCount().unwrap_or(0) {
        let Ok(dev) = col.Item(i) else { continue };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
        let Ok(se) = mgr.GetSessionEnumerator() else { continue };
        let mut raw = Vec::new();
        let mut matched_groups: Vec<GUID> = Vec::new();
        for j in 0..se.GetCount().unwrap_or(0) {
            let Ok(c) = se.GetSession(j) else { continue };
            let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
            let state = c2.GetState().unwrap_or(AudioSessionStateInactive);
            if state == AudioSessionStateExpired {
                continue;
            }
            let Ok(volume) = c.cast::<ISimpleAudioVolume>() else { continue };
            let pid = c2.GetProcessId().unwrap_or(0);
            let exe = pid_map.get(&pid).cloned().unwrap_or_default();
            let session_id = take_pwstr(c2.GetSessionIdentifier());
            let instance_id = take_pwstr(c2.GetSessionInstanceIdentifier());
            let display_name = take_pwstr(c2.GetDisplayName());
            let icon_path = take_pwstr(c2.GetIconPath());
            let group = c2.GetGroupingParam().unwrap_or(zero_guid);
            let peak = c
                .cast::<IAudioMeterInformation>()
                .ok()
                .and_then(|m| m.GetPeakValue().ok())
                .unwrap_or(0.0);
            // Same exclusion at the session level: a wallpaper engine's background sound is never a radio source.
            if is_wallpaper(&exe) { continue; }
            let direct = session_matches_player(player, &exe, &session_id, &instance_id, &display_name, &icon_path);
            if direct && group != zero_guid && !matched_groups.contains(&group) {
                matched_groups.push(group);
            }
            raw.push(Raw {
                pid,
                exe,
                active: state == AudioSessionStateActive,
                peak,
                session_id,
                group,
                direct,
                volume,
            });
        }
        for r in raw {
            if r.pid != 0 && (r.direct || (player.is_spotify() && r.group != zero_guid && matched_groups.contains(&r.group))) {
                out.push(AudioSession {
                    pid: r.pid,
                    exe: r.exe,
                    active: r.active,
                    peak: r.peak,
                    session_id: r.session_id,
                    volume: r.volume,
                });
            }
        }
    }
    out
}

/// Choose the best WASAPI process-loopback target PID from matching audio sessions.
fn choose_capture_session<'a>(
    player: Player,
    candidates: &'a [AudioSessionCandidate],
    current_pid: Option<u32>,
    current_has_signal: bool,
) -> Option<&'a AudioSessionCandidate> {
    let valid: Vec<&AudioSessionCandidate> = candidates.iter().filter(|c| c.pid != 0).collect();
    if valid.is_empty() {
        return None;
    }
    // Never interrupt a working capture that is already receiving live audio from a matching session.
    if current_has_signal {
        if let Some(cur) = current_pid {
            if let Some(existing) = valid.iter().copied().find(|c| c.pid == cur && (c.active || c.peaking)) {
                return Some(existing);
            }
        }
    }
    valid
        .into_iter()
        .max_by_key(|c| {
            // Prefer the Music audio agent over UI and grouped hosts at equal signal.
            let agent = player.is_apple_music() && c.exe.eq_ignore_ascii_case("AMPLibraryAgent.exe");
            (
                c.active && c.peaking,
                c.peaking,
                agent,
                c.active,
                Some(c.pid) == current_pid,
                std::cmp::Reverse(c.pid),
            )
        })
}

/// Resolve the active player and the exact PID to target with WASAPI process loopback.
///
/// Prefers the live audio session PID discovered through `IAudioSessionManager2` / `IAudioSessionEnumerator` (essential
/// for sandboxed UWP Apple Music, where audio renders in a different process than the UI `AppleMusic.exe`), falling
/// back to the process tree root when no audio session exists yet. Requires COM initialized on the calling thread.
pub unsafe fn resolve_audio_target(
    mode: PlayerMode,
    current_pid: Option<u32>,
    current_has_signal: bool,
) -> Option<AudioTarget> {
    let procs = snapshot_processes();
    let pid_map: HashMap<u32, String> = procs.iter().map(|(exe, pid, _)| (*pid, exe.clone())).collect();
    let find_proc = |exe_name: &str| -> Option<(u32, String)> {
        let matching: Vec<(u32, u32)> = procs
            .iter()
            .filter(|(exe, _, _)| exe.eq_ignore_ascii_case(exe_name))
            .map(|&(_, pid, parent)| (pid, parent))
            .collect();
        find_root(&matching).map(|pid| (pid, exe_name.to_string()))
    };

    let try_player = |player: Player, require_running_or_active_session: bool| -> Option<AudioTarget> {
        let ui_proc = find_proc(player.exe_name());
        let sessions = audio_sessions_with_pids(player, &pid_map);
        let has_active_session = sessions.iter().any(|s| s.active && s.pid != 0);
        if require_running_or_active_session && ui_proc.is_none() && !has_active_session {
            return None;
        }
        let candidates: Vec<AudioSessionCandidate> = sessions
            .iter()
            .map(|s| AudioSessionCandidate {
                pid: s.pid,
                exe: s.exe.clone(),
                active: s.active,
                peaking: s.peak > PEAK_EPS,
                session_id: s.session_id.clone(),
            })
            .collect();
        if let Some(best) = choose_capture_session(player, &candidates, current_pid, current_has_signal) {
            // The agent may start before Core Audio exposes its session. Do not pin
            // loopback to an idle UI process while the audio agent is available.
            if player.is_apple_music() && !best.peaking && !current_has_signal
                && best.exe.eq_ignore_ascii_case("AppleMusic.exe")
            {
                if let Some((pid, exe)) = find_proc("AMPLibraryAgent.exe") {
                    return Some(AudioTarget {
                        player, pid, exe, active: false, from_session: false, session_id: String::new(),
                    });
                }
            }
            return Some(AudioTarget {
                player,
                pid: best.pid,
                exe: best.exe.clone(),
                active: best.active,
                from_session: true,
                session_id: best.session_id.clone(),
            });
        }
        // No audio session yet (e.g. app just started and hasn't opened audio): fall back to process root.
        let fallback = if player.is_apple_music() {
            find_proc("AMPLibraryAgent.exe").or(ui_proc)
        } else {
            ui_proc
        };
        fallback.map(|(pid, exe)| AudioTarget {
            player,
            pid,
            exe,
            active: false,
            from_session: false,
            session_id: String::new(),
        })
    };

    match mode {
        PlayerMode::Netease => try_player(Player::Netease, false),
        PlayerMode::AppleMusic => try_player(Player::AppleMusic, false),
        PlayerMode::Spotify => try_player(Player::Spotify, false),
        PlayerMode::Custom => try_player(Player::Custom, false),
        PlayerMode::Auto => {
            try_player(Player::Netease, true)
                .or_else(|| try_player(Player::AppleMusic, true))
                .or_else(|| try_player(Player::Spotify, true))
                // anything else that is running (QQ音乐, 酷狗, 酷我, ...): `custom()` has already found it by now
                .or_else(|| try_player(Player::Custom, false))
        }
    }
}

/// Active running player and its root PID from a single process snapshot.
pub fn resolve_root(mode: PlayerMode) -> Option<(Player, u32)> {
    let procs = snapshot_processes();
    let find_player = |player: Player| -> Option<(Player, u32)> {
        let target = player.exe_name();
        let matching: Vec<(u32, u32)> = procs
            .iter()
            .filter(|(exe, _, _)| exe.eq_ignore_ascii_case(target))
            .map(|&(_, pid, parent)| (pid, parent))
            .collect();
        find_root(&matching).map(|pid| (player, pid))
    };
    match mode {
        PlayerMode::Netease => find_player(Player::Netease),
        PlayerMode::AppleMusic => find_player(Player::AppleMusic),
        PlayerMode::Spotify => find_player(Player::Spotify),
        PlayerMode::Custom => find_player(Player::Custom),
        PlayerMode::Auto => find_player(Player::Netease)
            .or_else(|| find_player(Player::AppleMusic))
            .or_else(|| find_player(Player::Spotify))
            // whatever `custom()` found (player = "auto"/"any" with QQ音乐, 酷狗, 酷我, ...)
            .or_else(|| find_player(Player::Custom)),
    }
}

fn find_root(procs: &[(u32, u32)]) -> Option<u32> {
    procs
        .iter()
        .find(|(_, parent)| !procs.iter().any(|(p, _)| p == parent))
        .or_else(|| procs.first())
        .map(|(p, _)| *p)
}

fn snapshot_processes() -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap as isize == -1 {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let exe = String::from_utf16_lossy(&e.szExeFile[..n]);
            // Wallpaper engines are not players; keep them out of every player match below.
            if !is_wallpaper(&exe) {
                out.push((exe, e.th32ProcessID, e.th32ParentProcessID));
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    out
}

/// The value of `key = value` in `minuo_radio.toml` (comments and whitespace dropped, lowercase, matching quotes removed;
/// the last line with the key wins).
pub(crate) fn toml_string(toml: &str, key: &str) -> Option<String> {
    let prefix = format!("{}=", key.to_ascii_lowercase());
    toml.trim_start_matches('\u{feff}').lines().rev().find_map(|l| {
        let l: String = l
            .split('#')
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        let v = l.strip_prefix(&prefix)?;
        let unquoted = v
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
        Some(unquoted.unwrap_or(v).to_string())
    })
}

/// The value of `key = value` with its case and inner spaces kept (a player name such as "QQ音乐" must not be
/// lower-cased): comments and surrounding quotes dropped, last line wins. A `#` cannot appear in such a value.
fn toml_value(toml: &str, key: &str) -> Option<String> {
    let want = key.to_ascii_lowercase();
    toml.trim_start_matches('\u{feff}').lines().rev().find_map(|l| {
        let line = l.split('#').next().unwrap_or("").trim();
        let (k, v) = line.split_once('=')?;
        if k.trim().to_ascii_lowercase() != want { return None; }
        let v = v.trim();
        let v = v
            .strip_prefix('"').and_then(|v| v.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(v)
            .trim();
        (!v.is_empty()).then(|| v.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_auto_prefers_running_client_else_stream() {
        // explicit choices win regardless of what is playing
        assert_eq!(decide_source("stream", true), SourceKind::Stream);
        assert_eq!(decide_source("client", false), SourceKind::Client);
        // auto / empty / unknown: a playing player → client, otherwise the client-free stream
        assert_eq!(decide_source("auto", true), SourceKind::Client);
        assert_eq!(decide_source("auto", false), SourceKind::Stream);
        assert_eq!(decide_source("", true), SourceKind::Client);
        assert_eq!(decide_source("", false), SourceKind::Stream);
        assert_eq!(decide_source("whatever", true), SourceKind::Client);
        assert_eq!(decide_source("whatever", false), SourceKind::Stream);
    }
    #[test]
    fn parses_player_modes() {
        assert_eq!(PlayerMode::parse(""), PlayerMode::Netease);
        assert_eq!(initial_player(PlayerMode::parse("")), Player::Netease);
        assert_eq!(PlayerMode::parse("\u{feff}player = spotify"), PlayerMode::Spotify);
        assert_eq!(PlayerMode::parse("player = \"auto\""), PlayerMode::Auto);
        assert_eq!(PlayerMode::parse("player = auto"), PlayerMode::Auto);
        assert_eq!(PlayerMode::parse("player = \"netease\""), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("player = Netease_Music"), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("player = cloudmusic"), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("player = \"apple_music\""), PlayerMode::AppleMusic);
        assert_eq!(PlayerMode::parse("PLAYER = 'Apple_Music' # prefer Apple Music"), PlayerMode::AppleMusic);
        assert_eq!(PlayerMode::parse("player = applemusic"), PlayerMode::AppleMusic);
        assert_eq!(PlayerMode::parse("player = \"spotify\""), PlayerMode::Spotify);
        assert_eq!(PlayerMode::parse("player = custom"), PlayerMode::Custom);
        assert_eq!(PlayerMode::parse("player = 'other'"), PlayerMode::Custom);
        // no `player` line at all: a `player_exe` names the player
        assert_eq!(PlayerMode::parse("player_exe = QQMusic.exe"), PlayerMode::Custom);
        assert_eq!(PlayerMode::parse("player_exe = \"\""), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("# player = spotify\n"), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("player = spotify\nplayer = netease"), PlayerMode::Netease);
        assert_eq!(PlayerMode::parse("player_x = spotify"), PlayerMode::Netease);
        let (mode, bad) = PlayerMode::parse_with_warning("player = \"tidal\"");
        assert_eq!(mode, PlayerMode::Netease);
        assert_eq!(bad.as_deref(), Some("tidal"));
    }

    #[test]
    fn matches_smtc_aumids() {
        assert!(Player::AppleMusic.matches_aumid("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"));
        assert!(Player::AppleMusic.matches_aumid("appleinc.applemusicwin_nzyj5cx40ttqa!app"));
        assert!(Player::AppleMusic.matches_aumid("AppleInc.AppleMusicWin_other!App"));
        assert!(Player::AppleMusic.matches_aumid("AppleMusic.exe"));
        assert!(!Player::AppleMusic.matches_aumid("Spotify.exe"));
        assert!(!Player::AppleMusic.matches_aumid("OtherAppleMusicPlayer.exe"));
        assert!(!Player::AppleMusic.matches_aumid("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"));

        assert!(Player::Spotify.matches_aumid("Spotify.exe"));
        assert!(Player::Spotify.matches_aumid("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"));
        assert!(!Player::Spotify.matches_aumid("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"));

        // 网易云: the installer build reports its exe name, the Store build a package AUMID
        assert!(Player::Netease.matches_aumid("cloudmusic.exe"));
        assert!(Player::Netease.matches_aumid("CloudMusic.exe"));
        assert!(Player::Netease.matches_aumid("Netease.CloudMusic_8wekyb3d8bbwe!App"));
        assert!(!Player::Netease.matches_aumid("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"));
        assert!(!Player::Netease.matches_aumid("Spotify.exe"));
        assert!(Player::Netease.is_smtc_native() && Player::AppleMusic.is_smtc_native());
        assert!(!Player::Spotify.is_smtc_native());
    }

    #[test]
    fn root_process_selection() {
        assert_eq!(find_root(&[(100, 10), (101, 100), (102, 100)]), Some(100));
        assert_eq!(find_root(&[(200, 10)]), Some(200));
        assert_eq!(find_root(&[]), None);
    }

    #[test]
    fn browser_players_are_never_taken() {
        // every browser name is refused, whatever the case, and none of them is in the auto-detected table
        for b in ["chrome.exe", "Chrome.EXE", "msedge.exe", "firefox.exe", "opera.exe", "brave.exe", "vivaldi.exe",
                  "msedgewebview2.exe", "iexplore.exe", "waterfox.exe"] {
            assert!(is_browser(b), "{b} should be refused");
        }
        for p in ["QQMusic.exe", "KuGou.exe", "KwMusic.exe", "Spotify.exe", "cloudmusic.exe", "MusicBee.exe"] {
            assert!(!is_browser(p), "{p} is a player, not a browser");
            assert!(!KNOWN.iter().any(|(e, _)| e.eq_ignore_ascii_case(p) && is_browser(e)), "{p} detected as a player");
        }
        assert!(KNOWN.iter().all(|(e, _)| !is_browser(e)));
    }

    #[test]
    fn wallpaper_engines_are_not_players() {
        for w in ["wallpaper32.exe", "wallpaper64.exe", "Lively.exe", "LivelyWPF.exe", "DeskScapes.exe", "Rainmeter.exe"] {
            assert!(is_wallpaper(w), "{w} should be excluded");
        }
        for p in ["QQMusic.exe", "cloudmusic.exe", "Spotify.exe", "foobar2000.exe"] {
            assert!(!is_wallpaper(p), "{p} is a player, not a wallpaper");
        }
    }

    #[test]
    fn auto_detection_keeps_the_preference_order() {
        let up = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // nothing of ours running: no pick, the caller keeps its default
        assert_eq!(pick_known(&up(&["explorer.exe", "chrome.exe", "steam.exe"])), None);
        // QQ音乐 wins over 酷狗 and 酷我, whatever order the snapshot lists them in
        assert_eq!(pick_known(&up(&["KwMusic.exe", "KuGou.exe", "QQMusic.exe"])), Some(("QQMusic.exe", "QQ音乐")));
        assert_eq!(pick_known(&up(&["kugou.EXE"])), Some(("KuGou.exe", "酷狗音乐")));
        // Spotify/Apple Music/Netease have their own modes: detection does not need them in the table
        assert_eq!(pick_known(&up(&["MusicBee.exe"])), Some(("MusicBee.exe", "MusicBee")));
    }

    #[test]
    fn player_metadata_helpers() {
        assert_eq!(Player::Netease.exe_name(), "cloudmusic.exe");
        assert_eq!(Player::Netease.display_name(), "MinuoRadio");
        assert_eq!(Player::from_id("netease"), Some(Player::Netease));
        assert_eq!(Player::from_id("网易云音乐"), Some(Player::Netease));
        assert_eq!(Player::AppleMusic.exe_name(), "AppleMusic.exe");
        assert_eq!(Player::AppleMusic.display_name(), "Apple Music");
        assert_eq!(Player::from_id("apple_music"), Some(Player::AppleMusic));
        assert_eq!(Player::Spotify.exe_name(), "Spotify.exe");
        assert_eq!(Player::Spotify.display_name(), "Spotify");
        assert_eq!(Player::from_id("spotify"), Some(Player::Spotify));
        assert_eq!(Player::from_u8(Player::Netease.as_u8()), Some(Player::Netease));
        assert_eq!(Player::from_u8(Player::AppleMusic.as_u8()), Some(Player::AppleMusic));
        assert_eq!(Player::from_u8(Player::Spotify.as_u8()), Some(Player::Spotify));
    }

    #[test]
    fn matches_uwp_audio_session_metadata() {
        assert!(session_matches_player(
            Player::AppleMusic,
            "AMPLibraryAgent.exe",
            r"{0.0.0.00000000}.{dev}|\Device\HarddiskVolume3\Program Files\WindowsApps\AppleInc.AppleMusicWin_1.1792.39942.0_x64__nzyj5cx40ttqa\AMPLibraryAgent.exe%b{0}",
            "",
            "",
            ""
        ));
        assert!(session_matches_player(
            Player::AppleMusic,
            "mfpmp.exe",
            r"{0.0.0.00000000}.{dev}|#!#AppleInc.AppleMusicWin_nzyj5cx40ttqa!App%b{0}",
            "",
            "",
            ""
        ));
        assert!(!session_matches_player(
            Player::AppleMusic,
            "svchost.exe",
            "",
            "",
            "Apple Music",
            ""
        ));
        assert!(!session_matches_player(
            Player::AppleMusic,
            "Spotify.exe",
            r"{0.0.0.00000000}.{dev}|\Device\HarddiskVolume3\Spotify.exe%b{0}",
            "",
            "",
            ""
        ));
        assert!(session_matches_player(
            Player::Spotify,
            "Spotify.exe",
            "",
            "",
            "",
            ""
        ));
    }

    #[test]
    fn prefers_active_peaking_uwp_audio_session_over_ui_process() {
        let ui = AudioSessionCandidate {
            pid: 20248,
            exe: "AppleMusic.exe".into(),
            active: false,
            peaking: false,
            session_id: String::new(),
        };
        let agent_idle = AudioSessionCandidate {
            pid: 14120,
            exe: "AMPLibraryAgent.exe".into(),
            active: false,
            peaking: false,
            session_id: String::new(),
        };
        let agent_active = AudioSessionCandidate {
            pid: 14120,
            exe: "AMPLibraryAgent.exe".into(),
            active: true,
            peaking: true,
            session_id: String::new(),
        };
        let mf_active = AudioSessionCandidate {
            pid: 33400,
            exe: "mfpmp.exe".into(),
            active: true,
            peaking: true,
            session_id: String::new(),
        };
        // Equal peak evidence must not choose the UI or an unrelated host by PID.
        let other = AudioSessionCandidate { pid: 5, ..mf_active.clone() };
        assert_eq!(
            choose_capture_session(Player::AppleMusic, &[other, agent_active.clone()], None, false)
                .map(|c| c.pid),
            Some(14120)
        );
        // Even when paused, prefer AMPLibraryAgent.exe over the UI AppleMusic.exe session.
        assert_eq!(
            choose_capture_session(Player::AppleMusic, &[ui.clone(), agent_idle.clone()], Some(20248), false)
                .map(|c| c.pid),
            Some(14120)
        );
        // When playback starts on another PID (e.g. mfpmp.exe or AMPLibraryAgent.exe), switch to it immediately.
        assert_eq!(
            choose_capture_session(Player::AppleMusic, &[ui.clone(), mf_active.clone()], Some(20248), false)
                .map(|c| c.pid),
            Some(33400)
        );
        // Once locked onto an active session delivering live signal, stay on it without flapping.
        assert_eq!(
            choose_capture_session(Player::AppleMusic, &[agent_active.clone(), mf_active.clone()], Some(14120), true)
                .map(|c| c.pid),
            Some(14120)
        );
        // Ignore pid 0 (system sounds).
        let zero = AudioSessionCandidate { pid: 0, exe: String::new(), active: true, peaking: true, session_id: String::new() };
        assert_eq!(choose_capture_session(Player::AppleMusic, &[zero], None, false), None);
    }
}
