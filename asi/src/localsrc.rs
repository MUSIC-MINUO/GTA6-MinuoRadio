// ─────────────────────────────────────────────────────────────────────────────
// MinuoRadio · GTA VI 车载电台 · 全音乐平台版（minuo_radio.asi）
//
// 本项目是「VI Radio / Apple Music 电台」的全音乐平台改造版，
// 由 MINUØ 与豆包（Doubao）共同完成：
//   · 原作：VI-Radio-Apple-Music（MIT）© Emerydomic，其上游是 c4k3ss 的
//     GTA-VI-Spotify-Radio；本站台克隆、轮盘行、注入式混音等底层思路都来自他们。
//   · 全平台音乐接入（网易云 / QQ音乐 / 酷狗 / 酷我 / Spotify / Apple Music / 任意 SMTC 播放器 / 本机音乐库）、游戏内扫码登录、专辑封面、免客户端流播放、预取缓冲、
//     音量对齐，以及中文站名适配、防崩校验等，由 MINUØ 与豆包
//     一起移植、实现、调试。
//
// 用得开心的话，欢迎去网易云音乐搜音乐人「MINUØ」听一听、点个关注——
// 这是对作者最直接的支持。
// ─────────────────────────────────────────────────────────────────────────────

//! Local music-library branch (the other client-free source, for non-Chinese locales). Recursively scans the
//! system Music folder (the real Known Folder, not `%USERPROFILE%\Music` hard-coded), decodes the on-disk audio
//! in-process and feeds the game's own radio bus. This branch does not touch the network, does not show a login QR
//! code and does not start the NetEase account thread: whatever songs the user keeps in the library are what plays.
//!
//! Metadata comes from each file's own tags (ID3v2 / FLAC / MP4, see [`crate::tags`]), falling back to the file
//! name (`Artist - Title`). The wheel icon shows the file's embedded cover, else `cover.jpg` / `folder.jpg` next to
//! it, else the plain station icon.
//!
//! Robustness: a file the decoder refuses goes on a per-session `dead` list and is never picked again (the list is
//! not rebuilt because of it, so a broken file cannot spin the loop); the folder walk has a depth limit, skips
//! hidden / system / junction (reparse point) entries and caps the number of files; the library is rescanned
//! every few minutes or after a full round so newly added songs show up.
//!
//! Loudness: the current song is measured synchronously if nothing is cached yet, and the next song is measured in
//! the background so starting it never waits for the analyser.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::netstream::{Decoder, FRAME, RATE};

/// On while the station tunes our way and this branch is the active source.
pub static WANT: AtomicBool = AtomicBool::new(false);
pub static READY: AtomicBool = AtomicBool::new(false);
pub static SKIP: AtomicUsize = AtomicUsize::new(0);
pub static BACK: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// The song on the wheel last, for the station text.
static NOW: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

pub fn now() -> (String, String) {
    NOW.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Is this branch the configured source? `source` resolved to the stream branch and the stream kind is Local
/// (non-Chinese locale by default; `stream_mode = "local"` forces it).
pub fn enabled() -> bool {
    crate::player::source_is_stream() && matches!(crate::streamsrc::stream_kind(), crate::streamsrc::StreamKind::Local)
}

fn config() -> String {
    std::fs::read_to_string(crate::our_dir().join("minuo_radio.toml")).unwrap_or_default()
}

/// Start the local thread. Safe to call when it already runs (no-op), and again after [`stop`] (auto mode can
/// switch the source back and forth while the game is running).
pub fn start() {
    let mut t = match THREAD.lock() { Ok(t) => t, Err(_) => return };
    if t.as_ref().is_some_and(|h| !h.is_finished()) { return; }
    STOP.store(false, Ordering::SeqCst);
    match std::thread::Builder::new().name("vi-local".into()).spawn(run) {
        Ok(h) => *t = Some(h),
        Err(e) => crate::log(&format!("local: thread spawn failed: {e}")),
    }
}

pub fn stop() -> bool {
    STOP.store(true, Ordering::SeqCst);
    let h = THREAD.lock().ok().and_then(|mut t| t.take());
    clear_cover();
    match h {
        Some(h) => h.join().is_ok(),
        None => true,
    }
}

fn sleep_ms(ms: u64) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(ms) {
        if STOP.load(Ordering::SeqCst) { return; }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Audio extensions the local decoder (Media Foundation) can open. No `ape`: WMA/APE are not reliably openable
/// by the Media Foundation decoder, and a file that cannot open is just noise in the log.
const EXTS: &[&str] = &["mp3", "m4a", "aac", "flac", "wav", "ogg", "opus", "wma", "m4b"];

/// Folder-walk guard rails: deep enough for `Music/Artist/Album/CD1`, shallow enough that a pathological tree
/// cannot blow the stack; a cap on files keeps a 50 000-song collection from stalling the station start.
const MAX_DEPTH: usize = 8;
const MAX_FILES: usize = 5000;

/// One local file on the wheel.
#[derive(Clone)]
struct LocalTrack {
    path: PathBuf,
    name: String,
    artist: String,
}

/// Files that failed to open/decode this session: never selected again, and the scan does not reset them.
fn dead_set() -> &'static Mutex<HashSet<PathBuf>> {
    static DEAD: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    DEAD.get_or_init(|| Mutex::new(HashSet::new()))
}
fn is_dead(p: &Path) -> bool { dead_set().lock().map(|d| d.contains(p)).unwrap_or(false) }
fn mark_dead(p: &Path) {
    if let Ok(mut d) = dead_set().lock() { d.insert(p.to_path_buf()); }
}

/// The library folder: `local_music_dir` in the toml wins, else the user's real `Music` Known Folder
/// (`SHGetKnownFolderPath(FOLDERID_Music)` — honours a moved/redirected folder), else `%USERPROFILE%\Music`.
fn music_dir() -> PathBuf {
    if let Some(d) = crate::player::toml_string(&config(), "local_music_dir").filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(d.trim());
    }
    known_music_dir().unwrap_or_else(|| {
        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Music")
    })
}

fn known_music_dir() -> Option<PathBuf> {
    unsafe {
        let mut p: *mut u16 = std::ptr::null_mut();
        let hr = windows_sys::Win32::UI::Shell::SHGetKnownFolderPath(
            &windows_sys::Win32::UI::Shell::FOLDERID_Music, 0, std::ptr::null_mut(), &mut p,
        );
        if hr < 0 || p.is_null() { return None; }
        let mut n = 0usize;
        while *p.add(n) != 0 { n += 1; }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        windows_sys::Win32::System::Com::CoTaskMemFree(p as *const core::ffi::c_void);
        (!s.trim().is_empty()).then(|| PathBuf::from(s))
    }
}

/// Recursively collect playable files under the folder (guarded walk, then a stable path-sorted order).
fn scan(dir: &Path) -> Vec<LocalTrack> {
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out.sort_by_key(|t| t.path.to_string_lossy().to_lowercase());
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// `FILE_ATTRIBUTE_HIDDEN | SYSTEM | REPARSE_POINT`: skip dot-folders like `System Volume Information`, and
/// anything that is a junction / symlink / cloud placeholder — following one can point back up the tree.
const SKIP_ATTRS: u32 = 0x2 | 0x4 | 0x400;

fn walk(dir: &Path, depth: usize, out: &mut Vec<LocalTrack>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES { return; }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if out.len() >= MAX_FILES { return; }
        // symlink_metadata: describes the entry itself (no follow), so attributes flag reparse points reliably
        let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if md.file_attributes() & SKIP_ATTRS != 0 { continue; }
        }
        let ft = md.file_type();
        if ft.is_symlink() { continue; }
        if ft.is_dir() { walk(&p, depth + 1, out); continue; }
        if !ft.is_file() { continue; }
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if EXTS.contains(&ext.as_str()) {
            let (artist, name) = track_info(&p);
            out.push(LocalTrack { path: p, name, artist });
        }
    }
}

/// Tags first (title / artist from the file itself), file name as the fallback for whatever the tags lack.
fn track_info(path: &Path) -> (String, String) {
    let (mut artist, mut name) = parse_filename(path);
    let t = crate::tags::read(path);
    if let Some(x) = t.title { name = x; }
    if let Some(x) = t.artist { artist = x; }
    (artist, name)
}

/// Split a file name into `Artist - Title`; a bare name leaves the artist empty. Separators: ` - `, ` – `, ` — `,
/// `_-` (a loose single `_` is not one: `Track_01` stays a title).
fn parse_filename(path: &Path) -> (String, String) {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let clean = |s: String| s.trim().trim_matches('-').trim().trim_matches('_').trim().to_owned();
    for sep in [" - ", " – ", " — ", "_-"] {
        if let Some((a, b)) = stem.split_once(sep) {
            let artist = clean(a.to_string());
            let name = clean(b.to_string());
            if !artist.is_empty() && !name.is_empty() {
                return (artist, name);
            }
        }
    }
    (String::new(), clean(stem))
}

/// FNV-1a path hash: a stable id for the loudness cache and the cover generation check (files have no NetEase id).
fn path_id(p: &Path) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for b in p.to_string_lossy().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

/// Target integrated loudness (LUFS): shared with the stream branch via `stream_target_lufs`.
fn target_lufs() -> f64 {
    crate::player::toml_string(&config(), "stream_target_lufs")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && (-20.0..=-6.0).contains(v))
        .unwrap_or(-14.0)
}

/// User fixed trim on top of the measured gain, `stream_gain_db` (default 0).
fn trim_db() -> f64 {
    crate::player::toml_string(&config(), "stream_gain_db")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && (-30.0..=6.0).contains(v))
        .unwrap_or(0.0)
}

const GAIN_MIN_DB: f64 = -18.0;
const GAIN_MAX_DB: f64 = 6.0;
const FALLBACK_CUT_DB: f64 = -9.0;

/// Per-file measured LUFS, kept for this run. Filled by the background pre-measure of the next song or, if the
/// playback thread gets to a song before that finished, by a synchronous measurement in [`song_gain`].
static LUFS: OnceLock<Mutex<std::collections::HashMap<u64, f64>>> = OnceLock::new();

fn lufs_lock() -> &'static Mutex<std::collections::HashMap<u64, f64>> {
    LUFS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn cached_lufs(id: u64) -> Option<f64> {
    lufs_lock().lock().ok().and_then(|g| g.get(&id).copied())
}

/// Measure `path` in the background (once — an in-flight set stops duplicates) so the next track starts at once.
fn premeasure(path: &Path) {
    let id = path_id(path);
    if cached_lufs(id).is_some() || is_dead(path) { return; }
    static INFLIGHT: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    let inflight = INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()));
    {
        let Ok(mut g) = inflight.lock() else { return };
        if !g.insert(id) { return; }
    }
    let p = path.to_path_buf();
    let spawned = std::thread::Builder::new().name("vi-prem".into()).spawn(move || {
        if let Ok((l, _)) = unsafe { crate::files::measure_path(&p.to_string_lossy().into_owned()) } {
            if let Ok(mut g) = lufs_lock().lock() { g.insert(id, l); }
            crate::log(&format!("local: premeasured {:.1} LUFS for {}", l,
                p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        if let Ok(mut g) = inflight.lock() { g.remove(&id); }
    });
    if spawned.is_err() {
        if let Ok(mut g) = inflight.lock() { g.remove(&id); }
    }
}

/// Gain for one file: bring its measured loudness up to target, then apply the trim. Uses the pre-measured value
/// when it is already there; otherwise measures now (one song's worth of wait, never repeated for that file).
fn song_gain(path: &Path) -> (f32, f64, Option<f64>) {
    let id = path_id(path);
    let trim = trim_db();
    let measured = cached_lufs(id).or_else(|| {
        let l = unsafe { crate::files::measure_path(&path.to_string_lossy().into_owned()) }.ok().map(|(l, _)| l)?;
        if let Ok(mut g) = lufs_lock().lock() { g.insert(id, l); }
        Some(l)
    });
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

/// A cheap random index for the random skip: different from the song already on when there is more than one.
/// Takes the high bits of the state: the low bits of an LCG cycle with a short period and made "random" skips
/// keep landing on the same handful of positions.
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

fn station_label() -> &'static str { crate::player::Player::Netease.display_name() }

// ── wheel cover for the local branch ───────────────────────────────────────────────────────────────────────────
/// Generation of the cover request: a result from an older request is dropped (the song changed meanwhile).
static COVER_FOR: AtomicU64 = AtomicU64::new(0);
static COVER_SHOWN: AtomicBool = AtomicBool::new(false);

fn folder_cover(dir: Option<&Path>) -> Option<Vec<u8>> {
    let dir = dir?;
    for name in ["cover.jpg", "cover.png", "folder.jpg", "folder.png", "front.jpg", "album.jpg"] {
        let p = dir.join(name);
        if let Ok(md) = std::fs::metadata(&p) {
            if md.is_file() && md.len() >= 64 && md.len() <= (16 << 20) {
                if let Ok(b) = std::fs::read(&p) { return Some(b); }
            }
        }
    }
    None
}

/// Put the song's cover on the wheel: the file's embedded picture, else `cover.jpg` / `folder.jpg` in its folder,
/// else the plain station icon (there is no QR in the local branch). Decoding happens on a short-lived thread.
fn show_cover(track: &LocalTrack) {
    let id = path_id(&track.path);
    COVER_FOR.store(id, Ordering::SeqCst);
    let path = track.path.clone();
    let spawned = std::thread::Builder::new().name("vi-cover".into()).spawn(move || {
        let bytes = crate::tags::read(&path).picture.or_else(|| folder_cover(path.parent()));
        let px = bytes.and_then(|b| crate::art::decode_picture(&b, true));
        if COVER_FOR.load(Ordering::SeqCst) != id { return; }
        match px {
            Some(px) => {
                COVER_SHOWN.store(true, Ordering::SeqCst);
                crate::icon::show_art(Some((pixel_hash(&px), px)));
                crate::log(&format!("local: cover for {} is on the wheel", path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            None => {
                if COVER_SHOWN.swap(false, Ordering::SeqCst) { crate::icon::show_art(None); }
            }
        }
    });
    if spawned.is_err() {
        if COVER_SHOWN.swap(false, Ordering::SeqCst) { crate::icon::show_art(None); }
    }
}

fn pixel_hash(px: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in px.chunks_exact(16) { for &b in &c[..3] { h = (h ^ b as u64).wrapping_mul(0x100000001b3); } }
    h
}

fn clear_cover() {
    COVER_FOR.store(0, Ordering::SeqCst);
    if COVER_SHOWN.swap(false, Ordering::SeqCst) { crate::icon::show_art(None); }
}

/// How often a long-running session rescans the library so songs copied in later appear without a restart.
const RESCAN_EVERY: Duration = Duration::from_secs(300);

/// Index of the first live (non-dead) entry at or after `from`, or `None` when every entry is dead.
fn next_live(list: &[LocalTrack], from: usize) -> Option<usize> {
    let n = list.len();
    (0..n).map(|k| (from + k) % n).find(|&i| !is_dead(&list[i].path))
}

fn run() {
    let mut dsp = crate::beat::Dsp::new();
    let mut list: Vec<LocalTrack> = Vec::new();
    let mut idx = 0usize;
    let mut skip_at = SKIP.load(Ordering::SeqCst);
    let mut back_at = BACK.load(Ordering::SeqCst);
    let mut song_shown = false;
    let mut last_scan = Instant::now();
    let mut rescan_due = false;
    crate::log("local: source is the on-disk music library (no client, no login)");
    while !STOP.load(Ordering::SeqCst) {
        if !WANT.load(Ordering::SeqCst) {
            READY.store(false, Ordering::SeqCst);
            if song_shown { unsafe { crate::songs::set_song(station_label(), ""); } song_shown = false; }
            clear_cover();
            sleep_ms(100);
            continue;
        }
        // (Re)build the library: first time, after a full round, or every few minutes. A rescan keeps the cursor
        // on the track that was about to play, and never clears the dead list (dead files stay out of rotation).
        if list.is_empty() || rescan_due || last_scan.elapsed() >= RESCAN_EVERY {
            last_scan = Instant::now();
            rescan_due = false;
            let dir = music_dir();
            let fresh = scan(&dir);
            if fresh.is_empty() {
                if list.is_empty() {
                    crate::log(&format!("local: music library is empty ({}); drop songs into it or set local_music_dir", dir.display()));
                    sleep_ms(3000);
                    continue;
                }
                // the folder went away: keep the list we have rather than dropping the station
            } else {
                if list.is_empty() {
                    crate::log(&format!("local: {} tracks found in {}", fresh.len(), dir.display()));
                    idx = 0;
                } else if fresh.len() != list.len() {
                    crate::log(&format!("local: library rescanned, {} tracks", fresh.len()));
                }
                let pending = list.get(idx).map(|t| t.path.clone());
                let old_idx = idx;
                list = fresh;
                idx = pending.and_then(|p| list.iter().position(|t| t.path == p))
                    .unwrap_or_else(|| old_idx.min(list.len().saturating_sub(1)));
                skip_at = SKIP.load(Ordering::SeqCst);
                back_at = BACK.load(Ordering::SeqCst);
            }
        }
        let n = list.len();
        if SKIP.load(Ordering::SeqCst) != skip_at {
            skip_at = SKIP.load(Ordering::SeqCst);
            // random pick among live entries, avoiding the current one
            if let Some(live) = next_live(&list, 0) {
                let cur = is_dead(&list[idx].path).then_some(usize::MAX).unwrap_or(idx);
                for _ in 0..8 {
                    let c = random_index(n, if cur == usize::MAX { n } else { cur });
                    if !is_dead(&list[c].path) { idx = c; break; }
                }
                if is_dead(&list[idx].path) { idx = live; }
            }
            crate::log(&format!("local: random track {}/{}", idx + 1, n));
        } else if BACK.load(Ordering::SeqCst) != back_at {
            back_at = BACK.load(Ordering::SeqCst);
            // step back over dead entries to the previous live one
            for _ in 0..n {
                idx = if idx == 0 { n - 1 } else { idx - 1 };
                if !is_dead(&list[idx].path) { break; }
            }
            crate::log(&format!("local: back to track {}/{}", idx + 1, n));
        }
        // skip dead files forward; if the whole library is dead, wait instead of spinning
        let Some(live) = next_live(&list, idx) else {
            READY.store(false, Ordering::SeqCst);
            crate::log("local: every file in the library failed to decode; waiting for new files");
            if song_shown { unsafe { crate::songs::set_song(station_label(), ""); } song_shown = false; }
            sleep_ms(3000);
            rescan_due = true;
            continue;
        };
        idx = live;
        let track = list[idx].clone();
        if crate::songs::ready() {
            unsafe { crate::songs::set_song(&track.name, &track.artist); }
            song_shown = true;
        }
        show_cover(&track);
        // get the next live song's loudness measured while this one plays
        if let Some(nx) = next_live(&list, (idx + 1) % n) {
            if nx != idx { premeasure(&list[nx].path); }
        }
        match play_one(&track, &mut dsp) {
            Ok(()) => {}
            Err(e) => {
                READY.store(false, Ordering::SeqCst);
                crate::log(&format!("local: {} - {}: {e} (skipped for this session)", track.name, track.artist));
                // dead list + cursor stays where it is: the next iteration's next_live() moves past it, and no
                // rescan is triggered by the failure, so a broken file cannot make the loop spin.
                mark_dead(&track.path);
                sleep_ms(500);
                continue;
            }
        }
        // natural end of the song: advance, unless a skip/back already chose the next one
        if SKIP.load(Ordering::SeqCst) == skip_at && BACK.load(Ordering::SeqCst) == back_at {
            idx = (idx + 1) % n.max(1);
            if idx == 0 { rescan_due = true; } // played through the list once
        }
    }
    READY.store(false, Ordering::SeqCst);
    clear_cover();
    unsafe { crate::songs::set_song(station_label(), ""); }
    crate::log("local: thread stopped");
}

/// Play one local file into the station until it ends, the station is left or a skip is asked for.
fn play_one(track: &LocalTrack, dsp: &mut crate::beat::Dsp) -> Result<(), String> {
    let mut dec = Decoder::open_path(&track.path)?;
    let (gain, db, lufs) = song_gain(&track.path);
    match lufs {
        Some(l) => crate::log(&format!("local: playing {} - {} at {:+.1} dB ({:.1} LUFS, target {:.1})",
            track.name, track.artist, db, l, target_lufs())),
        None => crate::log(&format!("local: playing {} - {} at {:+.1} dB (unmeasured fallback cut)",
            track.name, track.artist, db)),
    }
    if let Ok(mut g) = NOW.lock() { *g = (track.name.clone(), track.artist.clone()); }
    let skip_at = SKIP.load(Ordering::SeqCst);
    let back_at = BACK.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let mut frames_out: u64 = 0;
    let mut stereo: Vec<f32> = Vec::with_capacity(4096);
    let mut mono: Vec<f32> = Vec::with_capacity(2048);
    READY.store(true, Ordering::SeqCst);
    while WANT.load(Ordering::SeqCst) && !STOP.load(Ordering::SeqCst) {
        if SKIP.load(Ordering::SeqCst) != skip_at { crate::log("local: skip"); break; }
        if BACK.load(Ordering::SeqCst) != back_at { break; }
        let Some(block) = dec.next_pcm() else { break };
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
    fn filename_splits_artist_title() {
        let p = PathBuf::from("/x/John Doe - My Song.mp3");
        assert_eq!(parse_filename(&p), ("John Doe".to_string(), "My Song".to_string()));
    }

    #[test]
    fn bare_filename_keeps_title_only() {
        let p = PathBuf::from("/x/My Song.flac");
        let (a, t) = parse_filename(&p);
        assert_eq!(a, "");
        assert_eq!(t, "My Song");
    }

    #[test]
    fn single_underscore_is_not_a_separator() {
        let p = PathBuf::from("/x/Track_01.mp3");
        assert_eq!(parse_filename(&p), (String::new(), "Track_01".to_string()));
        let q = PathBuf::from("/x/Artist_-Title.mp3");
        assert_eq!(parse_filename(&q), ("Artist".to_string(), "Title".to_string()));
    }

    #[test]
    fn random_index_uses_high_bits_and_avoids_current() {
        let mut hits = std::collections::HashSet::new();
        for _ in 0..64 { let r = random_index(20, 0); assert_ne!(r, 0); assert!(r < 20); hits.insert(r); }
        assert!(hits.len() > 3, "random pick collapsed onto a few slots: {hits:?}");
        assert_eq!(random_index(1, 0), 0);
    }

    #[test]
    fn next_live_skips_dead_and_wraps() {
        let mk = |n: &str| LocalTrack { path: PathBuf::from(format!("/nomatch/{n}.mp3")), name: n.into(), artist: String::new() };
        let list = vec![mk("a"), mk("b"), mk("c")];
        assert_eq!(next_live(&list, 1), Some(1));
        assert_eq!(next_live(&list, 3), Some(0));
        // dead entries are identified by path; use a temp path that we really mark dead
        let dead_path = std::env::temp_dir().join("vi_radio_dead_test.mp3");
        let list2 = vec![
            LocalTrack { path: dead_path.clone(), name: "x".into(), artist: String::new() },
            mk("b"),
        ];
        mark_dead(&dead_path);
        assert_eq!(next_live(&list2, 0), Some(1));
        if let Ok(mut d) = dead_set().lock() { d.remove(&dead_path); }
    }
}