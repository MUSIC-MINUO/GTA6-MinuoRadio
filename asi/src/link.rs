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

//! Apple Music follows explicit playback. Only a confirmed station pause can authorize one automatic
//! resume on the same Windows session. The original Spotify policy below remains provider-specific.
//! - the game: our station is current (radio object +0xF60 == clone) and the radio is on (+0x1000); after that, for as
//!   long as the game goes on playing it (the car left running, a cutscene; see OWN_AT_MS); and with
//!   `world_radios = true` in minuo_radio.toml (on by default since v1.23: world radios can tune to our station
//!   too), whenever the game is running wave players of our station at all (a radio in the world tuned to it; see
//!   game_plays_us). `world_radios = false` limits it to the player's own radio;
//! - Spotify desktop through the Windows media session API (GlobalSystemMediaTransportControls, the same API
//!   tools/spotify_ctl.py uses; no Spotify keys): plays while our station is on, pauses when the player leaves it
//!   (only if it was playing for us), and puts each new title/artists into the wheel's song text (songs::set_song);
//!   its play state also gates the in-car dancing (dance::MUSIC);
//! - item 3 (inject.rs): while our station plays and the wave player hook is in, Spotify's own output is lowered to
//!   -80 dB and its captured audio goes through the game. Leaving the station, Spotify keeps playing (lowered) for
//!   GRACE, so a short gap (the game briefly not playing it, scrolling away and back on the wheel) is bridged and
//!   coming back is instant; then it is paused and its volume put back. The game state is checked every 50 ms.
//! - Spotify already playing on the PC when the game world loads: paused once (`pause_on_start`, the default), so it
//!   only plays through the station. With `pause_on_start = false` in minuo_radio.toml it is left alone, and a Spotify
//!   that was playing before the station took it is handed back playing (after HANDBACK_GRACE) when the player leaves.
//! Unload: tools/inject.py calls vi_link_stop first, which waits until the thread has fully exited; DLL code must not
//! be running on any thread when FreeLibrary unmaps it.
use crate::game::*;
use crate::player::{Player, PlayerMode};
use crate::{log, songs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

static STOP: AtomicBool = AtomicBool::new(false);
/// After the player leaves our station Spotify plays on (lowered, inaudible) this long before it is paused. Short: the
/// song moves on unheard meanwhile (30 s skipped half a minute of a song each time the wheel passed the station).
const GRACE: Duration = Duration::from_secs(5);
/// Same, for a Spotify handed back playing (pause_on_start = false): shorter, or leaving the car would be GRACE of silence.
const HANDBACK_GRACE: Duration = Duration::from_secs(2);
/// pause_on_start: only a Spotify seen playing this soon after the link starts (the world just loaded) is paused.
const START_CHECK: Duration = Duration::from_secs(15);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub fn start() {
    let mut t = match THREAD.lock() { Ok(t) => t, Err(_) => return };
    if t.is_some() { return; }
    STOP.store(false, Ordering::SeqCst);
    match std::thread::Builder::new().name("vi_radio link".into()).spawn(run) {
        Ok(h) => { *t = Some(h); log("link: thread started"); }
        Err(e) => log(&format!("link: thread spawn failed: {e}")),
    }
}

/// Stop the DLL's threads before an unload: the start-up thread (it may still be waiting for the game, see
/// lib.rs wait_ready), the beat thread (beat.rs) and the link thread; waits up to 10 s / 5 s. 0 = both gone, 1 = something still runs (do not
/// unload then).
#[no_mangle]
pub unsafe extern "system" fn vi_link_stop(_: *const u64) -> u32 {
    crate::QUIT.store(true, Ordering::SeqCst);
    let t0 = Instant::now();
    while crate::RUNNING.load(Ordering::SeqCst) {
        if t0.elapsed() > Duration::from_secs(10) { log("link: start-up thread did not stop within 10 s"); return 1; }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100)); // its last instructions after clearing RUNNING
    if !crate::update::stop() { return 1; }
    if !crate::files::stop() { return 1; }
    if !crate::pad::stop() { return 1; }
    // Stop every source unconditionally: with `source = "auto"` the active branch may have switched since start-up
    // (a thread that is not running stops as a no-op), and the stream flag must be dropped even when the config
    // currently resolves to client.
    crate::inject::set_stream(false);
    let stream_ok = crate::streamsrc::stop();
    let local_ok = crate::localsrc::stop();
    let beat_ok = crate::beat::stop();
    if !stream_ok || !local_ok || !beat_ok { return 1; }
    STOP.store(true, Ordering::SeqCst);
    // the link thread stops pad + files again on its way out (it may have started them); one that timed out there is
    // handed back and still runs: then no unload. Checked after the link thread is gone, here and on a retry
    let children = || if crate::pad::stop() && crate::files::stop() { 0 } else { 1 };
    let h = match THREAD.lock() { Ok(mut t) => t.take(), Err(_) => return 1 };
    let Some(h) = h else { return children() };
    use std::os::windows::io::AsRawHandle;
    if WaitForSingleObject(h.as_raw_handle() as _, 5000) != WAIT_OBJECT_0 {
        log("link: thread did not stop within 5 s");
        if let Ok(mut t) = THREAD.lock() { *t = Some(h); }
        return 1;
    }
    let _ = h.join();
    log("link: thread stopped");
    children()
}

/// DllMain detach: by now the thread must be gone (inject.py unload calls vi_link_stop first).
pub fn on_detach() {
    STOP.store(true, Ordering::SeqCst);
    if let Ok(t) = THREAD.try_lock() {
        if t.is_some() { log("link: WARNING: unloading while the link thread runs (vi_link_stop was not called)"); }
    }
}

fn status_name(s: Status) -> &'static str {
    match s.0 { 0 => "closed", 1 => "opened", 2 => "changing", 3 => "stopped", 4 => "playing", 5 => "paused", _ => "?" }
}

const VOL_STEP: f32 = 0.10;
const VOL_OVERLAY_DURATION: Duration = Duration::from_millis(2500);

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum AppleState {
    #[default]
    Idle,
    Tuned,
    AwaitPause(Instant),
    PausedByRadio,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AppleAction { None, Silence, Pause, Resume }

impl AppleAction {
    fn verified(self, silent: bool) -> Self {
        if self == Self::Silence && !silent { Self::Pause } else { self }
    }
}

fn continuous_radio(toml: &str) -> bool {
    toml_bool(toml, "continuous_radio").unwrap_or(true)
}

impl AppleState {
    // A successful TryPauseAsync alone is insufficient. Wait for a fresh Paused observation.
    fn observe(&mut self, same_session: bool, want: bool, status: Status, continuous: bool, now: Instant) -> AppleAction {
        if !same_session { *self = Self::Idle; }
        if let Self::AwaitPause(deadline) = *self {
            if now > deadline {
                *self = Self::Idle;
            } else if status == Status::Paused {
                *self = Self::PausedByRadio;
            } else if status == Status::Playing || status == Status::Changing {
                return AppleAction::None;
            } else {
                *self = Self::Idle;
            }
        }
        if *self == Self::PausedByRadio && status == Status::Paused {
            if !want { return AppleAction::None; }
            *self = Self::Idle; // consume even on refusal, timeout or error
            return AppleAction::Resume;
        }
        if status == Status::Changing && *self == Self::Tuned {
            return AppleAction::None;
        }
        if status != Status::Playing {
            *self = Self::Idle;
        } else if want {
            *self = Self::Tuned;
        } else if *self == Self::Tuned {
            return if continuous { AppleAction::Silence } else { AppleAction::Pause };
        } else {
            *self = Self::Idle;
        }
        AppleAction::None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GamePauseCmd {
    None,
    Pause,
    Resume,
}

fn game_pause_cmd(
    enabled: bool,
    game_paused: bool,
    want: bool,
    playing: bool,
    ours_playing: bool,
    user_paused: bool,
    paused_for_game_pause: bool,
) -> GamePauseCmd {
    if !enabled {
        return GamePauseCmd::None;
    }
    if game_paused {
        if !paused_for_game_pause && want && !user_paused && (playing || ours_playing) {
            GamePauseCmd::Pause
        } else {
            GamePauseCmd::None
        }
    } else if paused_for_game_pause && want && !user_paused {
        GamePauseCmd::Resume
    } else {
        GamePauseCmd::None
    }
}

/// Format a crisp 10-cell visual volume bar + percentage (`e.g. "[█████░░░░░] 100%"`).
pub fn format_volume_bar(vol: f32) -> String {
    let v = if vol.is_finite() {
        vol.clamp(crate::dsp::MIN_STATION_VOLUME, crate::dsp::MAX_STATION_VOLUME)
    } else {
        crate::dsp::DEFAULT_STATION_VOLUME
    };
    let pct = (v * 100.0).round() as u32;
    let filled = ((v / crate::dsp::MAX_STATION_VOLUME) * 10.0).round().clamp(0.0, 10.0) as usize;
    format!("[{}{}] {}%", "█".repeat(filled), "░".repeat(10 - filled), pct)
}

/// Format station display label with live visual volume bar (`e.g. "Apple Music  [█████░░░░░] 100%"`).
pub fn format_volume_label(station_name: &str, vol: f32) -> String {
    format!("{station_name}  {}", format_volume_bar(vol))
}

/// Upsert `key = value` under `[audio]` in `minuo_radio.toml`, preserving comments and formatting.
pub fn upsert_toml_audio_key(toml: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = toml.lines().map(str::to_string).collect();
    let key_lower = key.to_ascii_lowercase();
    let mut in_audio = false;
    let mut audio_hdr: Option<usize> = None;
    let mut audio_end: usize = lines.len();
    let mut existing_idx: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_audio {
                audio_end = idx;
                in_audio = false;
            }
            if trimmed.eq_ignore_ascii_case("[audio]") {
                in_audio = true;
                audio_hdr = Some(idx);
                audio_end = lines.len();
            }
            continue;
        }
        let code = line.split('#').next().unwrap_or("");
        if let Some((lhs, _)) = code.split_once('=') {
            if lhs.trim().eq_ignore_ascii_case(&key_lower) {
                existing_idx = Some(idx);
            }
        }
    }

    if let Some(idx) = existing_idx {
        let orig = &lines[idx];
        let comment = orig.find('#').map(|pos| orig[pos..].trim_end()).unwrap_or("");
        lines[idx] = if comment.is_empty() {
            format!("{key} = {value}")
        } else {
            format!("{key} = {value:<7} {comment}")
        };
    } else if let Some(hdr) = audio_hdr {
        let mut insert_at = hdr + 1;
        while insert_at < audio_end && lines[insert_at].trim_start().starts_with('#') {
            insert_at += 1;
        }
        lines.insert(insert_at, format!("{key} = {value}"));
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[audio]".to_string());
        lines.push(format!("{key} = {value}"));
    }

    let mut out = lines.join("\n");
    if toml.ends_with('\n') || !out.is_empty() {
        out.push('\n');
    }
    out
}

fn save_station_volume(vol: f32) {
    let dir = crate::our_dir();
    let path = dir.join("minuo_radio.toml");
    let tmp = dir.join("minuo_radio.toml.tmp");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = upsert_toml_audio_key(&existing, "station_volume", &format!("{vol:.2}"));
    if std::fs::write(&tmp, updated.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, updated.as_bytes());
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

struct Link {
    continuous: bool,
    apple: AppleState,
    apple_session: Option<Session>,
    mode: PlayerMode,
    active_player: Option<Player>,
    station_player: Player,
    files_started: bool,
    vol: crate::inject::SpotifyVolume,
    last_stats: Instant,
    left_at: Option<Instant>, // the player left our station while Spotify played for it
    last_want: bool,
    last_playing: bool,
    mgr: Option<Manager>,
    next_mgr_try: Instant,
    ours_playing: bool,      // Spotify was playing for our station (only then do we pause it when the player leaves)
    last_state: String,
    last_song: (String, String),
    last_err: String,
    // all the song's artists (artists.rs, Spotify's accessibility tree; the media session has the first one only)
    artists: crate::artists::Artists,
    raw: (String, String, String, i32), // the media session's title + artist + album + track number the list below belongs to
    all: Option<Vec<String>>,
    read_since: Option<Instant>,    // asking since then (the song changed); None: found or given up (read_wait)
    next_read: Instant,
    last_early: u32,
    last_carrier: u32,
    last_sid: u32,
    pause_on_start: bool,           // minuo_radio.toml, default true
    pause_on_game_pause: bool,      // minuo_radio.toml, default true: pause SMTC when GTA VI Pause Menu / Map opens
    paused_for_game_pause: bool,    // true while SMTC was paused specifically by game pause
    last_game_paused: bool,         // edge detection for 50 ms inner sleep wakeup
    start_check: Option<Instant>,   // pause_on_start: the one look at Spotify at game start is still due (until then)
    was_playing: bool,              // Spotify was already playing when our station took it
    user_paused: bool,              // explicitly paused via Play/Pause shortcut while tuned to our station
    last_shuffle: bool,             // fallback shuffle state when SMTC does not expose IsShuffleActive
    last_wheel_held: bool,          // edge detection for Radio Wheel held (D-pad Left)
    vol_overlay_until: Option<Instant>, // 2.5 s HUD/wheel volume bar display window after vol +/-
    last_station_label: String,     // avoids redundant write_name calls on the station clone
    vol_song_override: bool,        // true while the song artist line shows the transient volume bar toast
    current_song_clean: (String, String), // un-overridden (title, artist) so toast expiry restores cleanly
    loud: crate::loud::Loud,        // local files at the loudness of streamed songs
    local: Option<bool>,            // the song is a local file (None: not known yet)
    local_until: Option<Instant>,   // look for a local file's bar until then
    art: crate::art::Art,           // the album cover as the wheel icon (minuo_radio.toml album_art, default off)
    diag: crate::diag::Diag,        // issue #11's diagnostics (logging only)
    // NetEase's Win32 client publishes no media session (netease.rs): its caption and media keys stand in for one
    netease: Option<crate::netease::Netease>,
    warned_no_caption: bool,
}

/// How long a song with no track number is looked for in Spotify's bar as a local file.
const LOCAL_LOOK: Duration = Duration::from_secs(30);

/// Asking Spotify's page again after a miss (a bar check is < 1 ms; artists.rs limits full searches to one a second).
const READ_EVERY: Duration = Duration::from_millis(250);
/// Spotify's page usually shows a new song within a second, but it can lag far longer (seen 2026-12-12 under VODKA:
/// more than 6 s after a run of quick skips, while the game was in front): after the first seconds, ask less often
/// (each full search can take up to artists.rs's 1.5 s timeout on this thread), and give up after two minutes.
const READ_FAST_FOR: Duration = Duration::from_secs(6);
const READ_SLOW_EVERY: Duration = Duration::from_secs(5);
const READ_GIVE_UP: Duration = Duration::from_secs(120);

/// `age` after the song changed: ask now, and again after the returned wait if it misses; None = stop asking.
fn read_wait(age: Duration) -> Option<Duration> {
    if age >= READ_GIVE_UP { None } else if age < READ_FAST_FOR { Some(READ_EVERY) } else { Some(READ_SLOW_EVERY) }
}

impl Link {
    fn read_due(&self) -> bool { self.read_since.is_some() && Instant::now() >= self.next_read }

    fn vol_overlay_expired(&self) -> bool {
        self.vol_song_override && self.vol_overlay_until.is_none_or(|u| Instant::now() >= u)
    }
}

fn run() {
    // Core Audio (inject.rs, Spotify's session volume) needs COM on this thread; WinRT works in the same MTA
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let toml = std::fs::read_to_string(crate::our_dir().join("minuo_radio.toml")).unwrap_or_default();
    let mode = crate::player::configured_mode();
    let initial_player = crate::player::initial_player(mode);
    let lufs = toml_num(&toml, "local_files_lufs").filter(|v| (-30.0..=-5.0).contains(v)).unwrap_or(-14.0);
    let loud = crate::loud::Loud::new(toml_bool(&toml, "normalize_local_files").unwrap_or(true), lufs);
    let mut l = Link { mode, active_player: crate::player::resolve_running(mode), station_player: initial_player,
                       continuous: continuous_radio(&toml), apple: AppleState::Idle, apple_session: None,
                       files_started: false,
                       vol: crate::inject::SpotifyVolume::new(), last_stats: Instant::now(), left_at: None, last_want: false,
                       last_playing: false, mgr: None, next_mgr_try: Instant::now(), ours_playing: false, last_state: String::new(),
                       last_song: (String::new(), String::new()), last_err: String::new(),
                       artists: crate::artists::Artists::new(), raw: (String::new(), String::new(), String::new(), -2), all: None, read_since: None,
                       next_read: Instant::now(), last_early: 0,
                       last_carrier: f32::NAN.to_bits(), last_sid: 0x10000, pause_on_start: true,
                       pause_on_game_pause: true, paused_for_game_pause: false, last_game_paused: false,
                       start_check: None,
                       was_playing: false, user_paused: false, last_shuffle: false,
                       last_wheel_held: false, vol_overlay_until: None,
                       last_station_label: initial_player.display_name().to_string(),
                       vol_song_override: false, current_song_clean: (String::new(), String::new()),
                       loud, local: None, local_until: None,
                       art: crate::art::Art::new(toml_bool(&toml, "album_art").unwrap_or(false)), diag: crate::diag::Diag::new(),
                       netease: None, warned_no_caption: false };
    l.pause_on_start = toml_bool(&toml, "pause_on_start").unwrap_or(true);
    l.pause_on_game_pause = toml_bool(&toml, "pause_on_game_pause").unwrap_or(true);
    if !l.pause_on_game_pause { log("link: pause_on_game_pause = false: music keeps playing in Pause Menu / Map"); }
    if l.pause_on_start { l.start_check = Some(Instant::now() + START_CHECK); } else { log("link: pause_on_start = false: music playing outside the game is left alone"); }
    let controller_on = toml_bool(&toml, "controller_skip").unwrap_or(true);
    let keyboard_on = toml_bool(&toml, "keyboard_controls").unwrap_or(true);
    if !controller_on { log("link: controller_skip = false: controller shortcuts off"); }
    if !keyboard_on { log("link: keyboard_controls = false: keyboard hotkeys off"); }
    crate::pad::start(controller_on, keyboard_on, crate::pad::KeyConfig::parse(&toml));
    // world radios in the game can tune to our station too, so by default any receiver playing it counts (v1.23)
    let world = toml_bool(&toml, "world_radios").unwrap_or(true);
    WORLD_RADIOS.store(world, Ordering::Relaxed);
    log(if world { "link: world_radios = true: radios in the world tuned to the station play your music too" }
        else { "link: only the player's own radio plays your music, also while the game goes on playing it after they get out (world_radios = true adds radios in the world)" });
    while !STOP.load(Ordering::SeqCst) {
        if let Err(e) = l.tick() {
            l.release_apple();
            let s = format!("{e}");
            if s != l.last_err { log(&format!("link: media session error: {s}")); l.last_err = s; }
            l.mgr = None; // ask for the manager again
        }
        // issue #11's diagnostics: Spotify-only UIA/prefs diagnostics (skip when Apple Music is active)
        if l.active_player == Some(Player::Spotify) {
            l.diag.tick(&mut l.artists);
        }
        // next full tick in 0.25 s (a new song is seen within that), or at once when the player tunes to / away from our
        // station, when a new song's artists are due to be asked for again, or when its cover is due to be read
        for _ in 0..5 {
            if STOP.load(Ordering::SeqCst) { break; }
            std::thread::sleep(Duration::from_millis(50));
            #[cfg(feature = "dev")] crate::rec::drain();
            if want_now() != l.last_want
                || l.read_due()
                || l.art.due()
                || crate::pad::pending()
                || (l.active_player == Some(Player::Spotify) && crate::game::is_game_paused(crate::image_base()) != l.last_game_paused)
                || crate::pad::wheel_held() != l.last_wheel_held
                || l.vol_overlay_expired()
            {
                break;
            }
        }
    }
    // unload: player playing for us (lowered) would come back at full volume; pause it first (not one to hand back)
    l.release_apple();
    if l.active_player == Some(Player::Spotify) && l.ours_playing && crate::inject::installed() && !(l.was_playing && !l.pause_on_start) {
        if let Err(e) = l.pause_active() { log(&format!("link: pause on exit failed: {e}")); }
    }
    #[cfg(feature = "dev")] crate::rec::shutdown();
    // vi_link_stop stopped these before this thread, but this thread may have started them after that (its own
    // start-up above, still running when the unload came); vi_link_stop waits for this thread, so for them too
    crate::pad::stop();
    crate::files::stop();
    l.loud.file_measured(crate::files::take_done()); // the scan stopped before this thread (vi_link_stop)
    l.loud.finish();
    l.mgr = None;
    l.vol.shutdown();
    drop(l);
    unsafe { windows::Win32::System::Com::CoUninitialize(); }
}

/// The game ran wave players of our station this long ago at most: some receiver is playing it.
const GAME_PLAYS_WINDOW_MS: u64 = 600;
static HITS_SEEN: AtomicU64 = AtomicU64::new(0);
static HITS_AT_MS: AtomicU64 = AtomicU64::new(0); // 0 = never
static GAME_PLAYS: AtomicBool = AtomicBool::new(false);
/// minuo_radio.toml `world_radios` (default true since v1.23: world radios in the game can select our station too):
/// the game playing our station anywhere counts, not only the player's own radio. Set `world_radios = false` to
/// limit it to the player's own radio: then a radio elsewhere (a shop, another car) plays silence, as with Spotify.
static WORLD_RADIOS: AtomicBool = AtomicBool::new(true);
/// uptime_ms when the game's playing of our station last counted as the player's own radio (0 = never): set while the
/// player's radio plays it, then kept up for as long as the game goes on playing it with no break over OWN_GAP_MS (the
/// car the player got out of, still running; a cutscene). Out of the car the radio flag is 0 and, in the first tick, the
/// station is no longer current while the flag is still 1 (log 95789, 96544, 96963), so the player's radio alone can't
/// tell. Once the game has stopped for longer, a radio it plays later is not the player's. Written by tick() only.
static OWN_AT_MS: AtomicU64 = AtomicU64::new(0);
/// The longest break in the game's playing that still continues the player's own radio: GRACE (past it, Spotify has
/// been paused anyway).
const OWN_GAP_MS: u64 = GRACE.as_millis() as u64;

/// uptime_ms of the last tick(): the time since then was not looked at.
static TICK_AT_MS: AtomicU64 = AtomicU64::new(0);

/// The own-radio time (OWN_AT_MS) after this check: now while the player's radio plays our station, or while the game
/// plays it and the own radio has not run out. Not while the player's radio is on another station (`other`): the wheel
/// passing ours plays it too, and must not keep the own radio going; a moment of it (a car exit's first tick) can't end
/// it either, only OWN_GAP_MS of it. Pure: tick() stores it, want_now() only uses it.
fn own_credit(by_radio: bool, other: bool, plays: bool, at_ms: u64, prev_ms: u64, now_ms: u64) -> u64 {
    if by_radio || (plays && !other && own_alive(at_ms, prev_ms, now_ms)) { now_ms } else { at_ms }
}
/// Within OWN_GAP_MS, or kept up at the last tick (prev_ms): a tick held up by Spotify (its accessibility tree, the
/// media session) is no break in the game's playing.
fn own_alive(at_ms: u64, prev_ms: u64, now_ms: u64) -> bool {
    at_ms != 0 && (at_ms == prev_ms || now_ms.saturating_sub(at_ms) <= OWN_GAP_MS)
}
/// The game playing our station counts: it is the player's own radio, or world_radios lets any radio count.
fn game_counts(plays: bool, own: bool, world: bool) -> bool { plays && (own || world) }

fn uptime_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// The game is running wave players of our station (inject.rs counts one hit for each, every mixer tick), so some
/// receiver is playing it: the player's car radio, the headphones or a world radio, wherever the player is. The game
/// creates the station's streams only for a receiver that is tuned to it, powered and within hearing, and the count
/// stood still while nothing played it (vi_radio.log of a session that tuned away: the same hits 45 s apart). The
/// radio object's current station (+0xF60) is only the player's own radio: a world radio never sets it. Called from the
/// link thread only.
fn game_plays_us() -> bool {
    let hits = crate::inject::HITS.load(Ordering::Relaxed);
    let now = uptime_ms();
    if HITS_SEEN.swap(hits, Ordering::Relaxed) != hits { HITS_AT_MS.store(now, Ordering::Relaxed); }
    let at = HITS_AT_MS.load(Ordering::Relaxed);
    let plays = at != 0 && now - at < GAME_PLAYS_WINDOW_MS;
    if GAME_PLAYS.swap(plays, Ordering::Relaxed) != plays {
        log(&format!("link: the game {} our station (wave player hits {hits})", if plays { "plays" } else { "stopped playing" }));
    }
    plays
}

/// Our station plays for the player (driver or passenger, or on the headphones) with the radio on, the game goes on
/// playing it after that (OWN_AT_MS), or (world_radios) the game plays it at any receiver. Same answer as tick() gives;
/// reads only (and the game's own vehicle -> emitter lookup, see game::player_station).
fn want_now() -> bool {
    let image = crate::image_base();
    if image == 0 { return false; }
    let r = radio_object(image);
    let clone = crate::setup::CLONE.load(Ordering::Relaxed);
    if r == 0 || clone == 0 { return false; }
    let plays = game_plays_us(); // always evaluated: it follows the hit count
    let (cur, on) = (unsafe { player_station(image, r) }, radio_on(r));
    let by_radio = on && cur == clone;
    let other = on && cur != 0 && cur != clone;
    let (now, prev) = (uptime_ms(), TICK_AT_MS.load(Ordering::Relaxed));
    let own = own_alive(own_credit(by_radio, other, plays, OWN_AT_MS.load(Ordering::Relaxed), prev, now), prev, now);
    by_radio || game_counts(plays, own, WORLD_RADIOS.load(Ordering::Relaxed))
}

impl Link {
    /// Publish metadata before artwork or accessibility lookups can stall this tick; enrich artists later.
    fn publish_song(&mut self, title: &str, artist: &str) {
        let song = song_text(title, artist, self.all.as_deref());
        if song != self.current_song_clean {
            self.current_song_clean = song.clone();
            log(&format!("link: song text -> {} / {}{}", song.0, song.1, if self.all.is_some() { " (all artists)" } else { "" }));
        }
        if self.vol_song_override {
            return;
        }
        if song != self.last_song {
            unsafe { songs::set_song(&song.0, &song.1); }
            self.last_song = song;
        }
    }

    fn sync_volume_display(&mut self, r: usize) {
        let wheel = crate::pad::wheel_held();
        self.last_wheel_held = wheel;
        let overlay_active = self.vol_overlay_until.is_some_and(|u| Instant::now() < u);
        if !overlay_active {
            self.vol_overlay_until = None;
        }
        let vol = crate::inject::station_volume();
        let show_bar = overlay_active || wheel;
        let desired_label = if show_bar {
            format_volume_label(self.station_player.display_name(), vol)
        } else {
            self.station_player.display_name().to_string()
        };
        if desired_label != self.last_station_label && r != 0 {
            if unsafe { crate::setup::update_name_quiet(r, &desired_label) } {
                self.last_station_label = desired_label;
            }
        }
        if overlay_active {
            let title = if self.current_song_clean.0.is_empty() {
                self.station_player.display_name().to_string()
            } else {
                self.current_song_clean.0.clone()
            };
            let artist = format!("Volume  {}", format_volume_bar(vol));
            let pair = (title, artist);
            if !self.vol_song_override || pair != self.last_song {
                unsafe { songs::set_song(&pair.0, &pair.1); }
                self.last_song = pair;
                self.vol_song_override = true;
            }
        } else if self.vol_song_override {
            self.vol_song_override = false;
            let restore = if self.current_song_clean.0.is_empty() {
                (self.station_player.display_name().to_string(), String::new())
            } else {
                self.current_song_clean.clone()
            };
            if restore != self.last_song {
                unsafe { songs::set_song(&restore.0, &restore.1); }
                self.last_song = restore;
            }
        }
    }

    fn pause_for_game_pause(&mut self, s: &Session, pname: &str) -> windows::core::Result<bool> {
        let paused = s.TryPauseAsync()?.join()?;
        if paused {
            self.paused_for_game_pause = true;
            log(&format!("link: {pname} paused (game paused)"));
        }
        Ok(paused)
    }

    fn resume_from_game_pause(&mut self, s: &Session, pname: &str) -> windows::core::Result<bool> {
        self.paused_for_game_pause = false;
        let resumed = s.TryPlayAsync()?.join()?;
        if resumed {
            self.ours_playing = true;
            log(&format!("link: {pname} resumed (game unpaused)"));
        }
        Ok(resumed)
    }

    fn pause_active(&mut self) -> windows::core::Result<()> {
        let target = self.active_player.unwrap_or(self.station_player);
        // the Win32 client has no session to pause through: its own media key does it
        if target == Player::Netease {
            if let Some(mut net) = self.netease.take().or_else(crate::netease::Netease::find) {
                if net.pause() {
                    self.ours_playing = false;
                    log(&format!("link: {} paused (unload)", target.display_name()));
                }
                self.netease = Some(net);
            }
            return Ok(());
        }
        let mgr = match self.mgr.take() { Some(m) => m, None => Manager::RequestAsync()?.join()? };
        let sessions = mgr.GetSessions()?;
        for i in 0..sessions.Size()? {
            let s = sessions.GetAt(i)?;
            if s.SourceAppUserModelId().map(|id| target.matches_aumid(&id.to_string())).unwrap_or(false) {
                s.TryPauseAsync()?.join()?;
                self.ours_playing = false;
                log(&format!("link: {} paused (unload)", target.display_name()));
                break;
            }
        }
        Ok(())
    }

    fn release_apple(&mut self) {
        if !self.active_player.is_some_and(Player::is_smtc_native) && self.apple_session.is_none() { return; }
        self.apple = AppleState::Idle;
        self.apple_session = None;
        self.vol.silence_external(false);
        self.vol.tick(self.active_player, false, false, false);
        self.ours_playing = false;
        self.last_playing = false;
        crate::dance::MUSIC.store(false, Ordering::Relaxed);
    }

    fn apple_tick(&mut self, s: &Session, status: Status, want: bool, inj: bool) -> windows::core::Result<()> {
        // WinRT session equality uses COM identity. Never transfer pause ownership by app name.
        let same = self.apple_session.as_ref() == Some(s);
        self.apple_session = Some(s.clone());
        let action = self.apple.observe(same, want, status, self.continuous, Instant::now());
        let playing = status == Status::Playing;
        self.last_playing = playing;
        self.ours_playing = self.apple == AppleState::Tuned;
        let hold = self.continuous && self.ours_playing && !want;
        let internal = inj && (want || (hold && crate::inject::feeding()));
        let player = self.active_player.unwrap_or(Player::Netease);
        let silent = if hold && !internal {
            self.vol.silence_external(true)
        } else {
            self.vol.silence_external(false);
            self.vol.tick(Some(player), internal, false, playing);
            crate::inject::feeding()
        };
        match action.verified(silent) {
            AppleAction::Pause => {
                self.apple = AppleState::Idle;
                self.ours_playing = false;
                if s.TryPauseAsync()?.join()? {
                    self.apple = AppleState::AwaitPause(Instant::now() + Duration::from_secs(2));
                } else {
                    log(&format!("link: {} refused the station pause", player.display_name()));
                }
            }
            AppleAction::Resume => {
                if !s.TryPlayAsync()?.join()? { log(&format!("link: {} refused the station resume", player.display_name())); }
            }
            AppleAction::Silence | AppleAction::None => {}
        }
        Ok(())
    }

    /// The station on NetEase's Win32 client, which has no media session to drive (netease.rs): the caption says
    /// what plays, the media keys do transport, and the client's own audio meter says whether it is playing.
    fn netease_tick(
        &mut self,
        want: bool,
        inj: bool,
        events: Vec<crate::pad::Event>,
    ) -> windows::core::Result<()> {
        if self.netease.as_ref().is_some_and(|n| !crate::netease::alive(n.hwnd())) {
            self.netease = None; // the client exited or restarted: look it up again
        }
        if self.netease.is_none() {
            self.netease = crate::netease::Netease::find();
        }
        let Some(mut net) = self.netease.take() else {
            self.release_apple();
            if !events.is_empty() { log("pad: playback control ignored (NetEase Music is not running)"); }
            self.start_check = None;
            crate::dance::MUSIC.store(false, Ordering::Relaxed);
            self.state(format!("ours={want} player=NetEase Music: not running"));
            return Ok(());
        };
        let pname = Player::Netease.display_name();
        let mut playing = net.playing();
        // game start (pause_on_start): a player already playing on the PC is paused once
        if let Some(until) = self.start_check {
            if !playing || want {
                self.start_check = None;
            } else if Instant::now() >= until {
                self.start_check = None;
                log(&format!("link: {pname} was playing when the game started and could not be paused"));
            } else if net.pause() {
                self.start_check = None;
                playing = false;
                log(&format!("link: {pname} was playing when the game started: paused (pause_on_start = false in minuo_radio.toml keeps it playing)"));
            }
        }
        // controller / keyboard playback actions (pad.rs): only while our station plays
        let mut sent = false;
        for ev in events {
            let what = ev.action.label();
            let src = ev.source.label();
            if !crate::pad::fresh(ev.at) { log(&format!("pad: {what} dropped (pressed too long ago)")); continue; }
            if !want_now() { log(&format!("pad: {what} ignored (the game is not playing the {pname} station)")); continue; }
            sent = true;
            match ev.action {
                crate::pad::Action::Next => {
                    net.next();
                    log(&format!("link: {what} ({src})"));
                }
                crate::pad::Action::Previous => {
                    net.previous();
                    log(&format!("link: {what} ({src})"));
                }
                crate::pad::Action::PlayPause => {
                    if playing {
                        self.user_paused = true;
                        self.ours_playing = false;
                        net.pause();
                        log(&format!("link: paused ({src})"));
                    } else {
                        self.user_paused = false;
                        self.ours_playing = true;
                        net.play();
                        log(&format!("link: resumed ({src})"));
                    }
                }
                // the client's shuffle is a UI toggle with no media key; the wheel keeps its own volume/shuffle row
                crate::pad::Action::ToggleShuffle => {
                    log(&format!("link: {what} ({src}): NetEase Music has no shuffle shortcut, change it in the client"));
                }
                crate::pad::Action::VolumeUp | crate::pad::Action::VolumeDown => unreachable!(),
            }
        }
        // an action waited: the rest is decided by the next tick from fresh reads
        if sent {
            self.netease = Some(net);
            return Ok(());
        }
        // the station takes the player: was it already playing? (pause_on_start = false hands it back so)
        // continuous_radio: while the game still broadcasts us (`hold`), the client keeps playing and the capture
        // keeps feeding — leaving the car must not pause the very audio the game is playing.
        let hold = self.continuous && self.ours_playing && !want;
        let internal = inj && (want || (hold && crate::inject::feeding()));
        if want && !self.ours_playing && !self.user_paused { self.was_playing = playing; }
        if want && playing {
            self.user_paused = false;
            self.ours_playing = true;
        }
        if want && !playing && !self.user_paused {
            if net.play() { self.ours_playing = true; }
        } else if !want && playing && self.ours_playing && !hold {
            if self.was_playing && !self.pause_on_start {
                self.ours_playing = false; // keeps playing; its volume comes back (SpotifyVolume, 600 ms)
                log(&format!("link: {pname} handed back playing (it was playing before the station took it)"));
            } else if net.pause() {
                self.ours_playing = false;
            }
        } else if !want && !playing && self.ours_playing && !hold {
            self.ours_playing = false; // paused by the player after leaving: no longer ours (a later tune-in asks again)
        }
        // its audio: through the game while our station plays (beat.rs captures the client), otherwise its own volume
        self.last_playing = playing;
        if hold && !internal {
            if self.vol.silence_external(true) && playing && net.pause() {
                self.ours_playing = false;
            }
        } else {
            self.vol.silence_external(false);
            self.vol.tick(Some(Player::Netease), internal, false, playing);
        }
        crate::dance::MUSIC.store(want && playing, Ordering::Relaxed);
        // the caption is the song: "歌名 - 歌手"
        if let Some((title, artist)) = net.song() {
            if !title.is_empty() && (self.raw.0 != title || self.raw.1 != artist) {
                self.raw = (title.clone(), artist.clone(), String::new(), -1);
                self.all = None;
                self.read_since = None;
                self.local = Some(true);
                self.local_until = None;
                self.publish_song(&title, &artist);
            }
        } else {
            crate::netease::warn_once(&mut self.warned_no_caption);
        }
        self.state(format!(
            "ours={want} player={pname} playing={playing} ours_playing={} song={:?}",
            self.ours_playing, self.raw.0
        ));
        self.netease = Some(net);
        Ok(())
    }

    /// `source = "auto"` flipped at runtime (a desktop player started or stopped playing): silence and stop the
    /// branch that was active, then start the new one. The link keeps ticking; the next tick feeds `want` to it.
    fn switch_source(&mut self, to: crate::player::SourceKind) {
        use crate::player::SourceKind;
        crate::streamsrc::WANT.store(false, Ordering::SeqCst);
        crate::localsrc::WANT.store(false, Ordering::SeqCst);
        crate::inject::set_stream(false);
        let _ = crate::streamsrc::stop();
        let _ = crate::localsrc::stop();
        let _ = crate::beat::stop();
        self.ours_playing = false;
        self.was_playing = false;
        self.last_playing = false;
        self.left_at = None;
        self.raw = (String::new(), String::new(), String::new(), -2);
        self.all = None;
        self.read_since = None;
        match to {
            SourceKind::Client => {
                log("source: auto -> client (a desktop player is playing)");
                crate::beat::start();
            }
            SourceKind::Stream => {
                if crate::streamsrc::enabled() {
                    log("source: auto -> stream · NetEase (no desktop player is playing)");
                    crate::streamsrc::start();
                    if crate::account::session().is_none() { crate::account::start_login(); }
                } else if crate::localsrc::enabled() {
                    log("source: auto -> stream · local music library (no desktop player is playing)");
                    crate::localsrc::start();
                }
            }
        }
    }

    fn set_active_player(&mut self, r: usize, player: Player) {
        if self.active_player != Some(player) {
            self.release_apple();
            self.paused_for_game_pause = false;
            if self.active_player.is_some() {
                log(&format!("link: switching active player -> {}", player.display_name()));
                self.ours_playing = false;
                self.was_playing = false;
                self.user_paused = false;
                self.left_at = None;
                self.last_playing = false;
                self.raw = (String::new(), String::new(), String::new(), -2);
                self.all = None;
                self.read_since = None;
                self.local = None;
                self.local_until = None;
            }
            self.active_player = Some(player);
        }
        if self.station_player != player {
            let show_bar = self.vol_overlay_until.is_some_and(|u| Instant::now() < u) || crate::pad::wheel_held();
            let desired_label = if show_bar {
                format_volume_label(player.display_name(), crate::inject::station_volume())
            } else {
                player.display_name().to_string()
            };
            if unsafe { crate::setup::update_name(r, &desired_label) } {
                self.last_station_label = desired_label;
                if self.last_song.0.is_empty() || self.last_song.0 == self.station_player.display_name() {
                    if !self.vol_song_override {
                        unsafe { songs::set_song(player.display_name(), ""); }
                        self.last_song = (player.display_name().to_string(), String::new());
                    }
                }
                self.station_player = player;
            }
        }
        // Only start Spotify's local-files.bnk scanner when Spotify is actually active; never touch it for Apple Music.
        if player.is_spotify() && !self.files_started && self.loud.is_on_for(Player::Spotify) {
            self.files_started = true;
            crate::files::start(self.loud.file_keys());
        }
    }

    fn state(&mut self, s: String) {
        if s != self.last_state { log(&format!("link: {s}")); self.last_state = s; }
    }

    fn tick(&mut self) -> windows::core::Result<()> {
        let image = crate::image_base();
        let r = if image != 0 { radio_object(image) } else { 0 };
        let clone = crate::setup::CLONE.load(Ordering::Relaxed);
        // the player's car radio, driver or passenger (current_station alone is 0 for a passenger)
        let (cur, on) = if r != 0 { (unsafe { player_station(image, r) }, radio_on(r)) } else { (0, false) };
        let by_radio = clone != 0 && cur == clone && on;

        let plays = clone != 0 && game_plays_us(); // game_plays_us always runs once set up: it follows the hit count
        let other = on && cur != 0 && cur != clone; // the player's radio on another station
        let (now, prev) = (uptime_ms(), TICK_AT_MS.load(Ordering::Relaxed));
        let own_at = own_credit(by_radio, other, plays, OWN_AT_MS.load(Ordering::Relaxed), prev, now);
        OWN_AT_MS.store(own_at, Ordering::Relaxed);
        TICK_AT_MS.store(now, Ordering::Relaxed);
        let own = plays && own_alive(own_at, prev, now);
        let by_game = game_counts(plays, own, WORLD_RADIOS.load(Ordering::Relaxed));
        let want = by_radio || by_game;
        crate::pad::SELECTED.store(by_radio || (own && by_game && !other), Ordering::Relaxed);
        if !want {
            self.user_paused = false;
            self.paused_for_game_pause = false;
        }
        let mut events = crate::pad::take(); // controller/keyboard playback actions (pad.rs): acted on below, or dropped
        // Handle live station volume events immediately (independent of SMTC / player state).
        events.retain(|ev| match ev.action {
            crate::pad::Action::VolumeUp | crate::pad::Action::VolumeDown => {
                let what = ev.action.label();
                let src = ev.source.label();
                if !crate::pad::fresh(ev.at) {
                    log(&format!("pad: {what} dropped (pressed too long ago)"));
                } else if !want_now() {
                    log(&format!("pad: {what} ignored (the game is not playing our station)"));
                } else {
                    let delta = if ev.action == crate::pad::Action::VolumeUp { VOL_STEP } else { -VOL_STEP };
                    let cur = crate::inject::station_volume();
                    let next = ((cur + delta) * 10.0).round() / 10.0;
                    let clamped = next.clamp(crate::dsp::MIN_STATION_VOLUME, crate::dsp::MAX_STATION_VOLUME);
                    crate::inject::set_station_volume(clamped);
                    save_station_volume(clamped);
                    self.vol_overlay_until = Some(Instant::now() + VOL_OVERLAY_DURATION);
                    log(&format!("link: station volume -> {:.0}% ({src})", clamped * 100.0));
                }
                false
            }
            _ => true,
        });
        self.sync_volume_display(r);
        // `source = "auto"`: follow whether a supported desktop player is actually playing. Probed at most every 5 s
        // (audio-session enumeration is not free); a start/stop of a desktop player mid-game flips the branch, and
        // switch_source() tears the old branch down and starts the new one. Explicit stream/client: a no-op.
        {
            static PROBE_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let now_ms = uptime_ms();
            let at = PROBE_AT.load(Ordering::Relaxed);
            if at == 0 || now_ms.saturating_sub(at) >= 5000 {
                PROBE_AT.store(now_ms, Ordering::Relaxed);
                if let Some(new_src) = crate::player::recheck_source() {
                    self.switch_source(new_src);
                }
            }
        }
        // Our own decoded audio (NetEase stream or the local library) goes through the game; a desktop player that
        // happens to be open is kept quiet the same way the client branch does it. Before set_stream(want): lowering
        // arms inject's hold window, which must not be set after the stream flag is on or frames get dropped.
        let lower_src = crate::streamsrc::enabled() || crate::localsrc::enabled();
        if lower_src {
            let dp = crate::player::resolve_running(self.mode);
            let dp_playing = dp.is_some_and(crate::player::is_playing);
            self.vol.set_active(dp);
            self.vol.tick(dp, want && dp.is_some(), false, dp_playing);
        }
        // Client-free stream (`source = "stream"`): no desktop client takes part. The game's own radio bus mixes us, so
        // all this side has to do is say when to play and pass the pad's next/previous to the decoder.
        if crate::streamsrc::enabled() {
            crate::streamsrc::WANT.store(want, Ordering::SeqCst);
            crate::inject::set_stream(want && crate::inject::installed());
            for ev in events.drain(..) {
                match ev.action {
                    crate::pad::Action::Next => {
                        crate::streamsrc::SKIP.fetch_add(1, Ordering::SeqCst);
                        log("stream: next track");
                    }
                    crate::pad::Action::Previous => {
                        crate::streamsrc::BACK.fetch_add(1, Ordering::SeqCst);
                        log("stream: previous track");
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        if crate::localsrc::enabled() {
            crate::localsrc::WANT.store(want, Ordering::SeqCst);
            crate::inject::set_stream(want && crate::inject::installed());
            for ev in events.drain(..) {
                match ev.action {
                    crate::pad::Action::Next => {
                        crate::localsrc::SKIP.fetch_add(1, Ordering::SeqCst);
                        log("local: next track");
                    }
                    crate::pad::Action::Previous => {
                        crate::localsrc::BACK.fetch_add(1, Ordering::SeqCst);
                        log("local: previous track");
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        // Resolve the target player (in `auto`, prefers cloudmusic.exe whenever it is running, else Apple Music, else Spotify).
        let target_player = match self.mode {
            PlayerMode::Netease => Some(Player::Netease),
            PlayerMode::AppleMusic => Some(Player::AppleMusic),
            PlayerMode::Spotify => Some(Player::Spotify),
            PlayerMode::Custom => Some(Player::Custom),
            PlayerMode::Auto => crate::player::resolve_running(PlayerMode::Auto),
        };
        if let Some(p) = target_player { self.set_active_player(r, p); }
        let active = target_player.or(self.active_player);
        {
            // the one mistake that looks like a bug: source = "client" with no client installed
            static HINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if want && active.is_none() && !HINT.swap(true, Ordering::Relaxed) {
                log("link: our station is on but no desktop player is running (source = \"client\"); \
                     set source = \"stream\" in minuo_radio.toml for the client-free path");
            }
        }
        self.vol.set_active(active);
        let game_paused = active == Some(Player::Spotify) && crate::game::is_game_paused(image);
        self.last_game_paused = game_paused;
        crate::inject::set_game_paused(game_paused && self.pause_on_game_pause);
        // Lower the app only while a started capture for that exact player can feed the game; errors/restarters restore desktop output.
        let inj = crate::inject::installed() && active.is_some_and(crate::beat::available_for);
        if want { self.left_at = None; } else if self.ours_playing && self.left_at.is_none() { self.left_at = Some(Instant::now()); }
        // just left our station: app plays on, lowered (only through the game; without the hook it would be heard)
        let grace_len = if self.was_playing && !self.pause_on_start { HANDBACK_GRACE } else { GRACE };
        let grace = active == Some(Player::Spotify) && inj && !want && self.ours_playing && self.left_at.map(|t| t.elapsed() < grace_len).unwrap_or(false);
        self.last_want = want;
        // item 3: keep player lowered while paused by Pause Menu / Map so unpausing never leaks desktop audio.
        let keep_lowered = want && inj && (!self.user_paused || self.paused_for_game_pause);
        if !active.is_some_and(Player::is_smtc_native) {
            self.vol.tick(active, keep_lowered, grace, self.last_playing);
        }
        if self.files_started {
            self.loud.file_measured(crate::files::take_done()); // local files measured from their files (files.rs)
        }
        let early = songs::EARLY.load(Ordering::Relaxed);
        if early != self.last_early {
            log(&format!("songs: {} retune frame(s) given our text (emitter state {}), {early} in all",
                early.wrapping_sub(self.last_early), songs::EARLY_STATE.load(Ordering::Relaxed)));
            self.last_early = early;
        }
        let sid = crate::inject::sound_id();
        if sid != self.last_sid {
            if sid <= 0xffff && self.last_sid <= 0xffff { log(&format!("inject: station sound id {:#x} -> {sid:#x}", self.last_sid)); }
            self.last_sid = sid;
        }
        let cdb = crate::inject::carrier_db();
        if crate::inject::feeding() && !cdb.is_nan() && cdb.to_bits() != self.last_carrier {
            self.last_carrier = cdb.to_bits();
            log(&format!("inject: carrier song headroom {cdb:+.2} dB, our audio raised by it"));
        }
        if let Some(s) = crate::inject::take_overlap() { log(&format!("inject: {s}")); }
        if crate::inject::feeding() && self.last_stats.elapsed() >= Duration::from_secs(30) {
            self.last_stats = Instant::now();
            log(&format!("inject: {}", crate::inject::stats()));
        }
        if self.mgr.is_none() {
            if Instant::now() < self.next_mgr_try { self.release_apple(); return Ok(()); }
            self.next_mgr_try = Instant::now() + Duration::from_secs(5);
            self.mgr = Some(Manager::RequestAsync()?.join()?);
        }
        let Some(mgr) = self.mgr.as_ref() else { return Ok(()) };
        let sessions = mgr.GetSessions()?;
        let current_aumid = mgr
            .GetCurrentSession()
            .ok()
            .and_then(|cs| cs.SourceAppUserModelId().ok())
            .map(|id| id.to_string());
        let find_for = |player: Player| -> windows::core::Result<Option<Session>> {
            for i in 0..sessions.Size()? {
                let s = sessions.GetAt(i)?;
                if s.SourceAppUserModelId().map(|id| player.matches_aumid(&id.to_string())).unwrap_or(false) {
                    return Ok(Some(s));
                }
            }
            Ok(None)
        };
        let (player, session): (Option<Player>, Option<Session>) = match target_player {
            Some(p) => (Some(p), find_for(p)?),
            None => {
                if let Some(s) = find_for(Player::Netease)? { (Some(Player::Netease), Some(s)) }
                else if let Some(s) = find_for(Player::AppleMusic)? { (Some(Player::AppleMusic), Some(s)) }
                else if let Some(s) = find_for(Player::Spotify)? { (Some(Player::Spotify), Some(s)) }
                // any other desktop player that is up (QQ音乐, 酷狗, 酷我, ...): `custom()` found it, browsers never make it in
                else if let Some(s) = find_for(Player::Custom)? { (Some(Player::Custom), Some(s)) }
                else { (None, None) }
            }
        };
        if let Some(p) = player { self.set_active_player(r, p); }
        // NetEase's Win32 client never registers a media session (netease.rs): fall back to its caption, its media
        // hotkeys and its own audio meter. A NetEase build that does publish one (the Store version, or InfLink-rs)
        // takes the media session path below like Apple Music does.
        if player == Some(Player::Netease) && session.is_none() {
            return self.netease_tick(want, inj, events);
        }
        let (Some(player), Some(s)) = (player, session) else {
            self.release_apple();
            let waiting = match self.mode {
                PlayerMode::Netease => "NetEase Music",
                PlayerMode::AppleMusic => "Apple Music",
                PlayerMode::Spotify => "Spotify",
                PlayerMode::Custom => crate::player::custom().name.as_str(),
                PlayerMode::Auto => target_player.map(Player::display_name).unwrap_or("NetEase Music, Apple Music, Spotify or another desktop player"),
            };
            if !events.is_empty() { log(&format!("pad: playback control ignored ({waiting} is not running)")); }
            self.start_check = None; // not running when the game started: nothing to pause
            crate::dance::MUSIC.store(false, Ordering::Relaxed);
            self.state(format!("ours={want} radio_on={on} player={waiting}: not running"));
            return Ok(());
        };
        let pname = player.display_name();
        let status = s.GetPlaybackInfo()?.PlaybackStatus()?;
        let mut playing = status == Status::Playing;
        // game start (pause_on_start): player already playing on the PC is paused once. The first look at its play state
        // decides (before anything else here can fail); a failed or refused pause is tried again until the deadline.
        if player.is_smtc_native() { self.start_check = None; }
        if let Some(until) = self.start_check {
            if !playing || want {
                self.start_check = None;
            } else if Instant::now() >= until {
                self.start_check = None;
                log(&format!("link: {pname} was playing when the game started and could not be paused"));
            } else if s.TryPauseAsync()?.join()? {
                self.start_check = None;
                playing = false;
                log(&format!("link: {pname} was playing when the game started: paused (pause_on_start = false in minuo_radio.toml keeps it playing)"));
            }
        }
        // controller / keyboard playback actions (pad.rs): only while our station plays
        let mut sent = false;
        let current_is_ours = current_aumid.as_deref().is_some_and(|id| player.matches_aumid(id));
        for ev in events {
            let what = ev.action.label();
            let src = ev.source.label();
            if !crate::pad::fresh(ev.at) { log(&format!("pad: {what} dropped (pressed too long ago)")); continue; }
            if !want_now() { log(&format!("pad: {what} ignored (the game is not playing the {pname} station)")); continue; }
            if player.is_smtc_native() && ev.action == crate::pad::Action::PlayPause {
                self.apple = AppleState::Idle;
                sent = true;
            }
            // Hardware OS media keys are already delivered by Windows to the current SMTC session: avoid double-firing
            // when our player already owns the global media session, while still honoring manual Play/Pause state.
            if matches!(ev.source, crate::pad::Source::Keyboard { os_media_key: true }) && current_is_ours {
                if ev.action == crate::pad::Action::PlayPause {
                    self.user_paused = playing;
                    if self.user_paused { self.ours_playing = false; }
                }
                log(&format!("link: {what} (OS media key already routed to {pname})"));
                continue;
            }
            sent = true;
            let mut next_shuffle_val: Option<bool> = None;
            let op = match ev.action {
                crate::pad::Action::Next => s.TrySkipNextAsync(),
                crate::pad::Action::Previous => s.TrySkipPreviousAsync(),
                crate::pad::Action::PlayPause => {
                    if playing {
                        self.user_paused = true;
                        self.ours_playing = false;
                        s.TryPauseAsync()
                    } else {
                        self.user_paused = false;
                        self.ours_playing = true;
                        s.TryPlayAsync()
                    }
                }
                crate::pad::Action::ToggleShuffle => {
                    let cur_shuffle = s
                        .GetPlaybackInfo()
                        .ok()
                        .and_then(|pi| pi.IsShuffleActive().ok())
                        .and_then(|r| r.Value().ok())
                        .unwrap_or(self.last_shuffle);
                    let target = !cur_shuffle;
                    next_shuffle_val = Some(target);
                    s.TryChangeShuffleActiveAsync(target)
                }
                crate::pad::Action::VolumeUp | crate::pad::Action::VolumeDown => unreachable!(),
            };
            // waited for 1 s at most (an unresponsive app must not hold up the volume, the station or an unload);
            // its errors stay here (the rest of the tick goes on)
            let res = op.and_then(|op| {
                let t0 = Instant::now();
                while op.Status()?.0 == 0 /* Started */ {
                    if t0.elapsed() > Duration::from_secs(1) { return Ok(None); }
                    std::thread::sleep(Duration::from_millis(20));
                }
                op.GetResults().map(Some)
            });
            match res {
                Ok(Some(true)) => {
                    if let Some(shuf) = next_shuffle_val {
                        self.last_shuffle = shuf;
                        log(&format!("link: shuffle -> {} ({src})", if shuf { "on" } else { "off" }));
                    } else if ev.action == crate::pad::Action::PlayPause {
                        log(&format!("link: {} ({src})", if self.user_paused { "paused" } else { "resumed" }));
                    } else {
                        log(&format!("link: {what} ({src})"));
                    }
                }
                Ok(Some(false)) => log(&format!("link: {what} ({src}): {pname} refused")),
                Ok(None) => log(&format!("link: {what} ({src}): no answer from {pname} within 1 s")),
                Err(e) => log(&format!("link: {what} ({src}) failed: {e}")),
            }
        }
        // an action waited: `want` and `playing` above may be stale now (the player tuned away meanwhile); the rest is
        // decided by the next tick from fresh reads
        if sent { return Ok(()); }
        if player.is_smtc_native() {
            self.apple_tick(&s, status, want, inj)?;
            crate::dance::MUSIC.store(want && playing, Ordering::Relaxed);
        }
        let props = s.TryGetMediaPropertiesAsync()?.join()?;
        let title = props.Title()?.to_string();
        let raw_artist = props.Artist()?.to_string();
        let raw_album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
        let track_no = props.TrackNumber().unwrap_or(-1);
        let (artist, album) = if player.is_smtc_native() {
            clean_apple_music_metadata(&raw_artist, &raw_album)
        } else {
            (raw_artist, raw_album)
        };
        if player.is_spotify() {
            self.last_playing = playing;
            crate::dance::MUSIC.store(playing && !(game_paused && self.pause_on_game_pause), Ordering::Relaxed); // Lucia and Jason only dance while there is music
            // Pause Menu / Map auto-pause & resume (pause_on_game_pause = true).
            match game_pause_cmd(
                self.pause_on_game_pause,
                game_paused,
                want,
                playing,
                self.ours_playing,
                self.user_paused,
                self.paused_for_game_pause,
            ) {
                GamePauseCmd::Pause => {
                    if self.pause_for_game_pause(&s, pname)? {
                        playing = false;
                    }
                }
                GamePauseCmd::Resume => {
                    if self.resume_from_game_pause(&s, pname)? {
                        playing = true;
                    }
                }
                GamePauseCmd::None => {
                    if !game_paused {
                        self.paused_for_game_pause = false;
                    }
                }
            }
            // the station takes the player: was it already playing? (pause_on_start = false hands it back so)
            if want && !self.ours_playing && !self.user_paused && !self.paused_for_game_pause { self.was_playing = playing; }
            if want && playing {
                self.user_paused = false;
                self.paused_for_game_pause = false;
                self.ours_playing = true;
            }
            if want && !playing && !self.user_paused && !self.paused_for_game_pause && !(game_paused && self.pause_on_game_pause) {
                s.TryPlayAsync()?.join()?; self.ours_playing = true;
            } else if !want && playing && self.ours_playing && !grace {
                if self.was_playing && !self.pause_on_start {
                    self.ours_playing = false; // keeps playing; its volume comes back (SpotifyVolume, 600 ms)
                    log(&format!("link: {pname} handed back playing (it was playing before the station took it)"));
                } else {
                    s.TryPauseAsync()?.join()?; self.ours_playing = false;
                }
            } else if !want && !playing && self.ours_playing && !grace {
                self.ours_playing = false; // paused by the player after leaving: no longer ours (a later tune-in asks again)
            }
        }
        if !title.is_empty() {
            // the track number too: a local file and the streamed song can share the rest (local is decided anew)
            let raw = (title.clone(), artist.clone(), album.clone(), track_no);
            if raw != self.raw {
                self.raw = raw;
                self.all = None;
                if player.is_smtc_native() {
                    // Apple Music reads title, artist and album art directly from SMTC (no Spotify UIA / local-files.bnk)
                    self.read_since = None;
                    self.local = Some(true);
                    self.local_until = None;
                } else {
                    self.read_since = Some(Instant::now());
                    self.next_read = Instant::now();
                    self.local = None;
                    self.local_until = Some(Instant::now() + LOCAL_LOOK);
                }
                self.publish_song(&title, &artist);
            }
            let key = crate::loud::key(&title, &artist, &album);
            self.art.tick(&props, &key);
            if player.is_smtc_native() {
                self.loud.tick_player(Player::AppleMusic, &key, &title, Some(true));
            } else {
                self.loud.tick_player(Player::Spotify, &key, &title, None); // reset before a UI Automation search can stall this thread
                let was_local = self.local;
                // a local file? (loud.rs) A streamed song has a track number (0 for local files, seen 2026-12-10) and links
                // in Spotify's bar; a local file shows there as text. Checked before the artists: a local file has no links.
                if self.local.is_none() {
                    let listed = self.loud.has_file(&key);
                    if listed && track_no == 0 {
                        self.local = Some(true);
                    } else if self.all.is_some() || (track_no != 0 && !listed) {
                        self.local = Some(false);
                    } else if self.artists.local_bar(&title) == Some(true) {
                        self.local = Some(true);
                    } else if self.local_until.map_or(true, |t| Instant::now() >= t) {
                        self.local = Some(listed || !self.artists.available());
                    }
                }
                if self.local == Some(true) { self.read_since = None; } // no artist links to wait for
                self.loud.tick_player(Player::Spotify, &key, &title, self.local);
                if was_local.is_none() && self.local == Some(true) && self.loud.is_on_for(Player::Spotify) && !self.loud.has_file(&key) {
                    crate::files::want(&key); // not measured from its file yet: next
                }
                if let Some(since) = self.read_since {
                    let age = since.elapsed();
                    match read_wait(age) {
                        None => {
                            self.read_since = None;
                            log(&format!("link: all artists not found for {title} in {} s (shown: {artist})", READ_GIVE_UP.as_secs()));
                        }
                        Some(wait) => if Instant::now() >= self.next_read {
                            self.next_read = Instant::now() + wait;
                            if let Some(a) = self.artists.read(&title, &artist, &album) {
                                if age >= READ_FAST_FOR { log(&format!("link: all artists of {title} found after {} s", age.as_secs())); }
                                self.all = Some(a);
                                self.read_since = None;
                            }
                        },
                    }
                }
            }
            self.publish_song(&title, &artist);
        }
        let via = if by_radio || !by_game { "" } else if own { " via=own" } else { " via=world" };
        self.state(format!("ours={want} radio_on={on}{via}{} {}={} {title}",
            if grace { " (grace)" } else { "" }, player.id(), status_name(status)));
        Ok(())
    }
}

/// Windows Apple Music frequently puts `"Artist — Album"` (em-dash `U+2014`) in the SMTC `Artist` field while
/// leaving `AlbumTitle` empty (or repeating the album). Strip the `" — Album"` suffix so only the artist appears on
/// the radio wheel, and recover the album name for song keys when `AlbumTitle` is blank.
fn clean_apple_music_metadata(artist: &str, album: &str) -> (String, String) {
    if let Some((a, rest)) = artist.split_once(" \u{2014} ") {
        let a = a.trim();
        let rest = rest.trim();
        if !a.is_empty() {
            let out_album = if album.trim().is_empty() { rest.to_string() } else { album.to_string() };
            return (a.to_string(), out_album);
        }
    }
    (artist.to_string(), album.to_string())
}

/// Immediately usable session metadata, with the full artist list substituted when it becomes available.
fn song_text(title: &str, artist: &str, all: Option<&[String]>) -> (String, String) {
    let (title, feats) = split_features(title);
    let mut artists = all.map(|a| a.to_vec()).unwrap_or_else(|| tag_artists(artist));
    add_features(&mut artists, feats, all.is_none());
    artists.retain(|a| !a.is_empty());
    (title, crate::artists::join(&artists))
}

// ---- featured artists out of the title (port of radio_link.py's FEAT_RE; byte-wise, never slices inside a char) ----

const BRACKET_WORDS: [&str; 6] = ["featuring", "feat.", "feat", "ft.", "ft", "with"];
const DASH_WORDS: [&str; 4] = ["feat.", "feat", "ft.", "ft"];
const PLAIN_WORDS: [&str; 2] = ["feat.", "ft."];

/// If `s` starts with one of `words` (ASCII, any case) followed by whitespace, the rest after that whitespace.
fn after_word<'a>(s: &'a str, words: &[&str]) -> Option<&'a str> {
    let b = s.as_bytes();
    for w in words {
        let n = w.len();
        if b.len() > n && b[..n].eq_ignore_ascii_case(w.as_bytes()) && b[n].is_ascii_whitespace() {
            return Some(s[n..].trim_start());
        }
    }
    None
}

fn is_word_char(c: Option<char>) -> bool { c.map(|c| c.is_alphanumeric() || c == '_').unwrap_or(false) }

/// "A, B & C and D" -> [A, B, C, D] (split on ',' '&' and the word "and", like re.split(r"\s*(?:,|&|\band\b)\s*")).
pub fn split_artists(who: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in who.split([',', '&']) {
        let mut start = 0;
        for (i, _) in part.match_indices("and") {
            if i < start { continue; }
            if !is_word_char(part[..i].chars().next_back()) && !is_word_char(part[i + 3..].chars().next()) {
                out.push(part[start..i].trim().to_string()); start = i + 3;
            }
        }
        out.push(part[start..].trim().to_string());
    }
    out.retain(|a| !a.is_empty());
    out
}

/// The media session's one artist string (a local file's tag) as names, so the wheel joins them like Spotify's list:
/// "Yeat, Lil Uzi Vert" -> [Yeat, Lil Uzi Vert] ("Yeat & Lil Uzi Vert"), "A; B; C" -> "A, B & C". Left whole: a string
/// that already has "&" or the word "and" (already joined, or a name like "Earth, Wind & Fire"); a part starting with
/// "The " stays with the one before (Tyler, The Creator).
fn tag_artists(tag: &str) -> Vec<String> {
    let lower = tag.to_ascii_lowercase();
    if tag.contains('&') || split_artists(&lower.replace([',', ';'], " ")).len() > 1 { return vec![tag.to_string()]; }
    let mut out: Vec<String> = Vec::new();
    for part in tag.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        match out.last_mut() {
            Some(last) if part.get(..4).is_some_and(|w| w.eq_ignore_ascii_case("the ")) => { last.push_str(", "); last.push_str(part); }
            _ => out.push(part.to_string()),
        }
    }
    if out.is_empty() { vec![tag.to_string()] } else { out }
}

/// Appends the featured artists not credited yet. `whole_tag`: `artists` is the media session's one artist string (a
/// local file, whose bar has no artist links, or a song whose bar was not read yet), which can hold several names
/// ("Sheck Wes, Yeat"): its names count as credited too. Spotify's artist list (not `whole_tag`) is not split: an
/// artist with a comma in the name stays one artist.
fn add_features(artists: &mut Vec<String>, feats: Vec<String>, whole_tag: bool) {
    let mut known = artists.clone();
    if whole_tag { for a in artists.iter() { known.extend(split_artists(a)); } }
    for f in feats {
        if !known.iter().any(|a| a.eq_ignore_ascii_case(&f)) { known.push(f.clone()); artists.push(f); }
    }
}

/// "vamp city (with OsamaSon)" -> ("vamp city", [OsamaSon]); "x (feat. A & B)" -> ("x", [A, B]);
/// "x - feat. A" and "x feat. A" -> ("x", [A]).
pub fn split_features(title: &str) -> (String, Vec<String>) {
    let mut t = title.to_string();
    let mut feats = Vec::new();
    // (feat. X) / [ft X] / (with X) anywhere
    let mut search = 0;
    while search < t.len() {
        let b = t.as_bytes();
        let Some(open) = b[search..].iter().position(|&c| c == b'(' || c == b'[').map(|p| p + search) else { break };
        let Some(close) = b[open + 1..].iter().position(|&c| c == b')' || c == b']').map(|p| p + open + 1) else { break };
        if let Some(rest) = after_word(t[open + 1..close].trim_start(), &BRACKET_WORDS) {
            if !rest.is_empty() {
                feats.extend(split_artists(rest));
                let mut start = open;
                while start > 0 && t.as_bytes()[start - 1].is_ascii_whitespace() { start -= 1; }
                t.replace_range(start..close + 1, "");
                search = start;
                continue;
            }
        }
        search = open + 1;
    }
    // trailing " - feat. X" / " feat. X" / " ft. X": at the start of each whitespace run, leftmost first
    let b = t.as_bytes().to_vec();
    for i in 0..b.len() {
        if !b[i].is_ascii_whitespace() || (i > 0 && b[i - 1].is_ascii_whitespace()) { continue; }
        let rest = t[i..].trim_start();
        let hit = rest.strip_prefix('-')
            .filter(|r| r.starts_with(|c: char| c.is_ascii_whitespace()))
            .and_then(|r| after_word(r.trim_start(), &DASH_WORDS))
            .or_else(|| after_word(rest, &PLAIN_WORDS));
        if let Some(who) = hit {
            if !who.is_empty() { feats.extend(split_artists(who)); t.truncate(i); break; }
        }
    }
    let t = t.trim().to_string();
    (if t.is_empty() { title.to_string() } else { t }, feats)
}

/// `key = true` / `key = false` (any spacing and case, `#` comments) in minuo_radio.toml; None = not set.
fn toml_bool(toml: &str, key: &str) -> Option<bool> {
    match toml_value(toml, key)?.as_str() { "true" => Some(true), "false" => Some(false), _ => None }
}

/// A number setting (`local_files_lufs = -14`); last line wins.
fn toml_num(toml: &str, key: &str) -> Option<f64> {
    toml_value(toml, key)?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The value of `key = value` (comments and whitespace dropped, lowercase; the last line with the key wins).
fn toml_value(toml: &str, key: &str) -> Option<String> {
    toml.lines().rev().find_map(|l| {
        let l: String = l.split('#').next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        l.strip_prefix(&format!("{}=", key.to_ascii_lowercase())).map(str::to_string)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn apple_continuous_is_default_and_requires_verified_silence() {
        assert!(continuous_radio(""));
        assert!(!continuous_radio("[audio]\ncontinuous_radio = false"));
        let mut a = AppleState::Idle;
        let t = Instant::now();
        assert_eq!(a.observe(false, false, Status::Playing, true, t), AppleAction::None);
        assert_eq!(a.observe(true, true, Status::Playing, true, t), AppleAction::None);
        let off = a.observe(true, false, Status::Playing, true, t);
        assert_eq!(off.verified(true), AppleAction::Silence);
        assert_eq!(off.verified(false), AppleAction::Pause);
        assert_eq!(a.observe(true, false, Status::Playing, false, t), AppleAction::Pause);
    }

    #[test]
    fn apple_never_starts_a_paused_track_or_reverses_manual_pause() {
        let mut a = AppleState::Idle;
        let t = Instant::now();
        for (want, status) in [(true, Status::Paused), (true, Status::Playing), (true, Status::Paused),
                               (false, Status::Paused), (true, Status::Paused)] {
            assert_eq!(a.observe(true, want, status, false, t), AppleAction::None);
        }
        a = AppleState::Tuned;
        assert_eq!(a.observe(true, false, Status::Paused, true, t), AppleAction::None);
        assert_eq!(a.observe(true, true, Status::Paused, true, t), AppleAction::None);
    }

    #[test]
    fn apple_resume_requires_confirmed_pause_on_same_session_once() {
        let t = Instant::now();
        let mut a = AppleState::AwaitPause(t + Duration::from_secs(2));
        assert_eq!(a.observe(true, false, Status::Playing, false, t), AppleAction::None);
        assert_eq!(a.observe(true, false, Status::Paused, false, t), AppleAction::None);
        assert_eq!(a, AppleState::PausedByRadio);
        let mut replaced = a;
        assert_eq!(replaced.observe(false, true, Status::Paused, false, t), AppleAction::None);
        assert_eq!(a.observe(true, true, Status::Paused, false, t), AppleAction::Resume);
        assert_eq!(a.observe(true, true, Status::Paused, false, t), AppleAction::None);
        let mut expired = AppleState::AwaitPause(t);
        assert_eq!(expired.observe(true, true, Status::Paused, false, t + Duration::from_secs(3)), AppleAction::None);
        let mut interrupted = AppleState::PausedByRadio;
        assert_eq!(interrupted.observe(true, false, Status::Playing, false, t), AppleAction::None);
        assert_eq!(interrupted.observe(true, true, Status::Paused, false, t), AppleAction::None);
    }

    fn f(s: &str) -> (String, Vec<String>) { split_features(s) }
    fn v(a: &[&str]) -> Vec<String> { a.iter().map(|s| s.to_string()).collect() }
    #[test]
    fn artists_asked_fast_then_slowly_then_not() {
        let s = Duration::from_secs;
        assert_eq!(read_wait(s(0)), Some(READ_EVERY));
        assert_eq!(read_wait(Duration::from_millis(5999)), Some(READ_EVERY));
        assert_eq!(read_wait(s(6)), Some(READ_SLOW_EVERY)); // past 6 s: still asked (it used to stop here)
        assert_eq!(read_wait(s(119)), Some(READ_SLOW_EVERY));
        assert_eq!(read_wait(s(120)), None);
    }
    #[test]
    fn title_is_available_before_artist_enrichment() {
        let initial = song_text("New song (feat. Guest)", "Lead", None);
        assert_eq!(initial, ("New song".into(), "Lead & Guest".into()));
        let full = v(&["Lead", "Producer", "Guest"]);
        let enriched = song_text("New song (feat. Guest)", "Lead", Some(&full));
        assert_eq!(enriched, ("New song".into(), "Lead, Producer & Guest".into()));
        assert_eq!(initial.0, enriched.0);
        assert_eq!(song_text("Next song", "Next artist", None), ("Next song".into(), "Next artist".into()));
    }

    #[test]
    fn settings() {
        assert_eq!(toml_bool("", "pause_on_start"), None);
        assert_eq!(toml_bool("pause_on_start = false\n", "pause_on_start"), Some(false));
        assert_eq!(toml_bool("# radio\n  Pause_On_Start=TRUE  # yes\nauto_update = false", "pause_on_start"), Some(true));
        assert_eq!(toml_bool("# pause_on_start = false", "pause_on_start"), None);
        assert_eq!(toml_bool("pause_on_start = maybe", "pause_on_start"), None);
        assert_eq!(toml_bool("pause_on_start_x = false", "pause_on_start"), None);
        assert_eq!(toml_bool("pause_on_start = true\npause_on_start = false", "pause_on_start"), Some(false));
    }
    #[test]
    fn features() {
        assert_eq!(f("vamp city (with OsamaSon)"), ("vamp city".into(), v(&["OsamaSon"])));
        assert_eq!(f("x (feat. A & B)"), ("x".into(), v(&["A", "B"])));
        assert_eq!(f("FRANCHISE (feat. Young Thug & M.I.A.)"), ("FRANCHISE".into(), v(&["Young Thug", "M.I.A."])));
        assert_eq!(f("Dum, Dumb, and Dumber (with Young Thug & Future)"), ("Dum, Dumb, and Dumber".into(), v(&["Young Thug", "Future"])));
        assert_eq!(f("Song [ft. X, Y and Z]"), ("Song".into(), v(&["X", "Y", "Z"])));
        assert_eq!(f("Song - feat. X"), ("Song".into(), v(&["X"])));
        assert_eq!(f("Song - Feat X & Y"), ("Song".into(), v(&["X", "Y"])));
        assert_eq!(f("Song feat. X and Y"), ("Song".into(), v(&["X", "Y"])));
        assert_eq!(f("Song feat X"), ("Song feat X".into(), v(&[])));          // plain form needs the dot
        assert_eq!(f("Notfeat. X"), ("Notfeat. X".into(), v(&[])));
        assert_eq!(f("(with)"), ("(with)".into(), v(&[])));
        assert_eq!(f("Señorita (feat. Ñandú)"), ("Señorita".into(), v(&["Ñandú"])));
        assert_eq!(f("日本語 (feat. 名前) リミックス"), ("日本語 リミックス".into(), v(&["名前"])));
        assert_eq!(f("(feat. X)"), ("(feat. X)".into(), v(&["X"])));
        assert_eq!(f("Brandy (You're a Fine Girl)"), ("Brandy (You're a Fine Girl)".into(), v(&[])));
        assert_eq!(f("A (feat. Sand Man & Andy)"), ("A".into(), v(&["Sand Man", "Andy"])));
        assert_eq!(f("Remix (with X) - feat. Y"), ("Remix".into(), v(&["X", "Y"])));
        assert_eq!(f("Weird ( unclosed feat. X"), ("Weird ( unclosed".into(), v(&["X"])));
    }
    // one tick: (ms, player's radio on our station, on another station, game plays it) -> Spotify wanted (world_radios
    // off), as tick() does it: the credit stored and the tick time kept
    struct Ticks { at: u64, prev: u64 }
    impl Ticks {
        fn step(&mut self, ms: u64, by_radio: bool, other: bool, plays: bool) -> bool {
            self.at = own_credit(by_radio, other, plays, self.at, self.prev, ms);
            let own = own_alive(self.at, self.prev, ms);
            self.prev = ms;
            by_radio || game_counts(plays, own, false)
        }
    }
    #[test]
    fn own_radio_plays_until_the_game_stops_it() {
        let mut t = Ticks { at: 0, prev: 0 };
        assert!(!t.step(1_000, false, false, true)); // never on our station: a shop, another car
        assert!(t.step(10_000, true, false, true)); // in the car on our station
        // out of the car: radio flag still 1 but another station current (log 95789), then 0; the car plays on
        assert!(t.step(10_250, false, true, true));
        for ms in (10_500..=70_000).step_by(250) { assert!(t.step(ms, false, false, true)); } // last play seen at 70_000
        assert!(!t.step(70_250, false, false, false)); // the game stops it: Spotify only in GRACE
        assert!(t.step(70_000 + OWN_GAP_MS, false, false, true)); // plays again within GRACE: still the same radio
        assert!(!t.step(80_000, false, false, false));
        // the game plays it again 38 s later (a mission, log 96157): not the player's radio
        assert!(!t.step(118_000, false, false, true));
        assert!(!t.step(118_250, false, false, true)); // and plays going on don't make it one
        assert!(t.step(120_000, true, false, true)); // tuned to it again
        assert!(!t.step(120_250, false, false, false));
        assert!(!t.step(120_000 + OWN_GAP_MS + 1, false, false, true)); // just over the gap: not continued
    }
    #[test]
    fn wheel_passing_ours_does_not_keep_it() {
        let mut t = Ticks { at: 0, prev: 0 };
        assert!(t.step(1_000, true, false, true)); // on our station
        // tuned to another station; the wheel passes ours, the game keeps playing it: at most OWN_GAP_MS more
        for ms in (1_250..=1_000 + OWN_GAP_MS).step_by(250) { assert!(t.step(ms, false, true, true)); }
        assert!(!t.step(1_000 + OWN_GAP_MS + 250, false, true, true));
        assert!(!t.step(1_000 + OWN_GAP_MS + 500, false, false, true)); // and it is gone for good
        // never on ours, on another station: the wheel passing ours (log 78596) plays nothing
        let mut t = Ticks { at: 0, prev: 0 };
        assert!(!t.step(1_000, false, true, true));
    }
    #[test]
    fn a_held_up_tick_is_no_break() {
        let mut t = Ticks { at: 0, prev: 0 };
        assert!(t.step(1_000, true, false, true));
        assert!(t.step(1_250, false, false, true)); // out of the car, the car plays on
        assert!(t.step(9_250, false, false, true)); // the next tick 8 s later (Spotify held it up): still playing
        assert!(t.step(9_500, false, false, true));
        // but time looked at counts: played at 9_500, stopped, nothing for over GRACE, plays again: not continued
        assert!(!t.step(9_750, false, false, false));
        for ms in (10_000..=9_500 + OWN_GAP_MS).step_by(250) { assert!(!t.step(ms, false, false, false)); }
        assert!(!t.step(9_500 + OWN_GAP_MS + 250, false, false, true));
    }
    #[test]
    fn world_radios_count_any_play() {
        assert!(game_counts(true, false, true));
        assert!(!game_counts(false, true, true)); // nothing playing: nothing to count
        assert!(game_counts(true, true, false));
        assert!(!game_counts(true, false, false));
        assert!(!own_alive(0, 0, 1)); // never set
    }
    #[test]
    fn local_file_tags_joined_like_spotify() {
        let s = |artist: &str| song_text("Song", artist, None).1;
        assert_eq!(s("Yeat, Lil Uzi Vert"), "Yeat & Lil Uzi Vert");
        assert_eq!(s("A; B; C"), "A, B & C");
        assert_eq!(s(" A ,, B "), "A & B");
        assert_eq!(s("Yeat"), "Yeat");
        assert_eq!(s("Tyler, The Creator"), "Tyler, The Creator");
        assert_eq!(s("Tyler, The Creator, Kali Uchis"), "Tyler, The Creator & Kali Uchis");
        assert_eq!(s("Earth, Wind & Fire"), "Earth, Wind & Fire");
        assert_eq!(s("Peter, Paul and Mary"), "Peter, Paul and Mary");
        assert_eq!(s("Yeat, Andy"), "Yeat & Andy"); // "and" inside a word
        assert_eq!(s("Señor, Ñandú"), "Señor & Ñandú");
        // with a feature in the title: credited once (was "Sheck Wes, Yeat" + nothing; now joined)
        assert_eq!(song_text("Song (feat. Yeat)", "Sheck Wes, Yeat", None).1, "Sheck Wes & Yeat");
        assert_eq!(song_text("Song (feat. Future)", "Yeat, Lil Uzi Vert", None).1, "Yeat, Lil Uzi Vert & Future");
        // Spotify's own list is never split
        assert_eq!(song_text("Song", "x", Some(&v(&["Tyler, The Creator", "Yeat"]))).1, "Tyler, The Creator & Yeat");
    }
    #[test]
    fn credited_once() {
        let add = |a: &[&str], feats: &[&str], whole: bool| { let mut a = v(a); add_features(&mut a, v(feats), whole); a };
        // a local file: the media session's tag already names them (was "Sheck Wes, Yeat, Sheck Wes & Yeat")
        assert_eq!(add(&["Sheck Wes, Yeat"], &["Sheck Wes", "Yeat"], true), v(&["Sheck Wes, Yeat"]));
        assert_eq!(add(&["Sheck Wes & yeat"], &["Yeat", "Travis Scott"], true), v(&["Sheck Wes & yeat", "Travis Scott"]));
        // Spotify's list: whole names only, each feature once
        assert_eq!(add(&["Tyler, The Creator"], &["Tyler", "Kali Uchis", "Kali Uchis"], false), v(&["Tyler, The Creator", "Tyler", "Kali Uchis"]));
        assert_eq!(add(&["Yeat", "Lyfestyle Corporation"], &["yeat"], false), v(&["Yeat", "Lyfestyle Corporation"]));
    }
    #[test]
    fn apple_music_smtc_artist_album_cleanup() {
        assert_eq!(
            clean_apple_music_metadata("The Weeknd \u{2014} After Hours", ""),
            ("The Weeknd".into(), "After Hours".into())
        );
        assert_eq!(
            clean_apple_music_metadata("The Weeknd \u{2014} After Hours", "After Hours"),
            ("The Weeknd".into(), "After Hours".into())
        );
        assert_eq!(
            clean_apple_music_metadata("Drake & 21 Savage \u{2014} Her Loss", ""),
            ("Drake & 21 Savage".into(), "Her Loss".into())
        );
        assert_eq!(
            clean_apple_music_metadata("Daft Punk", "Discovery"),
            ("Daft Punk".into(), "Discovery".into())
        );
    }

    #[test]
    fn pause_on_game_pause_state_transitions() {
        assert_eq!(game_pause_cmd(false, true, true, true, true, false, false), GamePauseCmd::None);
        assert_eq!(game_pause_cmd(true, true, true, true, true, false, false), GamePauseCmd::Pause);
        // Already paused for game pause -> None
        assert_eq!(game_pause_cmd(true, true, true, false, true, false, true), GamePauseCmd::None);
        // User unpaused game while still tuned -> Resume
        assert_eq!(game_pause_cmd(true, false, true, false, true, false, true), GamePauseCmd::Resume);
        // User had manually paused before opening Pause Menu -> never auto-resumes
        assert_eq!(game_pause_cmd(true, true, true, false, false, true, false), GamePauseCmd::None);
        assert_eq!(game_pause_cmd(true, false, true, false, false, true, true), GamePauseCmd::None);
        // Player left station while paused -> never resumes
        assert_eq!(game_pause_cmd(true, false, false, false, true, false, true), GamePauseCmd::None);
    }

    #[test]
    fn volume_bar_and_toml_persistence() {
        assert_eq!(format_volume_bar(0.0), "[░░░░░░░░░░] 0%");
        assert_eq!(format_volume_bar(0.5), "[███░░░░░░░] 50%");
        assert_eq!(format_volume_bar(1.0), "[█████░░░░░] 100%");
        assert_eq!(format_volume_bar(1.6), "[████████░░] 160%");
        assert_eq!(format_volume_bar(2.0), "[██████████] 200%");
        assert_eq!(format_volume_label("Apple Music", 1.0), "Apple Music  [█████░░░░░] 100%");

        let base = "[audio]\nstation_volume = 1.00 # makeup\nbass_boost_db = 2.5\n";
        let upd = upsert_toml_audio_key(base, "station_volume", "1.40");
        assert!(upd.contains("station_volume = 1.40    # makeup"));
        assert!(upd.contains("bass_boost_db = 2.5"));

        let no_key = "player = \"auto\"\n\n[audio]\n# eq\nbass_boost_db = 2.5\n";
        let ins = upsert_toml_audio_key(no_key, "station_volume", "1.20");
        assert!(ins.contains("[audio]\n# eq\nstation_volume = 1.20\nbass_boost_db = 2.5"));

        let empty_ins = upsert_toml_audio_key("", "station_volume", "0.90");
        assert_eq!(empty_ins, "[audio]\nstation_volume = 0.90\n");
    }
}

#[cfg(test)]
mod apple_identity {
    use super::*;
    #[test]
    #[ignore = "requires an existing Apple Music media session"]
    fn stable_session() -> windows::core::Result<()> {
        let manager = Manager::RequestAsync()?.join()?;
        let find = || -> windows::core::Result<Session> {
            let all = manager.GetSessions()?;
            for i in 0..all.Size()? {
                let s = all.GetAt(i)?;
                if Player::AppleMusic.matches_aumid(&s.SourceAppUserModelId()?.to_string()) { return Ok(s); }
            }
            panic!("No Apple Music session");
        };
        let first = find()?;
        let props = first.TryGetMediaPropertiesAsync()?.join()?;
        let (artist, album) = clean_apple_music_metadata(&props.Artist()?.to_string(), &props.AlbumTitle()?.to_string());
        println!("title={} artist={} album_after_cleanup={}", !props.Title()?.is_empty(), !artist.is_empty(), !album.is_empty());
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(100));
            assert!(find()? == first, "Windows supplied a new session identity");
        }
        Ok(())
    }
}
