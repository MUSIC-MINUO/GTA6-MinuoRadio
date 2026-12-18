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

//! Client-free playback: pulls songs from a public NetEase chart, decodes each stream in-process and pushes the PCM
//! into the station's injection path in real time, so the station plays with no desktop client, no login and nothing
//! installed besides the game.
//!
//! `source = "stream"` in `minuo_radio.toml` selects this path; `client` (the default) keeps the capture of a
//! playing desktop client. Everything after the audio source (game radio bus, volume, distance falloff, dance tempo)
//! is the same code either way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::netstream::{self, Decoder, FRAME, RATE};

/// The game is playing our station right now (set every tick by link.rs).
pub static WANT: AtomicBool = AtomicBool::new(false);
/// The stream is feeding the game (link.rs uses it instead of the capture's readiness).
pub static READY: AtomicBool = AtomicBool::new(false);
/// Bumped by the controls (pad/keyboard) to move to the next track.
pub static SKIP: AtomicUsize = AtomicUsize::new(0);
/// Bumped by the controls to step one track back (the previous one is still in the cache, so it starts at once).
pub static BACK: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// What is playing, for the station text.
static NOW: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

pub fn now() -> (String, String) {
    NOW.lock().map(|g| g.clone()).unwrap_or_default()
}

fn config() -> String {
    std::fs::read_to_string(crate::our_dir().join("minuo_radio.toml")).unwrap_or_default()
}

/// Is the client-free NetEase branch the configured audio source? (Read once: link.rs asks on every tick.)
pub fn enabled() -> bool { crate::player::source_is_stream() && matches!(stream_kind(), StreamKind::NetEase) }

/// Which client-free branch the stream source takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StreamKind { NetEase, Local }

/// `stream_mode` in the toml: `auto` (default, split by region), `netease` (force the NetEase chart),
/// `local` (force the on-disk music library).
pub fn stream_kind() -> StreamKind {
    static KIND: OnceLock<StreamKind> = OnceLock::new();
    *KIND.get_or_init(|| {
        match crate::player::toml_string(&config(), "stream_mode").as_deref().unwrap_or("auto") {
            "netease" => StreamKind::NetEase,
            "local" => StreamKind::Local,
            _ => if crate::region::is_cn() { StreamKind::NetEase } else { StreamKind::Local },
        }
    })
}

/// Playlist (chart) to play from; 3778678 is 热歌榜.
fn playlist_id() -> u64 {
    crate::player::toml_string(&config(), "stream_playlist")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(3778678)
}

/// Which account collection to play when logged in: `daily` (每日推荐), `fm` (私人FM) or `playlist`.
fn account_source() -> String {
    crate::player::toml_string(&config(), "account_source")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "daily".to_string())
}

fn account_playlist() -> u64 {
    crate::player::toml_string(&config(), "account_playlist")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// A batch of songs: the account's own collection when logged in, else the public chart.
fn next_batch(chart_id: u64) -> Result<Vec<netstream::Track>, String> {
    if crate::account::session().is_some() {
        let src = account_source();
        match crate::account::tracks(&src, account_playlist()) {
            Ok(t) => {
                crate::log(&format!("stream: {src} gave {} songs", t.len()));
                return Ok(t);
            }
            Err(e) => crate::log(&format!("stream: account source {src}: {e}; falling back to the public chart")),
        }
    }
    netstream::playlist(chart_id)
}

/// Start the stream thread. Safe to call when it already runs (no-op), and again after [`stop`] (auto mode can
/// switch the source back and forth while the game is running).
pub fn start() {
    let mut t = match THREAD.lock() { Ok(t) => t, Err(_) => return };
    if t.as_ref().is_some_and(|h| !h.is_finished()) { return; }
    STOP.store(false, Ordering::SeqCst);
    match std::thread::Builder::new().name("vi-stream".into()).spawn(run) {
        Ok(h) => *t = Some(h),
        Err(e) => crate::log(&format!("stream: thread spawn failed: {e}")),
    }
}

pub fn stop() -> bool {
    STOP.store(true, Ordering::SeqCst);
    let h = THREAD.lock().ok().and_then(|mut t| t.take());
    match h {
        Some(h) => h.join().is_ok(),
        None => true,
    }
}

pub fn running() -> bool { THREAD.try_lock().map(|t| t.is_some()).unwrap_or(true) }

fn sleep_ms(ms: u64) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(ms) {
        if STOP.load(Ordering::SeqCst) { return; }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Where covers are parked: their own folder, so the audio prune never counts them as a buffered song.
fn cover_dir() -> std::path::PathBuf { crate::our_dir().join("minuo_radio_cache").join("cover") }

/// Target integrated loudness (LUFS) for streamed songs: the game's own radio stations land around here.
/// `stream_target_lufs` in the toml (-14; range -20..-6).
fn target_lufs() -> f64 {
    crate::player::toml_string(&config(), "stream_target_lufs")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && (-20.0..=-6.0).contains(v))
        .unwrap_or(-14.0)
}

/// A fixed trim (dB) added on top of the measured gain, `stream_gain_db` (default 0; a user's own fine tune).
fn trim_db() -> f64 {
    crate::player::toml_string(&config(), "stream_gain_db")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && (-30.0..=6.0).contains(v))
        .unwrap_or(0.0)
}

/// Per-song measured integrated loudness (LUFS), song id -> LUFS, kept for this run.
static LUFS: OnceLock<Mutex<HashMap<u64, f64>>> = OnceLock::new();

fn lufs_lock() -> &'static Mutex<HashMap<u64, f64>> { LUFS.get_or_init(|| Mutex::new(HashMap::new())) }

fn cached_lufs(id: u64) -> Option<f64> {
    lufs_lock().lock().ok().and_then(|g| g.get(&id).copied())
}

fn remember_lufs(id: u64, v: f64) {
    if let Ok(mut g) = lufs_lock().lock() { g.insert(id, v); }
}

/// Measure a buffered song's integrated loudness from its decoded PCM (BS.1770-4, the same meter as files.rs).
fn measure_buffered(path: &std::path::Path) -> Option<f64> {
    let p = path.to_string_lossy().into_owned();
    let (lufs, _secs) = unsafe { crate::files::measure_path(&p) }.ok()?;
    Some(lufs)
}

/// Safe dB window for the measured gain: quiet masters can be raised a little, loud ones cut hard; the car bus
/// limiter (dsp.rs) covers the top end.
const GAIN_MIN_DB: f64 = -18.0;
const GAIN_MAX_DB: f64 = 6.0;
/// Fallback cut for a song that can't be measured (live-arriving stream, decoder refused): keep it from riding
/// over the game's music rather than leaving it at full level.
const FALLBACK_CUT_DB: f64 = -9.0;

/// Gain for one song: bring its measured loudness up to the target LUFS, then apply the user trim. Returns the
/// PCM multiplier, the applied dB, and the measured LUFS (None = fell back to the fixed cut).
fn song_gain(id: u64, path: Option<&std::path::Path>) -> (f32, f64, Option<f64>) {
    let trim = trim_db();
    let measured = cached_lufs(id).or_else(|| path.and_then(measure_buffered));
    match measured {
        Some(lufs) => {
            let db = (target_lufs() - lufs + trim).clamp(GAIN_MIN_DB, GAIN_MAX_DB);
            (10f32.powf((db as f32) / 20.0), db, Some(lufs))
        }
        None => {
            let db = (FALLBACK_CUT_DB + trim).clamp(-30.0, 6.0);
            (10f32.powf((db as f32) / 20.0), db, None)
        }
    }
}

/// The song as a file on disk: an existing buffer, or a fresh download. The buffer is what makes the next switch
/// instant and keeps the decode off the network.
fn buffered(track: &netstream::Track) -> Result<std::path::PathBuf, String> {
    if let Some(p) = cached(track.id) { return Ok(p); }
    let song = netstream::resolve_with(track.id, &crate::account::cookie())?;
    let path = cache_dir().join(format!("{}.audio", track.id));
    crate::log(&format!("stream: buffering {} - {} first ({} kbps, {} s)",
        track.name, track.artist, song.kbps, song.secs));
    let started = Instant::now();
    let bytes = netstream::download(&song.url, &crate::account::cookie(), &path)?;
    crate::log(&format!("stream: buffered {} - {} ({bytes} bytes, {:.1}s)",
        track.name, track.artist, started.elapsed().as_secs_f32()));
    prune_cache();
    Ok(path)
}

/// The song asked for last; a slower download for an older song must not paint over the current one.
static COVER_FOR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The song the station is on (0: nothing yet), so a login that lands mid-song knows what to paint.
static CURRENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Puts the current song's cover back on the wheel, or clears it when nothing is playing. Called when a login lands,
/// because until then the wheel belongs to the login QR.
pub fn cover_after_login() {
    let id = CURRENT.load(Ordering::SeqCst);
    // drop the QR at once: the cover thread is async and can fail to fetch art, in which case the wheel must fall back
    // to the station icon rather than keep the old QR picture on.
    crate::icon::show_art(None);
    COVER_SHOWN.store(false, Ordering::SeqCst);
    if enabled() && id != 0 {
        crate::log(&format!("stream: login landed mid-song, the cover of {id} replaces the QR"));
        show_cover(id);
    } else {
        crate::log("stream: login landed with no song on, the wheel goes back to the station icon");
    }
}

/// The song's cover on station icon (the wheel), fetched and decoded off the audio thread.
///
/// The icon is 256 px and the CDN will hand out a 256 px rendition, so a whole cover here is ~15 KB: no disk
/// round-trip is needed, but the decoded pixels are kept so replaying a song repaints instantly.
fn show_cover(id: u64) {
    // logged out, the wheel carries the login QR: covers start once the cookie is in
    if id == 0 || !crate::account::logged_in() { return; }
    COVER_FOR.store(id, Ordering::SeqCst);
    std::thread::Builder::new().name("vi-cover".into()).spawn(move || {
        let file = cover_dir().join(format!("{id}.rgba"));
        let pixels = match std::fs::read(&file) {
            Ok(px) if px.len() == crate::icon::PIXELS => Some(px),
            _ => {
                let Some(bytes) = cover_bytes(id) else {
                    crate::log(&format!("stream: no cover for {id}: the song detail or the CDN came back empty"));
                    return;
                };
                let Some(px) = crate::art::decode_picture(&bytes, true) else {
                    crate::log(&format!("stream: cover of {id} is not a usable picture"));
                    return;
                };
                let _ = std::fs::create_dir_all(cover_dir());
                let _ = std::fs::write(&file, &px);
                prune_covers();
                Some(px)
            }
        };
        let Some(px) = pixels else { return };
        // a skip (or three) may have happened while this was in flight
        if COVER_FOR.load(Ordering::SeqCst) != id { return; }
        COVER_SHOWN.store(true, Ordering::SeqCst);
        crate::icon::show_art(Some((cover_hash(&px), px)));
        crate::log(&format!("stream: cover for {id} is on the wheel"));
    }).ok();
}

/// The 256 px square rendition of a song's cover, straight from the CDN (`param` resizes server-side).
fn cover_bytes(id: u64) -> Option<Vec<u8>> {
    let path = format!("/api/song/detail?ids=%5B{id}%5D");
    let r = unsafe {
        netstream::http_req("GET", "music.163.com", &path, "application/json", &crate::account::cookie(), None, 1 << 20)
    }.ok()?;
    let v: serde_json::Value = serde_json::from_slice(&r.body).ok()?;
    let song = &v["songs"][0];
    // `album` on today's endpoint, `al` on the older shape
    let url = ["album", "al"].iter()
        .find_map(|k| song[*k]["picUrl"].as_str())
        .unwrap_or_default();
    if url.is_empty() { return None; }
    let url = format!("{url}?param=256y256");
    // the CDN is on plain http (m70x.music.126.net) and needs no cookie
    let reply = unsafe { netstream::get_url(&url, "", 1 << 20) }.ok()?;
    if reply.status != 200 || reply.body.len() < 512 { return None; }
    Some(reply.body)
}

fn cover_hash(px: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in px.chunks_exact(16) { for &b in &c[..3] { h = (h ^ b as u64).wrapping_mul(0x100000001b3); } }
    h
}

/// Did we paint a cover? (So leaving the station clears it exactly once.)
static COVER_SHOWN: AtomicBool = AtomicBool::new(false);

/// Back to the station's own icon (no song, or the station was left).
fn clear_cover() {
    COVER_FOR.store(0, Ordering::SeqCst);
    // logged out the QR is on the wheel and must stay there
    if !crate::account::logged_in() { COVER_SHOWN.store(false, Ordering::SeqCst); return; }
    if !COVER_SHOWN.swap(false, Ordering::SeqCst) { return; }
    crate::icon::show_art(None);
}

/// Keeps the newest few dozen decoded covers (256 KB each) and drops the rest.
fn prune_covers() {
    const KEEP: usize = 40;
    let Ok(rd) = std::fs::read_dir(cover_dir()) else { return };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd.flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(KEEP) { let _ = std::fs::remove_file(p); }
}

/// Where buffered songs live: a folder next to the .asi, so a launcher install keeps them with the mod.
fn cache_dir() -> std::path::PathBuf { crate::our_dir().join("minuo_radio_cache") }

/// The buffered copy of a song, if it is already down.
fn cached(track: u64) -> Option<std::path::PathBuf> {
    let dir = cache_dir();
    let name = format!("{track}.audio");
    let p = dir.join(&name);
    if p.is_file() { return Some(p); }
    // a differently-cut copy of the same song (other bitrate) is just as good
    let prefix = format!("{track}");
    std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&prefix) && !n.ends_with(".part"))
    })
}

/// Which song is being downloaded right now (0 = none), so two prefetches never overlap.
static FETCHING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Downloads `track` in the background so the switch to it is instant. Leaves at most `KEEP` files behind.
fn prefetch(track: &netstream::Track) {
    if !prefetch_on() || track.id == 0 { return; }
    if cached(track.id).is_some() { return; }
    if FETCHING.swap(track.id, Ordering::SeqCst) != 0 { return; }
    let t = track.clone();
    std::thread::Builder::new().name("vi-prefetch".into()).spawn(move || {
        let started = Instant::now();
        let path = cache_dir().join(format!("{}.audio", t.id));
        let r = (|| -> Result<u64, String> {
            let song = netstream::resolve_with(t.id, &crate::account::cookie())?;
            netstream::download(&song.url, &crate::account::cookie(), &path)
        })();
        FETCHING.store(0, Ordering::SeqCst);
        match r {
            Ok(bytes) => {
                // measure ahead of the switch, so the song starts at its own target level with no decode on the switch
                if let Some(lufs) = measure_buffered(&path) { remember_lufs(t.id, lufs); }
                crate::log(&format!("stream: buffered {} - {} ({bytes} bytes, {:.1}s) for the next switch",
                    t.name, t.artist, started.elapsed().as_secs_f32()));
            }
            Err(e) => crate::log(&format!("stream: buffering {} - {}: {e}", t.name, t.artist)),
        }
        prune_cache();
    }).ok();
}

/// Keeps the newest `KEEP` buffered songs and deletes the rest (plus any abandoned `.part`).
fn prune_cache() {
    const KEEP: usize = 6;
    let dir = cache_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf, u64)> = rd.flatten().filter_map(|e| {
        let p = e.path();
        let size = e.metadata().ok()?.len();
        if p.extension().and_then(|x| x.to_str()) == Some("part") {
            // only abandoned ones: a download in flight is also a .part
            let old = e.metadata().ok().and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() > 600);
            if old { let _ = std::fs::remove_file(&p); }
            return None;
        }
        Some((e.metadata().ok()?.modified().ok()?, p, size))
    }).collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p, _) in files.into_iter().skip(KEEP) { let _ = std::fs::remove_file(p); }
}

fn prefetch_on() -> bool {
    crate::player::toml_string(&config(), "prefetch").map(|s| s.trim() != "false").unwrap_or(true)
}

/// A cheap random index for the `=` / controller random skip: no dependency, just an LCG seeded from the clock
/// once, returning a different slot than the song already on whenever there is more than one to choose from.
fn random_index(len: usize, avoid: usize) -> usize {
    if len <= 1 { return 0; }
    static SEED: AtomicU64 = AtomicU64::new(0);
    let mut s = SEED.load(Ordering::Relaxed);
    if s == 0 {
        s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64).unwrap_or(0x9E37_79B9_7F4A_7C15) | 1;
    }
    s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    SEED.store(s, Ordering::Relaxed);
    let mut i = (s >> 33) as usize % len;
    if i == avoid { i = (i + 1) % len; }
    i
}

fn run() {
    let mut dsp = crate::beat::Dsp::new();
    let pl = playlist_id();
    let mut chart: Vec<netstream::Track> = Vec::new();
    let mut idx = 0usize;                                   // the song to play next
    let mut skip_at = SKIP.load(Ordering::SeqCst);
    let mut back_at = BACK.load(Ordering::SeqCst);
    let mut song_shown = false;                             // our title/artist are in the wheel's text buffers
    // Tracks this session that came back with no stream URL (VIP / region-locked): do not keep re-picking them.
    let mut dead: Vec<u64> = Vec::new();
    crate::log(&format!("stream: source is the client-free stream (chart {pl})"));
    while !STOP.load(Ordering::SeqCst) {
        if !WANT.load(Ordering::SeqCst) {
            READY.store(false, Ordering::SeqCst);
            clear_cover();
            // back to the station name alone, so a re-tune does not show the song it left on
            if song_shown { unsafe { crate::songs::set_song(station_label(), ""); } song_shown = false; }
            sleep_ms(100);
            continue;
        }
        if chart.is_empty() {
            match next_batch(pl) {
                Ok(t) => {
                    crate::log(&format!("stream: {} tracks to play", t.len()));
                    chart = t;
                    dead.clear();
                    idx = 0;
                    skip_at = SKIP.load(Ordering::SeqCst);
                    back_at = BACK.load(Ordering::SeqCst);
                }
                Err(e) => {
                    crate::log(&format!("stream: no tracks: {e}"));
                    sleep_ms(3000);
                    continue;
                }
            }
        }
        let n = chart.len();
        // `=` / the controller's random buttons: jump somewhere else in the list, never to the song already on
        if SKIP.load(Ordering::SeqCst) != skip_at {
            skip_at = SKIP.load(Ordering::SeqCst);
            idx = random_index(n, idx);
            crate::log(&format!("stream: random track {}/{}", idx + 1, n));
        } else if BACK.load(Ordering::SeqCst) != back_at {
            // `[` / the controller's previous button: one song back, still in the cache so it starts at once
            back_at = BACK.load(Ordering::SeqCst);
            idx = idx.saturating_sub(1);
            crate::log(&format!("stream: back to track {}/{}", idx + 1, n));
        }
        // skip over tracks this session already proved unavailable
        for _ in 0..n {
            if !dead.contains(&chart[idx].id) { break; }
            idx = (idx + 1) % n;
        }
        let track = chart[idx].clone();
        // the wheel's song line: title above, artist below, exactly what the client path feeds it (songs::set_song
        // bumps the game's generation, so the next frame re-reads both). Stream mode used to leave this blank.
        // `ready()`: songs::install runs after this thread starts, a title written before it goes nowhere.
        if crate::songs::ready() {
            unsafe { crate::songs::set_song(&track.name, &track.artist); }
            song_shown = true;
        }
        // the next song goes down while this one plays, so the switch has nothing to wait for
        prefetch(&chart[(idx + 1) % n].clone());
        match play_one(&track, &mut dsp) {
            Ok(()) => {}
            Err(e) => {
                READY.store(false, Ordering::SeqCst);
                crate::log(&format!("stream: {} - {}: {e}", track.name, track.artist));
                if !dead.contains(&track.id) { dead.push(track.id); }
                // the whole batch turned out unavailable (anonymous VIP/region lock): pull a fresh chart instead of
                // walking a dead list.
                if dead.len() >= n {
                    crate::log("stream: every track in this batch has no stream URL; refreshing the chart");
                    chart.clear();
                    dead.clear();
                }
                sleep_ms(1000);
            }
        }
        // no fresh skip/back arrived while it played: walk on in list order (a back would otherwise be undone here)
        if SKIP.load(Ordering::SeqCst) == skip_at && BACK.load(Ordering::SeqCst) == back_at {
            idx = (idx + 1) % n;
        }
    }
    READY.store(false, Ordering::SeqCst);
    clear_cover();
    unsafe { crate::songs::set_song(station_label(), ""); }
    crate::log("stream: thread stopped");
}

/// The station name the wheel shows (the same string `setup::set_name` wrote at startup).
fn station_label() -> &'static str { crate::player::Player::Netease.display_name() }

/// Play one track into the station until it ends, the station is left or a skip is asked for.
fn play_one(track: &netstream::Track, dsp: &mut crate::beat::Dsp) -> Result<(), String> {
    // The file on disk is what makes the switch instant; only when the download fails do we decode the stream as it
    // arrives. The measured gain is computed from that file when we have one.
    let mut dec;
    let path: Option<std::path::PathBuf>;
    match buffered(track) {
        Ok(p) => { path = Some(p.clone()); dec = Decoder::open_path(&p)?; }
        Err(e) => {
            crate::log(&format!("stream: {} - {} buffering failed ({e}), streaming it as it arrives", track.name, track.artist));
            let song = netstream::resolve_with(track.id, &crate::account::cookie())?;
            crate::log(&format!("stream: playing {} - {} ({} kbps, {} s)", track.name, track.artist, song.kbps, song.secs));
            path = None;
            dec = Decoder::open(&song.url)?
        }
    };
    let (gain, db, lufs) = song_gain(track.id, path.as_deref());
    if let Some(l) = lufs { remember_lufs(track.id, l); }
    match lufs {
        Some(l) => crate::log(&format!("stream: playing {} - {} at {:+.1} dB ({:.1} LUFS, target {:.1})",
            track.name, track.artist, db, l, target_lufs())),
        None => crate::log(&format!("stream: playing {} - {} at {:+.1} dB (unmeasured fallback cut)",
            track.name, track.artist, db)),
    }
    if let Ok(mut g) = NOW.lock() { *g = (track.name.clone(), track.artist.clone()); }
    CURRENT.store(track.id, Ordering::SeqCst);
    // the song's cover on the wheel, fetched on its own thread so the first sample is not held up
    show_cover(track.id);
    let skip_at = SKIP.load(Ordering::SeqCst);
    let back_at = BACK.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let mut frames_out: u64 = 0;
    let mut stereo: Vec<f32> = Vec::with_capacity(4096);
    let mut mono: Vec<f32> = Vec::with_capacity(2048);
    READY.store(true, Ordering::SeqCst);
    while WANT.load(Ordering::SeqCst) && !STOP.load(Ordering::SeqCst) {
        if SKIP.load(Ordering::SeqCst) != skip_at {
            crate::log("stream: skip");
            break;
        }
        // `[`: the run loop moves the cursor back, this song just has to stop now
        if BACK.load(Ordering::SeqCst) != back_at { break; }
        let Some(block) = dec.next_pcm() else { break };
        // 1024 frames (21 ms) at a time: the injection ring is small, feeding it a whole decode block at once would
        // run ahead of the game's mixer
        for chunk in block.chunks(FRAME * 1024) {
            let frames = chunk.len() / FRAME;
            if frames == 0 { break; }
            stereo.clear();
            for f in chunk.chunks_exact(FRAME) {
                stereo.push(i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0 * gain);
                stereo.push(i16::from_le_bytes([f[2], f[3]]) as f32 / 32768.0 * gain);
            }
            mono.clear();
            mono.extend(stereo.chunks_exact(2).map(|c| (c[0] + c[1]) * 0.5));
            let t = crate::beat::now_s();
            crate::inject::push(Some(&stereo), frames, t, false);
            dsp.push(&mono, t, false);
            frames_out += frames as u64;
            let target = Duration::from_secs_f64(frames_out as f64 / RATE as f64);
            let elapsed = t0.elapsed();
            if target > elapsed {
                std::thread::sleep((target - elapsed).min(Duration::from_millis(60)));
            }
            if !WANT.load(Ordering::SeqCst) || STOP.load(Ordering::SeqCst) { return Ok(()); }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_keys_are_read_from_the_toml_shape() {
        // the same key/value reader the rest of the mod uses
        assert_eq!(crate::player::toml_string("source = \"stream\"", "source").as_deref(), Some("stream"));
        assert_eq!(crate::player::toml_string("stream_playlist = 3778678", "stream_playlist").as_deref(), Some("3778678"));
        assert_eq!(crate::player::toml_string("# source = stream", "source"), None);
    }

    #[test]
    #[ignore]
    fn live_cover_decodes_to_a_256_square() {
        // network + the WinRT decoder: the exact two steps the wheel goes through
        let bytes = cover_bytes(3420856362).expect("cover bytes");
        println!("cover: {} bytes, leading {:02X?}", bytes.len(), &bytes[..4.min(bytes.len())]);
        let px = crate::art::decode_picture(&bytes, true).expect("decode");
        assert_eq!(px.len(), crate::icon::PIXELS);
        assert!(px.chunks_exact(4).all(|p| p[3] == 255), "covers are opaque");
        let distinct: std::collections::HashSet<[u8; 3]> = px.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect();
        println!("{} distinct colours", distinct.len());
        assert!(distinct.len() > 50, "looks like a blank square");
    }
}
