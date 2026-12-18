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

//! Minimal tag reader for the local music library (localsrc.rs): title, artist and embedded cover art straight
//! from the file, with no extra dependency.
//!
//! Supported: ID3v2 (mp3: TIT2 / TPE1 / APIC, v2.2 TT2 / TP1 / PIC) with an ID3v1 tail fallback; FLAC
//! (VORBIS_COMMENT + PICTURE); MP4 / M4A (moov/udta/meta/ilst: ©nam, ©ART, covr). Everything else (wma, ogg, ...)
//! simply returns empty fields and the caller falls back to the file name and the folder cover. Malformed data
//! never panics: every read is bounds-checked and a broken file just yields `None` fields.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What a file's own tags say. `None` fields let the caller fall back to the file name / the folder cover.
#[derive(Default, Debug, Clone)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub picture: Option<Vec<u8>>,
}

/// Read the tags of `path`; an unreadable or untagged file gives an empty [`Tags`].
pub fn read(path: &Path) -> Tags {
    let Ok(mut f) = File::open(path) else { return Tags::default() };
    let mut head = [0u8; 12];
    let n = f.read(&mut head).unwrap_or(0);
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let tags = if n >= 10 && &head[..3] == b"ID3" {
        // the probe read 12 bytes; the ID3v2 header is 10, so the tag body starts at offset 10
        let _ = f.seek(SeekFrom::Start(10));
        id3v2(&mut f, &head, len)
    } else if n >= 4 && &head[..4] == b"fLaC" {
        let _ = f.seek(SeekFrom::Start(4));
        flac(&mut f)
    } else if n >= 12 && &head[4..8] == b"ftyp" {
        let _ = f.seek(SeekFrom::Start(0));
        mp4(&mut f, len)
    } else {
        Tags::default()
    };
    if tags.title.is_none() && tags.artist.is_none() {
        return id3v1(&mut f, len).merged(tags);
    }
    tags
}

impl Tags {
    fn merged(self, other: Tags) -> Tags {
        Tags {
            title: self.title.or(other.title),
            artist: self.artist.or(other.artist),
            picture: self.picture.or(other.picture),
        }
    }
}

fn trim_field(s: String) -> Option<String> {
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    (!t.is_empty()).then_some(t)
}

// ── ID3v1 (last 128 bytes of an mp3: "TAG" + 30 title + 30 artist) ──────────────────────────────────────────────
fn id3v1(f: &mut File, len: u64) -> Tags {
    if len < 128 { return Tags::default(); }
    if f.seek(SeekFrom::Start(len - 128)).is_err() { return Tags::default(); }
    let mut buf = [0u8; 128];
    if f.read_exact(&mut buf).is_err() || &buf[..3] != b"TAG" { return Tags::default(); }
    let field = |b: &[u8]| -> Option<String> {
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        let s: String = b[..end].iter().map(|&c| c as char).collect();
        trim_field(s)
    };
    Tags { title: field(&buf[3..33]), artist: field(&buf[33..63]), picture: None }
}

// ── ID3v2 ───────────────────────────────────────────────────────────────────────────────────────────────────────
fn be32(b: &[u8]) -> usize { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize }
fn syncsafe(b: &[u8]) -> usize { ((b[0] as usize & 0x7f) << 21) | ((b[1] as usize & 0x7f) << 14) | ((b[2] as usize & 0x7f) << 7) | (b[3] as usize & 0x7f) }

fn id3v2(f: &mut File, head: &[u8; 12], file_len: u64) -> Tags {
    let ver = head[3];
    let flags = head[5];
    let size = syncsafe(&head[6..10]);
    if !(ver == 2 || ver == 3 || ver == 4) || size == 0 || size > (16 << 20) || size as u64 + 10 > file_len {
        return Tags::default();
    }
    let mut buf = vec![0u8; size];
    if f.read_exact(&mut buf).is_err() { return Tags::default(); }
    let mut i = 0usize;
    // extended header (v2.3: size excludes its own 4 bytes; v2.4: size includes itself)
    if flags & 0x40 != 0 && size >= 4 {
        if ver == 3 { let ext = be32(&buf[0..4]); i = (4 + ext).min(size); }
        else if ver == 4 { let ext = syncsafe(&buf[0..4]); i = ext.min(size); }
    }
    let mut out = Tags::default();
    while i < buf.len() {
        if ver == 2 {
            if i + 6 > buf.len() || buf[i] == 0 { break; }
            let id = &buf[i..i + 3];
            let sz = ((buf[i + 3] as usize) << 16) | ((buf[i + 4] as usize) << 8) | buf[i + 5] as usize;
            i += 6;
            if sz == 0 || i + sz > buf.len() { break; }
            let body = &buf[i..i + sz];
            match id {
                b"TT2" => out.title = decode_text(body),
                b"TP1" => out.artist = decode_text(body),
                b"PIC" => if out.picture.is_none() { out.picture = decode_pic(body, true); },
                _ => {}
            }
            i += sz;
        } else {
            if i + 10 > buf.len() || buf[i] == 0 { break; }
            let id = &buf[i..i + 4];
            let sz = if ver == 4 { syncsafe(&buf[i + 4..i + 8]) } else { be32(&buf[i + 4..i + 8]) };
            i += 10;
            if sz == 0 || i + sz > buf.len() { break; }
            let body = &buf[i..i + sz];
            match id {
                b"TIT2" => out.title = decode_text(body),
                b"TPE1" => out.artist = decode_text(body),
                b"APIC" => if out.picture.is_none() { out.picture = decode_pic(body, false); },
                _ => {}
            }
            i += sz;
        }
        if out.title.is_some() && out.artist.is_some() && out.picture.is_some() { break; }
    }
    out
}

/// Decode an ID3 text frame body (first byte = encoding).
fn decode_text(body: &[u8]) -> Option<String> {
    let (&enc, rest) = body.split_first()?;
    trim_field(decode_enc(enc, rest))
}

fn decode_enc(enc: u8, b: &[u8]) -> String {
    match enc {
        0 => b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect(), // ISO-8859-1
        1 => utf16(b, true),
        2 => utf16(b, false),
        _ => {
            let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            String::from_utf8_lossy(&b[..end]).into_owned()
        }
    }
}

fn utf16(b: &[u8], bom: bool) -> String {
    let (le, mut i) = if bom && b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        (true, 2)
    } else if bom && b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        (false, 2)
    } else {
        (false, 0)
    };
    let mut u: Vec<u16> = Vec::new();
    while i + 1 < b.len() {
        let c = if le { u16::from_le_bytes([b[i], b[i + 1]]) } else { u16::from_be_bytes([b[i], b[i + 1]]) };
        if c == 0 { break; }
        u.push(c);
        i += 2;
    }
    String::from_utf16_lossy(&u)
}

/// APIC (v2.3/4) / PIC (v2.2): `enc, [mime | 3-char format], type, description (enc), picture data`.
fn decode_pic(body: &[u8], v22: bool) -> Option<Vec<u8>> {
    let (&enc, rest) = body.split_first()?;
    let mut k;
    if v22 {
        k = 0; // 3-char format
        if rest.len() < 4 { return None; }
    } else {
        let mut i = 0;
        while i < rest.len() && rest[i] != 0 { i += 1; }
        if i + 1 >= rest.len() { return None; }
        k = i + 1;
    }
    k += 1; // picture type
    if k >= rest.len() { return None; }
    // description, terminated by a null in the frame's encoding (two bytes for UTF-16)
    if enc == 1 || enc == 2 {
        while k + 1 < rest.len() && !(rest[k] == 0 && rest[k + 1] == 0) { k += 2; }
        k += 2;
    } else {
        while k < rest.len() && rest[k] != 0 { k += 1; }
        k += 1;
    }
    if k >= rest.len() || rest.len() - k > (16 << 20) { return None; }
    let data = &rest[k..];
    (data.len() >= 64).then(|| data.to_vec())
}

// ── FLAC ───────────────────────────────────────────────────────────────────────────────────────────────────────
fn flac(f: &mut File) -> Tags {
    let mut out = Tags::default();
    for _ in 0..64 {
        let mut h = [0u8; 4];
        if f.read_exact(&mut h).is_err() { break; }
        let last = h[0] & 0x80 != 0;
        let typ = h[0] & 0x7f;
        let len = ((h[1] as usize) << 16) | ((h[2] as usize) << 8) | h[3] as usize;
        if len > (32 << 20) { break; }
        if typ == 4 || typ == 6 {
            let mut b = vec![0u8; len];
            if f.read_exact(&mut b).is_err() { break; }
            if typ == 4 { vorbis_comment(&b, &mut out); } else if out.picture.is_none() { flac_picture(&b, &mut out); }
        } else if last {
            break;
        } else if f.seek(SeekFrom::Current(len as i64)).is_err() {
            break;
        }
        if last { break; }
    }
    out
}

fn le32_at(b: &[u8], i: &mut usize) -> Option<usize> {
    if *i + 4 > b.len() { return None; }
    let v = u32::from_le_bytes([b[*i], b[*i + 1], b[*i + 2], b[*i + 3]]) as usize;
    *i += 4;
    Some(v)
}
fn be32_at(b: &[u8], i: &mut usize) -> Option<usize> {
    if *i + 4 > b.len() { return None; }
    let v = u32::from_be_bytes([b[*i], b[*i + 1], b[*i + 2], b[*i + 3]]) as usize;
    *i += 4;
    Some(v)
}

fn vorbis_comment(b: &[u8], out: &mut Tags) {
    let mut i = 0usize;
    let Some(vlen) = le32_at(b, &mut i) else { return };
    i = i.saturating_add(vlen);
    let Some(n) = le32_at(b, &mut i) else { return };
    for _ in 0..n.min(10_000) {
        let Some(l) = le32_at(b, &mut i) else { break };
        if l > b.len() - i { break; }
        let s = String::from_utf8_lossy(&b[i..i + l]);
        i += l;
        let Some((k, v)) = s.split_once('=') else { continue };
        match k.to_ascii_uppercase().as_str() {
            "TITLE" if out.title.is_none() => out.title = trim_field(v.to_string()),
            "ARTIST" if out.artist.is_none() => out.artist = trim_field(v.to_string()),
            _ => {}
        }
    }
}

fn flac_picture(b: &[u8], out: &mut Tags) {
    let mut i = 0usize;
    if be32_at(b, &mut i).is_none() { return; } // picture type
    let Some(mlen) = be32_at(b, &mut i) else { return };
    i = i.saturating_add(mlen);
    let Some(dlen) = be32_at(b, &mut i) else { return };
    i = i.saturating_add(dlen);
    i = i.saturating_add(16); // width, height, depth, colours
    let Some(plen) = be32_at(b, &mut i) else { return };
    if plen == 0 || plen > b.len() - i || plen > (16 << 20) { return; }
    out.picture = Some(b[i..i + plen].to_vec());
}

// ── MP4 / M4A (ISO base media + iTunes `ilst` atoms) ───────────────────────────────────────────────────────────
const MAX_BOX: u64 = 16 << 20;

/// Split a buffer into `(type, body)` boxes; stops at the first malformed header.
fn boxes(b: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut v = Vec::new();
    let mut i = 0usize;
    while i + 8 <= b.len() {
        let mut size = be32(&b[i..i + 4]);
        let typ = &b[i + 4..i + 8];
        let mut hdr = 8usize;
        if size == 1 {
            if i + 16 > b.len() { break; }
            size = u64::from_be_bytes([b[i + 8], b[i + 9], b[i + 10], b[i + 11], b[i + 12], b[i + 13], b[i + 14], b[i + 15]]) as usize;
            hdr = 16;
        } else if size == 0 {
            size = b.len() - i;
        }
        if size < hdr || size > b.len() - i { break; }
        v.push((typ, &b[i + hdr..i + size]));
        i += size;
    }
    v
}

/// Walk the top-level boxes for `moov` (skipping the huge `mdat` by going to the next box), read it, and pull
/// `ilst` out of it. `ftyp` is at offset 4 (the size field comes first), which is how [`read`] recognised it.
fn mp4(f: &mut File, total: u64) -> Tags {
    let mut pos = 0u64;
    let mut moov: Option<Vec<u8>> = None;
    while pos + 8 <= total {
        if f.seek(SeekFrom::Start(pos)).is_err() { break; }
        let mut h = [0u8; 8];
        if f.read_exact(&mut h).is_err() { break; }
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let typ = [h[4], h[5], h[6], h[7]];
        let mut hdr = 8u64;
        if size == 1 {
            let mut e = [0u8; 8];
            if f.read_exact(&mut e).is_err() { break; }
            size = u64::from_be_bytes(e);
            hdr = 16;
        } else if size == 0 {
            size = total.saturating_sub(pos);
        }
        if size < hdr { break; }
        if &typ == b"moov" {
            let n = (size - hdr).min(MAX_BOX) as usize;
            let mut buf = vec![0u8; n];
            if f.read_exact(&mut buf).is_ok() { moov = Some(buf); }
            break;
        }
        pos = pos.saturating_add(size);
    }
    let Some(moov) = moov else { return Tags::default() };
    let Some(ilst) = find_box(&moov, b"ilst", 6) else { return Tags::default() };
    parse_ilst(ilst)
}

/// Read the iTunes-style items of an `ilst` box (`©nam`, `©ART`, `covr`; each holds a `data` box whose first
/// 8 bytes are the data type and locale, followed by the value).
fn parse_ilst(ilst: &[u8]) -> Tags {
    let mut out = Tags::default();
    for (typ, body) in boxes(ilst) {
        if typ != b"\xa9nam" && typ != b"\xa9ART" && typ != b"covr" { continue; }
        for (dt, dbody) in boxes(body) {
            if dt != b"data" || dbody.len() < 8 { continue; } // 4-byte data type + 4-byte locale, then the value
            let val = &dbody[8..];
            if typ == b"covr" {
                if out.picture.is_none() && val.len() >= 64 && val.len() <= (16 << 20) {
                    out.picture = Some(val.to_vec());
                }
            } else {
                let s = trim_field(String::from_utf8_lossy(val).into_owned());
                if typ == b"\xa9nam" {
                    if out.title.is_none() { out.title = s; }
                } else if out.artist.is_none() {
                    out.artist = s;
                }
            }
        }
    }
    out
}

/// Locate a box by type anywhere in the container hierarchy (`moov` → `udta` → `meta` → `ilst`; `meta` carries a
/// 4-byte FullBox header before its children). Depth-limited so a malformed file cannot recurse forever.
fn find_box<'a>(buf: &'a [u8], want: &[u8; 4], depth: u8) -> Option<&'a [u8]> {
    if depth == 0 { return None; }
    for (typ, body) in boxes(buf) {
        if typ == want { return Some(body); }
        if matches!(typ, b"udta" | b"meta" | b"trak" | b"mdia" | b"moov") {
            let inner = if typ == b"meta" && body.len() >= 4 { &body[4..] } else { body };
            if let Some(found) = find_box(inner, want, depth - 1) { return Some(found); }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id3v2_text_and_apic() {
        // one v2.3 frame: id(4) size(4) flags(2) body
        let mut body = vec![0u8];
        body.extend_from_slice(b"Minuo Song");
        let mut frame = b"TIT2".to_vec();
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&body);
        let mut art = b"TPE1".to_vec();
        let ab = { let mut v = vec![3u8]; v.extend_from_slice("MINUØ".as_bytes()); v };
        art.extend_from_slice(&(ab.len() as u32).to_be_bytes());
        art.extend_from_slice(&[0, 0]);
        art.extend_from_slice(&ab);
        let mut frame2 = b"APIC".to_vec();
        let mut pic = vec![0u8];
        pic.extend_from_slice(b"image/jpeg\0");
        pic.push(3); // front cover
        pic.push(0); // empty description
        pic.extend(std::iter::repeat(0xABu8).take(100));
        frame2.extend_from_slice(&(pic.len() as u32).to_be_bytes());
        frame2.extend_from_slice(&[0, 0]);
        frame2.extend_from_slice(&pic);
        let mut all = frame.clone();
        all.extend_from_slice(&art);
        all.extend_from_slice(&frame2);
        let mut head = b"ID3\x03\x00\x00".to_vec();
        let sz = all.len();
        head.extend_from_slice(&[((sz >> 21) & 0x7f) as u8, ((sz >> 14) & 0x7f) as u8, ((sz >> 7) & 0x7f) as u8, (sz & 0x7f) as u8]);
        let mut file = head;
        file.extend_from_slice(&all);
        let path = std::env::temp_dir().join("vi_radio_tags_test.mp3");
        std::fs::write(&path, &file).unwrap();
        let t = read(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(t.title.as_deref(), Some("Minuo Song"));
        assert_eq!(t.artist.as_deref(), Some("MINUØ"));
        assert_eq!(t.picture.map(|p| p.len()), Some(100));
    }

    #[test]
    fn flac_vorbis_comment() {
        let mut vc = vec![];
        let vendor = b"test";
        vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        vc.extend_from_slice(vendor);
        vc.extend_from_slice(&2u32.to_le_bytes());
        for s in [&b"TITLE=Night Drive"[..], &b"ARTIST=MINU\xc3\x98"[..]] {
            vc.extend_from_slice(&(s.len() as u32).to_le_bytes());
            vc.extend_from_slice(s);
        }
        let mut out = Tags::default();
        vorbis_comment(&vc, &mut out);
        assert_eq!(out.title.as_deref(), Some("Night Drive"));
        assert_eq!(out.artist.as_deref(), Some("MINUØ"));
    }

    #[test]
    fn mp4_ilst_atoms() {
        let mut ilst = vec![];
        let item = |name: &[u8; 4], payload: &[u8]| -> Vec<u8> {
            // item box = size + name + data box; data box = size + "data" + type(4) + locale(4) + payload
            let data_total = 16 + payload.len();
            let mut it = ((data_total + 8) as u32).to_be_bytes().to_vec();
            it.extend_from_slice(name);
            it.extend_from_slice(&(data_total as u32).to_be_bytes());
            it.extend_from_slice(b"data");
            it.extend_from_slice(&0u32.to_be_bytes()); // type
            it.extend_from_slice(&0u32.to_be_bytes()); // locale
            it.extend_from_slice(payload);
            it
        };
        ilst.extend_from_slice(&item(b"\xa9nam", b"FM Tune"));
        ilst.extend_from_slice(&item(b"\xa9ART", b"MINU\xc3\x98"));
        ilst.extend_from_slice(&item(b"covr", &[0x77u8; 80]));
        let wrap = |name: &[u8; 4], body: Vec<u8>, full: bool| -> Vec<u8> {
            let mut b = (body.len() as u32 + 8 + if full { 4 } else { 0 }).to_be_bytes().to_vec();
            b.extend_from_slice(name);
            if full { b.extend_from_slice(&[0, 0, 0, 0]); }
            b.extend_from_slice(&body);
            b
        };
        let meta = wrap(b"meta", wrap(b"ilst", ilst, false), true);
        let udta = wrap(b"udta", meta, false);
        let moov = wrap(b"moov", udta, false);
        let path = std::env::temp_dir().join("vi_radio_tags_test.m4a");
        let mut file = vec![0, 0, 0, 24];
        file.extend_from_slice(b"ftypM4A ");
        file.extend_from_slice(&[0, 0, 0, 0]);
        file.extend_from_slice(b"M4A mp42");
        file.extend_from_slice(&moov);
        std::fs::write(&path, &file).unwrap();
        let t = read(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(t.title.as_deref(), Some("FM Tune"));
        assert_eq!(t.artist.as_deref(), Some("MINUØ"));
        assert_eq!(t.picture.map(|p| p.len()), Some(80));
    }

    #[test]
    fn garbage_never_panics() {
        let path = std::env::temp_dir().join("vi_radio_tags_test_garbage.bin");
        std::fs::write(&path, b"ID3\x04\x00\x00\x00\x00\x00\x20garbage").unwrap();
        let t = read(&path);
        assert!(t.title.is_none() && t.picture.is_none());
        let _ = std::fs::remove_file(&path);
    }
}