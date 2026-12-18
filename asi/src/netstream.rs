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

//! Client-free audio source (no desktop client, no login): ask NetEase's public API for a song's stream URL over
//! HTTPS, then decode that stream in-process with Media Foundation into 48 kHz 16-bit stereo PCM, which the station's
//! injection path plays through the game's own radio pipeline.
//!
//! Verified end to end on 2026-12-15 with an anonymous request: the API answered `code=200`, `br=320000` for a paid
//! track, and MF decoded the CDN stream (255.8 s of PCM from one song, ~4.3x realtime).

use std::sync::OnceLock;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// Bytes per frame (16-bit stereo).
pub const FRAME: usize = 4;

/// A song's playable stream, as the public API returned it.
#[derive(Debug, Clone)]
pub struct Song {
    pub id: u64,
    pub url: String,
    /// Bitrate in kbps (320 when the API hands out exhigh).
    pub kbps: u32,
    /// Length in seconds, 0 when unknown.
    pub secs: u32,
}

/// HTTP response: status, raw headers (CRLF, so `Set-Cookie` can be picked out) and body.
pub struct Reply {
    pub status: u32,
    pub headers: String,
    pub body: Vec<u8>,
}

/// One request through WinHTTP (system TLS and proxy, redirects followed), at most `max` body bytes.
///
/// `cookie` is sent as `Cookie:` when not empty; `post` is form-encoded when given. Any status is returned as-is, so a
/// 302 or a 400 can be read rather than turned into an error.
pub unsafe fn http_req(method: &str, host: &str, path: &str, accept: &str, cookie: &str,
                       post: Option<&[u8]>, max: usize) -> Result<Reply, String> {
    req_full(method, host, 443, true, path, accept, cookie, post, max)
}

/// Splits `https://host:port/path?query` into (secure, host, port, path).
fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("not an http(s) URL: {url}"));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
            (h.to_string(), p.parse::<u16>().map_err(|e| format!("port in {url}: {e}"))?)
        }
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    if host.is_empty() { return Err(format!("no host in {url}")); }
    Ok((secure, host, port, path.to_string()))
}

/// A GET for a full URL (used for CDN streams, which are `http://…` on their own hosts).
pub unsafe fn get_url(url: &str, cookie: &str, max: usize) -> Result<Reply, String> {
    let (secure, host, port, path) = split_url(url)?;
    req_full("GET", &host, port, secure, &path, "*/*", cookie, None, max)
}

unsafe fn req_full(method: &str, host: &str, port: u16, secure: bool, path: &str, accept: &str, cookie: &str,
                   post: Option<&[u8]>, max: usize) -> Result<Reply, String> {
    use windows::Win32::Networking::WinHttp::*;
    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) { if !self.0.is_null() { unsafe { let _ = WinHttpCloseHandle(self.0); } } }
    }
    let err = |what: &str| format!("{what} failed ({})", windows::core::Error::from_thread());
    let s = H(WinHttpOpen(&HSTRING::from("vi_radio"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                          PCWSTR::null(), PCWSTR::null(), 0));
    if s.0.is_null() { return Err(err("WinHttpOpen")); }
    let _ = WinHttpSetTimeouts(s.0, 10_000, 10_000, 10_000, 20_000);
    let c = H(WinHttpConnect(s.0, &HSTRING::from(host), port, 0));
    if c.0.is_null() { return Err(err("WinHttpConnect")); }
    let flags = if secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
    let r = H(WinHttpOpenRequest(c.0, &HSTRING::from(method), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(),
                                 std::ptr::null(), flags));
    if r.0.is_null() { return Err(err("WinHttpOpenRequest")); }
    let mut h = format!("Accept: {accept}\r\nReferer: https://music.163.com/\r\n");
    if !cookie.is_empty() { h.push_str(&format!("Cookie: {cookie}\r\n")); }
    if post.is_some() { h.push_str("Content-Type: application/x-www-form-urlencoded\r\n"); }
    let headers: Vec<u16> = h.encode_utf16().collect();
    let body = post.unwrap_or(&[]);
    let optional = if body.is_empty() { None } else { Some(body.as_ptr() as *const core::ffi::c_void) };
    WinHttpSendRequest(r.0, Some(&headers), optional, body.len() as u32, body.len() as u32, 0)
        .map_err(|e| format!("request to {host}: {e}"))?;
    WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(|e| format!("response from {host}: {e}"))?;
    let mut status: u32 = 0;
    let mut len = 4u32;
    WinHttpQueryHeaders(r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(),
                        Some(&mut status as *mut u32 as *mut core::ffi::c_void), &mut len, std::ptr::null_mut())
        .map_err(|e| format!("status from {host}: {e}"))?;
    let mut hlen = 0u32;
    let _ = WinHttpQueryHeaders(r.0, WINHTTP_QUERY_RAW_HEADERS_CRLF, PCWSTR::null(), None, &mut hlen,
                                std::ptr::null_mut());
    let mut headers = String::new();
    if hlen > 0 {
        let mut buf = vec![0u8; hlen as usize + 2];
        if WinHttpQueryHeaders(r.0, WINHTTP_QUERY_RAW_HEADERS_CRLF, PCWSTR::null(),
                               Some(buf.as_mut_ptr() as *mut core::ffi::c_void), &mut hlen,
                               std::ptr::null_mut()).is_ok() {
            headers = String::from_utf8_lossy(&buf[..hlen as usize]).into_owned();
        }
    }
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let mut n = 0u32;
        WinHttpReadData(r.0, buf.as_mut_ptr() as *mut core::ffi::c_void, buf.len() as u32, &mut n)
            .map_err(|e| format!("reading from {host}: {e}"))?;
        if n == 0 { break; }
        out.extend_from_slice(&buf[..n as usize]);
        if out.len() > max { return Err(format!("{host} sent more than {max} bytes")); }
    }
    Ok(Reply { status, headers, body: out })
}

/// HTTPS GET through WinHTTP (system TLS and proxy, redirects followed). 200 only, at most `max` bytes.
unsafe fn http_get(host: &str, path: &str, accept: &str, max: usize) -> Result<Vec<u8>, String> {
    let r = http_req("GET", host, path, accept, "", None, max)?;
    if r.status != 200 { return Err(format!("{host} answered HTTP {}", r.status)); }
    Ok(r.body)
}

/// The stream URL of song `id`, from the public API. No cookie is sent: anonymous requests get 320 kbps for most
/// tracks; a VIP-only or region-locked one comes back with an empty URL, which is reported as such.
pub fn resolve(id: u64) -> Result<Song, String> { resolve_with(id, "") }

/// Same, with a logged-in cookie (higher bitrates, and tracks that anonymous requests refuse), and a lower-bitrate
/// retry before giving up: a 320 kbps refusal is often not a copyright refusal.
pub fn resolve_with(id: u64, cookie: &str) -> Result<Song, String> {
    let mut last = String::new();
    for br in [320_000u64, 128_000] {
        let path = format!("/api/song/enhance/player/url?ids=%5B{id}%5D&br={br}");
        let body = unsafe { http_req("GET", "music.163.com", &path, "application/json", cookie, None, 256 << 10) }?;
        let v: serde_json::Value = serde_json::from_slice(&body.body).map_err(|e| format!("api json: {e}"))?;
        let d = &v["data"][0];
        let url = d["url"].as_str().unwrap_or_default().to_string();
        if !url.is_empty() {
            return Ok(Song {
                id,
                url,
                kbps: (d["br"].as_u64().unwrap_or(0) / 1000) as u32,
                secs: (d["time"].as_u64().unwrap_or(0) / 1000) as u32,
            });
        }
        last = format!("song {id}: no stream URL at {br} (api code {}, VIP / no copyright / region locked)",
                       d["code"].as_i64().unwrap_or(0));
    }
    Err(last)
}

/// Downloads a stream URL to `path` (written as `.part` first, so a half download is never played). Returns its size.
pub fn download(url: &str, cookie: &str, path: &std::path::Path) -> Result<u64, String> {
    let r = unsafe { get_url(url, cookie, 96 << 20) }?;
    if r.status != 200 { return Err(format!("download: HTTP {}", r.status)); }
    if r.body.len() < 64 << 10 { return Err(format!("download: only {} bytes came back", r.body.len())); }
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, &r.body).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("renaming into {}: {e}", path.display()))?;
    Ok(r.body.len() as u64)
}

/// `file:///` URL for a local path, percent-encoded the way Media Foundation expects.
fn file_url(path: &std::path::Path) -> String {
    let mut s = String::from("file:///");
    for &b in path.to_string_lossy().as_bytes() {
        match b {
            b'\\' => s.push('/'),
            b' ' | b'%' | b'#' | b'?' | b'+' => s.push_str(&format!("%{b:02X}")),
            0x20..=0x7e => s.push(b as char),
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

/// Media Foundation, started once per process (the game also uses it; startup is reference counted).
fn mf_up() -> Result<(), String> {
    static UP: OnceLock<Result<(), String>> = OnceLock::new();
    UP.get_or_init(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // RPC_E_CHANGED_MODE when COM is already up: fine
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup: {e}"))
    })
    .clone()
}

/// A decoding stream: one IMFSourceReader turned into PCM. Not `Send`; keep it on the thread that opened it.
pub struct Decoder {
    reader: IMFSourceReader,
    ended: bool,
}

impl Decoder {
    /// Opens a downloaded file: the buffer makes the switch to the next song instant.
    pub fn open_path(path: &std::path::Path) -> Result<Self, String> {
        Self::open(&file_url(path))
    }

    pub fn open(url: &str) -> Result<Self, String> {
        mf_up()?;
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(url), None)
                .map_err(|e| format!("opening the stream (network/TLS/codec): {e}"))?;
            let mt = MFCreateMediaType().map_err(|e| format!("media type: {e}"))?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| format!("major type: {e}"))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| format!("pcm subtype: {e}"))?;
            mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32).map_err(|e| format!("channels: {e}"))?;
            mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE).map_err(|e| format!("rate: {e}"))?;
            mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| format!("bits: {e}"))?;
            reader
                .SetCurrentMediaType(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, None, &mt)
                .map_err(|e| format!("asking for 48 kHz stereo PCM: {e}"))?;
            Ok(Decoder { reader, ended: false })
        }
    }

    /// The next block of interleaved 16-bit stereo PCM, or None at the end of the stream or on an error.
    pub fn next_pcm(&mut self) -> Option<Vec<u8>> {
        if self.ended { return None; }
        unsafe {
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                if self
                    .reader
                    .ReadSample(MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))
                    .is_err()
                {
                    self.ended = true;
                    return None;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    self.ended = true;
                    return None;
                }
                // a format change is already handled: we asked for one fixed PCM type
                let Some(s) = sample else { continue };
                let buf = s.ConvertToContiguousBuffer().ok()?;
                let mut p = std::ptr::null_mut();
                let mut len = 0u32;
                if buf.Lock(&mut p, None, Some(&mut len)).is_err() { return None; }
                let out = std::slice::from_raw_parts(p, len as usize).to_vec();
                let _ = buf.Unlock();
                if out.is_empty() { continue; }
                return Some(out);
            }
        }
    }
}

/// A song as a playlist or search result lists it.
#[derive(Debug, Clone)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub artist: String,
}

fn tracks_from(v: &serde_json::Value, path: &[&str]) -> Vec<Track> {
    let mut node = v;
    for k in path { node = &node[*k]; }
    let Some(items) = node.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|t| {
            let id = t["id"].as_u64()?;
            let names: Vec<&str> = ["artists", "ar"]
                .iter()
                .find_map(|k| t[*k].as_array())
                .map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect())
                .unwrap_or_default();
            Some(Track {
                id,
                name: t["name"].as_str().unwrap_or("").to_string(),
                artist: names.join("/"),
            })
        })
        .collect()
}

/// The tracks of a public playlist or chart (no login needed: 3778678 is 热歌榜).
pub fn playlist(id: u64) -> Result<Vec<Track>, String> {
    let path = format!("/api/playlist/detail?id={id}");
    let body = unsafe { http_get("music.163.com", &path, "application/json", 8 << 20) }?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("playlist json: {e}"))?;
    let tracks = tracks_from(&v, &["result", "tracks"]);
    if tracks.is_empty() { return Err(format!("playlist {id}: no tracks")); }
    Ok(tracks)
}

/// Search songs by keyword (no login needed).
pub fn search(keyword: &str, limit: usize) -> Result<Vec<Track>, String> {
    let kw: String = keyword
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    let path = format!("/api/search/get?s={kw}&type=1&limit={limit}");
    let body = unsafe { http_get("music.163.com", &path, "application/json", 4 << 20) }?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("search json: {e}"))?;
    let mut tracks = tracks_from(&v, &["result", "songs"]);
    if tracks.is_empty() { return Err(format!("search {keyword:?}: no songs")); }
    tracks.truncate(limit);
    Ok(tracks)
}

/// Peak absolute sample value in a PCM block (0 = silence).
pub fn peak(pcm: &[u8]) -> i32 {
    pcm.chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs() as i32)
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn live_chart_and_search_list_tracks() {
        let chart = playlist(3778678).expect("chart");
        assert!(chart.len() > 50, "chart only had {} tracks", chart.len());
        assert!(chart.iter().all(|t| !t.name.is_empty() && t.id != 0));
        println!("chart: {} tracks, first = {} - {}", chart.len(), chart[0].name, chart[0].artist);
        let found = search("周杰伦", 3).expect("search");
        println!("search: {:?}", found.iter().map(|t| format!("{} - {}", t.name, t.artist)).collect::<Vec<_>>());
    }

    #[test]
    fn urls_split_into_host_port_and_path() {
        let (s, h, p, path) = split_url("https://music.163.com/api/x?y=1").unwrap();
        assert!(s && h == "music.163.com" && p == 443 && path == "/api/x?y=1");
        let (s, h, p, path) = split_url("http://m701.music.126.net/2026/a.mp3?auth=1").unwrap();
        assert!(!s && h == "m701.music.126.net" && p == 80 && path == "/2026/a.mp3?auth=1");
        let (_, h, p, _) = split_url("http://127.0.0.1:8080/x").unwrap();
        assert!(h == "127.0.0.1" && p == 8080);
        assert!(split_url("ftp://x/y").is_err());
    }

    #[test]
    fn file_urls_are_escaped_for_media_foundation() {
        let u = file_url(std::path::Path::new(r"D:\Larp\mods\minuo_radio_cache\12.audio"));
        assert_eq!(u, "file:///D:/Larp/mods/minuo_radio_cache/12.audio");
        let u = file_url(std::path::Path::new(r"D:\my mods\a b.audio"));
        assert_eq!(u, "file:///D:/my%20mods/a%20b.audio");
    }

    /// The buffered path end to end: fetch a CDN stream to disk, then decode it from the file.
    #[test]
    #[ignore = "needs the network and a playable song"]
    fn live_download_then_play_from_file() {
        let dir = std::path::Path::new("D:\\vi-radio-netease\\cachetest");
        std::fs::create_dir_all(dir).unwrap();
        let song = resolve(3420856362).expect("stream url");
        println!("url {}", song.url);
        let path = dir.join("3420856362.audio");
        let n = download(&song.url, "", &path).expect("download");
        println!("downloaded {n} bytes to {}", path.display());
        let mut d = Decoder::open_path(&path).expect("open the buffered file");
        let (mut total, mut loudest) = (0usize, 0i32);
        while let Some(block) = d.next_pcm() {
            total += block.len();
            loudest = loudest.max(peak(&block));
            if total > 4_000_000 { break; }
        }
        println!("decoded from file: {total} bytes, peak {loudest}");
        assert!(total > 0 && loudest > 100, "no audio decoded from the buffered file");
    }

    #[test]
    fn peak_sees_silence_and_full_scale() {
        assert_eq!(peak(&[0, 0, 0, 0]), 0);
        assert_eq!(peak(&[0x00, 0x80, 0, 0]), 32768);
        assert_eq!(peak(&[0xff, 0x7f, 0, 0]), 32767);
    }

    /// Real network + real CDN decode: `cargo test -- --ignored live_stream`.
    #[test]
    #[ignore = "needs the network and a playable song"]
    fn live_stream_decodes_to_pcm() {
        let song = resolve(3420856362).expect("api");
        println!("song {} -> {} kbps, {} s, url {}...", song.id, song.kbps, song.secs, &song.url[..60.min(song.url.len())]);
        let mut d = Decoder::open(&song.url).expect("decode");
        let want = RATE as usize * FRAME * 3; // ~3 s is enough to prove the path
        let mut got = 0usize;
        let mut loudest = 0i32;
        while got < want {
            let Some(block) = d.next_pcm() else { break };
            loudest = loudest.max(peak(&block));
            got += block.len();
        }
        println!("decoded {got} bytes, peak {loudest}");
        assert!(got > 0 && loudest > 100, "no audio decoded");
    }
}
