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

//! Account login and account-bound content, entirely inside the game: the station icon becomes a QR code, the phone's
//! NetEase app scans it and confirms, and the cookie that comes back is kept next to the DLL. Nothing is installed,
//! started or logged in on the desktop.
//!
//! Anonymous requests work for public charts; an account adds 每日推荐 / 私人FM / 我的歌单 and lifts most of the
//! bitrate refusals.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::netstream::{self, Track};

#[derive(Clone, Debug)]
pub struct Session {
    pub cookie: String,
    pub uid: u64,
    pub nickname: String,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();
/// Set once the cookie file has been read (or found missing) at start-up.
static LOADED: AtomicBool = AtomicBool::new(false);

fn slot() -> &'static Mutex<Option<Session>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

pub fn session() -> Option<Session> {
    slot().lock().ok().and_then(|g| g.clone())
}

pub fn cookie() -> String { session().map(|s| s.cookie).unwrap_or_default() }

fn cookie_path() -> std::path::PathBuf { crate::our_dir().join("minuo_radio.cookie") }

/// Reads the saved cookie once per process. Called from link.rs's first tick.
pub fn ensure_loaded() {
    if LOADED.swap(true, Ordering::SeqCst) { return; }
    let path = cookie_path();
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let mut it = text.lines();
    let cookie = it.next().unwrap_or("").trim().to_string();
    let uid = it.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let nickname = it.next().unwrap_or("").trim().to_string();
    if cookie.is_empty() { return; }
    if let Ok(mut g) = slot().lock() { *g = Some(Session { cookie, uid, nickname: nickname.clone() }); }
    crate::log(&format!("account: logged in as {} (uid {uid}), saved cookie reused", if nickname.is_empty() { "?" } else { &nickname }));
}

fn save(s: &Session) {
    let text = format!("{}\n{}\n{}\n", s.cookie, s.uid, s.nickname);
    if let Err(e) = std::fs::write(cookie_path(), text) {
        crate::log(&format!("account: cannot save the cookie: {e}"));
    }
}

#[allow(dead_code)]
fn forget() {
    let _ = std::fs::remove_file(cookie_path());
    if let Ok(mut g) = slot().lock() { *g = None; }
}

// ---- QR login ----

/// A fresh login key: the QR code carries `https://music.163.com/login?codekey=<key>`. The response also hands out a
/// session cookie (NMTID) that the later poll must carry back, or the post-scan check gets refused.
pub fn qr_key() -> Result<(String, String), String> {
    let r = unsafe {
        netstream::http_req("POST", "music.163.com", "/api/login/qrcode/unikey?type=1", "application/json", "", Some(b""), 8 << 10)
    }?;
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| format!("unikey json: {e}"))?;
    match v["unikey"].as_str() {
        Some(k) if !k.is_empty() => Ok((k.to_string(), cookies_from_headers(&r.headers))),
        _ => Err(format!("unikey refused (code {})", v["code"].as_i64().unwrap_or(0))),
    }
}

pub fn qr_url(key: &str) -> String { format!("https://music.163.com/login?codekey={key}") }

/// Poll outcome: waiting (800, 801 = scanned but not confirmed) or a session (803). The raw code is kept as-is so a
/// risk-control or 502 answer shows up in the log instead of being clamped to 999. The carried session cookie accumulates
/// any rotated NMTID handed back along the way.
pub enum Poll { Waiting(i64, String), Done(Session) }

pub fn qr_poll(key: &str, session: &str) -> Result<Poll, String> {
    // `noCookie=true` mirrors the web QR page: some builds answer 502 on the post-scan check unless this is set.
    let path = format!("/api/login/qrcode/client/login?key={key}&type=1&noCookie=true");
    let r = unsafe { netstream::http_req("GET", "music.163.com", &path, "application/json", session, None, 8 << 10) }?;
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| format!("poll json: {e}"))?;
    let code = v["code"].as_i64().unwrap_or(0);
    // 801 waiting, 802 scanned and waiting for the tap, 803 authorized; some builds hand the cookie over with 802, so the
    // cookie decides and the code only says what to tell the player.
    let fresh = cookies_from_headers(&r.headers);
    let cookie = merge_cookies(session, &fresh);
    if cookie.contains("MUSIC_U=") {
        let (uid, nickname) = profile(&cookie).unwrap_or((0, String::new()));
        return Ok(Poll::Done(Session { cookie, uid, nickname }));
    }
    Ok(Poll::Waiting(code, cookie))
}

/// `fresh` wins on overlap (it may rotate NMTID); cookies in `session` that are still valid stay.
fn merge_cookies(session: &str, fresh: &str) -> String {
    let mut parts: Vec<&str> = session.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    for f in fresh.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if let Some(k) = f.split_once('=').map(|(k, _)| k.trim()) {
            parts.retain(|p| !p.starts_with(&format!("{k}=")));
        }
        parts.push(f);
    }
    parts.join("; ")
}

/// Set-Cookie values from raw response headers, `name=value` only, joined with `; `.
fn cookies_from_headers(headers: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in headers.split("\r\n") {
        let Some((name, value)) = line.split_once(':') else { continue };
        if !name.eq_ignore_ascii_case("set-cookie") { continue; }
        let first = value.split(';').next().unwrap_or("").trim();
        if let Some((k, v)) = first.split_once('=') {
            let k = k.trim();
            if k.is_empty() || v.is_empty() { continue; }
            parts.retain(|p| !p.starts_with(&format!("{k}=")));
            parts.push(format!("{k}={v}"));
        }
    }
    parts.join("; ")
}

/// The account behind a cookie: (uid, nickname).
fn profile(cookie: &str) -> Result<(u64, String), String> {
    let r = unsafe {
        netstream::http_req("GET", "music.163.com", "/api/nuser/account/get", "application/json", cookie, None, 64 << 10)
    }?;
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| format!("account json: {e}"))?;
    let uid = v["account"]["id"].as_u64().or_else(|| v["profile"]["userId"].as_u64()).unwrap_or(0);
    let nickname = v["profile"]["nickname"].as_str().unwrap_or("").to_string();
    Ok((uid, nickname))
}

// ---- the QR picture on the wheel ----

/// The painted code and how coarse it came out (so the log can say how big a module is on the wheel).
pub struct QrArt {
    pub pixels: Vec<u8>,
    pub modules: usize,
    pub scale: usize,
}

/// Paints `text` as a QR code into the 256x256 RGBA8 layout the wheel icon uses (white card, dark modules, quiet zone).
///
/// Level L on purpose: the login URL is fixed at ~72 bytes, and the lower level buys a whole version less — noticeably
/// fatter modules, which is what decides whether a phone can read the icon at the size the wheel draws it.
pub fn qr_art(text: &str) -> Option<QrArt> {
    let q = crate::qrcode::encode_low(text.as_bytes())
        .or_else(|| crate::qrcode::encode(text.as_bytes()))?;
    let quiet = 3usize;
    let span = q.size + quiet * 2;
    let scale = (crate::icon::W / span).max(1);
    let drawn = span * scale;
    let pad = (crate::icon::W - drawn) / 2;
    let mut px = vec![0u8; crate::icon::PIXELS];
    // white card with a thin border so the code does not float on the wheel's own background
    for y in 0..crate::icon::H {
        for x in 0..crate::icon::W {
            let i = (y * crate::icon::W + x) * 4;
            let inside = x >= pad && y >= pad && x < pad + drawn && y < pad + drawn;
            let v = if inside { 255 } else { 245 };
            px[i] = v; px[i + 1] = v; px[i + 2] = v; px[i + 3] = 255;
        }
    }
    for my in 0..q.size {
        for mx in 0..q.size {
            if !crate::qrcode::get(&q, mx, my) { continue; }
            let x0 = pad + (mx + quiet) * scale;
            let y0 = pad + (my + quiet) * scale;
            for y in y0..(y0 + scale).min(crate::icon::H) {
                for x in x0..(x0 + scale).min(crate::icon::W) {
                    let i = (y * crate::icon::W + x) * 4;
                    px[i] = 17; px[i + 1] = 17; px[i + 2] = 20; px[i + 3] = 255;
                }
            }
        }
    }
    Some(QrArt { pixels: px, modules: q.size, scale })
}

/// 32-bit BMP next to the DLL: a fallback to look at (or scan from) when the wheel draws the icon small.
fn write_bmp(path: &std::path::Path, px: &[u8]) -> std::io::Result<()> {
    let (w, h) = (crate::icon::W, crate::icon::H);
    let mut out = Vec::with_capacity(54 + w * h * 4);
    let size = (54 + w * h * 4) as u32;
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);          // reserved
    out.extend_from_slice(&54u32.to_le_bytes());   // pixel data offset
    out.extend_from_slice(&40u32.to_le_bytes());   // info header size
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // bottom-up
    out.extend_from_slice(&1u16.to_le_bytes());    // planes
    out.extend_from_slice(&32u16.to_le_bytes());   // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes());    // BI_RGB
    out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);             // resolution + palette
    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            out.extend_from_slice(&[px[i + 2], px[i + 1], px[i], 255]); // BGRA
        }
    }
    std::fs::write(path, out)
}

fn art_hash(px: &[u8]) -> u64 {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(px);
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// Is a cookie in hand? Logged out, the wheel carries the login QR and the station plays the public chart.
pub fn logged_in() -> bool { session().is_some() }

/// Shows the QR code on the station icon (the wheel) and logs how to use it.
fn show_qr(key: &str) {
    let url = qr_url(key);
    let Some(art) = qr_art(&url) else {
        crate::log("account: the login URL does not fit a QR code (report this)");
        return;
    };
    let bmp = crate::our_dir().join("minuo_radio_qr.bmp");
    let wrote = write_bmp(&bmp, &art.pixels).is_ok();
    let h = art_hash(&art.pixels);
    crate::icon::show_art(Some((h, art.pixels)));
    crate::log(&format!(
        "account: scan the station icon in the radio wheel to log in ({} modules, {} px each at 256 px{}) — {url}",
        art.modules, art.scale,
        if wrote { format!("; a full-size copy is in {}", bmp.display()) } else { String::new() }
    ));
}

fn restore_icon() {
    // Logged in: the wheel goes back to whatever the station should show — a cover, or the station's own icon.
    crate::streamsrc::cover_after_login();
}

/// Watches the QR login in the background: fresh key every ~2 minutes, polls once a second, saves the cookie when the
/// phone confirms. Returns without doing anything when a cookie is already saved.
pub fn start_login() {
    if session().is_some() { return; }
    // one login watcher per process: auto mode can switch to the stream branch later and call this again
    static LOGIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if LOGIN.swap(true, std::sync::atomic::Ordering::SeqCst) { return; }
    let spawned = std::thread::Builder::new().name("vi-login".into()).spawn(|| {
        loop {
            // A cookie can turn up between rounds (restored file, another thread): never put a QR back over a login.
            if session().is_some() { restore_icon(); return; }
            let (key, mut sess) = match qr_key() {
                Ok(k) => k,
                Err(e) => {
                    // a transient network failure must not kill the login thread: the QR would freeze on the wheel
                    // forever with no refresh. Wait and ask for a fresh key.
                    crate::log(&format!("account: login key unavailable: {e}; retrying in 5 s"));
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            };
            show_qr(&key);
            let mut scanned = false;
            let mut last_code = i64::MIN;
            let shown = std::time::Instant::now();
            // The key is valid about five minutes. Poll once a second, and put a *fresh* code on the wheel before the old
            // one dies, so the player never ends up scanning a dead picture.
            loop {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                if session().is_some() { restore_icon(); return; }
                match qr_poll(&key, &sess) {
                    Ok(Poll::Waiting(800, next)) => {
                        sess = next;
                        // a brand-new key should never answer 800; only trust it after a while, or this would spin
                        if shown.elapsed() > std::time::Duration::from_secs(30) {
                            crate::log("account: QR expired, a new one is on the wheel");
                            break;
                        }
                    }
                    Ok(Poll::Waiting(code, next)) => {
                        sess = next;
                        // 801 waiting, 802 scanned, 803 confirmed: logged once per change, so the log says where it stuck
                        if code != last_code {
                            last_code = code;
                            crate::log(&format!("account: poll {code}"));
                        }
                        if code == 802 && !scanned {
                            scanned = true;
                            crate::log("account: QR scanned, waiting for the confirm tap on the phone");
                        }
                        // 803 = the phone said yes. Some servers only hand the cookie over on the next call, so ask
                        // again at once instead of throwing the confirmed login away and printing a new code.
                        if code == 803 {
                            if let Some(s) = adopt_after_confirm(&key, &sess) { adopt(s); return; }
                            crate::log("account: the phone confirmed the login but no MUSIC_U cookie came back; \
                                        a new QR goes on the wheel (please report this log line)");
                            break;
                        }
                        // A non-standard answer (502, a risk-control code, a negative one): after a short grace, refresh
                        // the code instead of polling it into the ground.
                        if code != 801 && code != 802 && shown.elapsed() > std::time::Duration::from_secs(20) {
                            crate::log(&format!("account: poll code {code} is not a normal waiting state; refreshing the QR"));
                            break;
                        }
                        if shown.elapsed() > std::time::Duration::from_secs(210) {
                            crate::log("account: refreshing the QR before it expires");
                            break;
                        }
                    }
                    Ok(Poll::Done(s)) => { adopt(s); return; }
                    Err(e) => crate::log(&format!("account: poll: {e}")),
                }
            }
        }
    });
    if let Err(e) = spawned {
        LOGIN.store(false, std::sync::atomic::Ordering::SeqCst);
        crate::log(&format!("account: login thread spawn failed: {e}"));
    }
}

/// Keep a session that the phone just confirmed: cookie to disk, live in memory, wheel back from QR to the song.
fn adopt(s: Session) {
    crate::log(&format!("account: logged in as {}", if s.nickname.is_empty() { "?" } else { &s.nickname }));
    if s.uid == 0 { crate::log("account: the account call gave no uid; the cookie is kept, content may fall back to the chart"); }
    save(&s);
    if let Ok(mut g) = slot().lock() { *g = Some(s); }
    restore_icon();
    log_playlists();
}

/// After a `803` without a cookie in the headers: poll the same key a few more times, in case this build hands the
/// `Set-Cookie` over on a later answer. Returns the session the moment one arrives.
fn adopt_after_confirm(key: &str, session: &str) -> Option<Session> {
    let mut sess = session.to_string();
    for _ in 0..6 {
        std::thread::sleep(std::time::Duration::from_millis(400));
        match qr_poll(key, &sess) {
            Ok(Poll::Done(s)) => return Some(s),
            Ok(Poll::Waiting(_, next)) => sess = next,
            Err(_) => {}
        }
    }
    None
}

// ---- account content ----

/// Tracks for the configured account source: `daily` (每日推荐), `fm` (私人FM) or `playlist` (a playlist id).
pub fn tracks(source: &str, playlist: u64) -> Result<Vec<Track>, String> {
    let s = session().ok_or_else(|| "not logged in".to_string())?;
    let (path, node) = match source {
        "fm" => ("/api/radio/get".to_string(), &["data"][..]),
        "playlist" => (format!("/api/v6/playlist/detail?id={playlist}"), &["playlist", "tracks"][..]),
        _ => ("/api/discovery/recommend/songs".to_string(), &["data", "dailySongs"][..]),
    };
    let r = unsafe { netstream::http_req("GET", "music.163.com", &path, "application/json", &s.cookie, None, 4 << 20) }?;
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| format!("{source} json: {e}"))?;
    let mut node_ref = &v;
    for k in node { node_ref = &node_ref[*k]; }
    let Some(items) = node_ref.as_array() else { return Err(format!("{source}: no songs in the answer")); };
    let tracks: Vec<Track> = items.iter().filter_map(|t| {
        let id = t["id"].as_u64()?;
        let names: Vec<&str> = ["artists", "ar"].iter().find_map(|k| t[*k].as_array())
            .map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect()).unwrap_or_default();
        Some(Track { id, name: t["name"].as_str().unwrap_or("").to_string(), artist: names.join("/") })
    }).collect();
    if tracks.is_empty() { return Err(format!("{source}: empty")); }
    Ok(tracks)
}

/// The account's own playlists, logged once so `account_playlist` can be filled in by hand.
pub fn log_playlists() {
    let Some(s) = session() else { return };
    if s.uid == 0 { return; }
    let path = format!("/api/user/playlist?uid={}&limit=100", s.uid);
    let Ok(r) = (unsafe { netstream::http_req("GET", "music.163.com", &path, "application/json", &s.cookie, None, 1 << 20) }) else { return };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&r.body) else { return };
    let Some(list) = v["playlist"].as_array() else { return };
    let names: Vec<String> = list.iter().take(12).map(|p| format!("{} ({}, {} 首)", p["name"].as_str().unwrap_or("?"),
        p["id"].as_u64().unwrap_or(0), p["trackCount"].as_u64().unwrap_or(0))).collect();
    crate::log(&format!("account: playlists: {}", names.join(" | ")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn live_qr_login_starts() {
        let (k, sess) = qr_key().expect("unikey");
        println!("unikey {} ({} chars, sess {})", k, k.len(), sess);
        let url = qr_url(&k);
        println!("url {url} ({} bytes)", url.len());
        let px = qr_art(&url).expect("qr fits");
        println!("qr {} modules, scale {} px", px.modules, px.scale);
        match qr_poll(&k, &sess) {
            Ok(Poll::Waiting(c, _)) => println!("poll: waiting ({c})"),
            Ok(Poll::Done(s)) => println!("poll: already logged in as {}", s.nickname),
            Err(e) => println!("poll: {e}"),
        }
    }

    #[test]
    #[ignore]
    fn write_qr_preview() {
        // dev aid: the exact pixels the wheel shows, for a look in any image viewer
        let url = std::env::var("VI_QR_URL").unwrap_or_else(|_| qr_url("b44dae5f-bc78-40f5-ae1d-fe26b47937f9"));
        let art = qr_art(&url).expect("fits"); let px = art.pixels;
        let path = std::path::Path::new("D:\\vi-radio-netease\\qr_preview.rgba");
        std::fs::write(path, &px).expect("write");
        println!("wrote {} ({} bytes) for {url}", path.display(), px.len());
    }

    #[test]
    fn cookies_are_picked_out_of_raw_headers() {
        let h = "HTTP/1.1 200 OK\r\nSet-Cookie: MUSIC_U=abc123; Path=/; HttpOnly\r\nSet-Cookie: __csrf=def; Path=/\r\n\r\n";
        assert_eq!(cookies_from_headers(h), "MUSIC_U=abc123; __csrf=def");
    }

    #[test]
    fn session_cookies_merge_with_fresh_ones_winning() {
        let sess = "NMTID=00Old; MUSIC_A=keep";
        let fresh = "NMTID=00Rotated";
        let merged = merge_cookies(sess, fresh);
        assert!(merged.contains("NMTID=00Rotated"));
        assert!(merged.contains("MUSIC_A=keep"));
        assert!(!merged.contains("NMTID=00Old"));
    }

    #[test]
    fn qr_pixels_are_a_full_rgba_frame_with_contrast() {
        let art = qr_art("https://music.163.com/login?codekey=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef").expect("fits");
        let px = art.pixels;
        assert_eq!(px.len(), crate::icon::PIXELS);
        let dark = px.chunks_exact(4).filter(|p| p[0] < 60).count();
        let light = px.chunks_exact(4).filter(|p| p[0] > 200).count();
        assert!(dark > 2000 && light > 10_000, "dark {dark} light {light}");
        assert!(px.chunks_exact(4).all(|p| p[3] == 255), "every pixel opaque");
    }

    #[test]
    fn the_real_login_url_uses_the_coarse_level() {
        // level L keeps the 72-byte login URL at 33 modules (37 was level M): 6 px per module instead of 5
        let art = qr_art(&qr_url("b44dae5f-bc78-40f5-ae1d-fe26b47937f9")).expect("fits");
        assert_eq!(art.modules, 33, "expected version 4 (33 modules)");
        assert_eq!(art.scale, 6);
    }
}
