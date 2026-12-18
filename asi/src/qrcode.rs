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

//! A small QR encoder (byte mode, EC level M, versions 1-6): enough for a login URL of ~60 bytes, and no dependency.
//!
//! The game has no UI to type a password into, and a login link has to be shown *inside* the game, so the station's own
//! icon texture is turned into the code: scan it with the phone's NetEase app, confirm, and the mod is logged in.

/// Error-correction level M, versions 1-6: (total data codewords, EC codewords per block, block count).
const EC_M: [(usize, usize, usize); 7] = [
    (0, 0, 0),      // version 0 does not exist
    (16, 10, 1),    // 1
    (28, 16, 1),    // 2
    (44, 26, 1),    // 3
    (64, 18, 2),    // 4
    (86, 24, 2),    // 5
    (108, 16, 4),   // 6
];
/// Level L: fewer correction bits and (for our login URL) one version less, i.e. visibly bigger modules on the wheel.
const EC_L: [(usize, usize, usize); 7] = [
    (0, 0, 0),
    (19, 7, 1),     // 1
    (34, 10, 1),    // 2
    (55, 15, 1),    // 3
    (80, 20, 1),    // 4
    (108, 26, 1),   // 5
    (136, 18, 2),   // 6
];

pub struct Qr {
    pub version: u8,
    /// `size * size` modules, row-major, true = dark.
    pub modules: Vec<bool>,
    pub size: usize,
}

pub fn get(q: &Qr, x: usize, y: usize) -> bool { q.modules[y * q.size + x] }

/// Encodes `data` at the smallest version that fits, picking the mask with the lowest penalty.
pub fn encode(data: &[u8]) -> Option<Qr> {
    (1..=6).find_map(|v| encode_with(data, v, None))
}

/// Level L at the smallest version: fewer modules, so the login code stays readable at small icon sizes.
pub fn encode_low(data: &[u8]) -> Option<Qr> {
    (1..=6).find_map(|v| build(data, v, None, &EC_L, 0b01))
}

/// Encodes at exactly `version` (1-6); `mask` = None picks the best of the eight.
pub fn encode_with(data: &[u8], version: u8, mask: Option<u8>) -> Option<Qr> {
    build(data, version, mask, &EC_M, 0b00)
}

fn build(data: &[u8], version: u8, mask: Option<u8>, level: &[(usize, usize, usize); 7], ec_bits: u32) -> Option<Qr> {
    if !(1..=6).contains(&version) { return None; }
    let (data_cw, ec_cw, blocks) = level[version as usize];
    if data.len() + 2 > data_cw { return None; } // mode nibble + 8-bit count
    let codewords = with_ecc(data, version, data_cw, ec_cw, blocks)?;
    match mask {
        Some(m) if m < 8 => Some(draw(version, &codewords, m, ec_bits)),
        Some(_) => None,
        None => (0..8).map(|m| draw(version, &codewords, m, ec_bits)).min_by_key(penalty),
    }
}

fn with_ecc(data: &[u8], version: u8, data_cw: usize, ec_cw: usize, blocks: usize) -> Option<Vec<u8>> {
    // bit stream: mode 0100, 8-bit length, payload, terminator, pad
    let mut bits: Vec<bool> = Vec::with_capacity(data_cw * 8);
    let push = |bits: &mut Vec<bool>, v: u32, n: u32| { for i in (0..n).rev() { bits.push((v >> i) & 1 == 1); } };
    push(&mut bits, 0b0100, 4);
    if data.len() > 255 { return None; }
    push(&mut bits, data.len() as u32, 8);
    for &b in data { push(&mut bits, b as u32, 8); }
    let cap = data_cw * 8;
    if bits.len() > cap { return None; }
    // terminator: up to four zero bits, then zeros to the byte boundary, then the 0xEC/0x11 pad codewords
    for _ in 0..(cap - bits.len()).min(4) { bits.push(false); }
    while bits.len() % 8 != 0 { bits.push(false); }
    let mut cw: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b as u8)).collect();
    // pad codewords
    let pads = [0xECu8, 0x11];
    let mut i = 0;
    while cw.len() < data_cw { cw.push(pads[i % 2]); i += 1; }
    // split into equal blocks (true for EC M at versions 1-6), RS each, interleave data then EC
    let per = data_cw / blocks;
    let gen = rs_generator(ec_cw);
    let mut ecc: Vec<Vec<u8>> = Vec::with_capacity(blocks);
    for b in 0..blocks { ecc.push(rs_remainder(&cw[b * per..(b + 1) * per], &gen)); }
    let mut out = Vec::with_capacity(data_cw + ec_cw * blocks);
    for i in 0..per { for b in 0..blocks { out.push(cw[b * per + i]); } }
    for i in 0..ec_cw { for b in 0..blocks { out.push(ecc[b][i]); } }
    let _ = version;
    Some(out)
}

// ---- Reed-Solomon over GF(256), poly 0x11D ----

fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z: u8 = 0;
    for _ in 0..8 {
        if y & 1 != 0 { z ^= x; }
        let hi = x & 0x80 != 0;
        x <<= 1;
        if hi { x ^= 0x1D; }
        y >>= 1;
    }
    z
}

/// Generator polynomial of degree `deg`, highest power first (leading 1 dropped by the caller).
fn rs_generator(deg: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..deg {
        let mut next = vec![0u8; poly.len() + 1];
        for (i, &c) in poly.iter().enumerate() {
            next[i] ^= c;                       // * x
            next[i + 1] ^= gf_mul(c, root);     // * root
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    poly[1..].to_vec()
}

fn rs_remainder(data: &[u8], gen: &[u8]) -> Vec<u8> {
    let mut rem = vec![0u8; gen.len()];
    for &b in data {
        let factor = b ^ rem[0];
        rem.remove(0);
        rem.push(0);
        for (i, &g) in gen.iter().enumerate() { rem[i] ^= gf_mul(g, factor); }
    }
    rem
}

// ---- module placement ----

struct Grid { size: usize, m: Vec<bool>, f: Vec<bool> }

impl Grid {
    fn set(&mut self, x: usize, y: usize, dark: bool) { self.m[y * self.size + x] = dark; self.f[y * self.size + x] = true; }
    #[allow(dead_code)]
    fn get(&self, x: usize, y: usize) -> bool { self.m[y * self.size + x] }
    fn is_fn(&self, x: usize, y: usize) -> bool { self.f[y * self.size + x] }
    #[allow(dead_code)]
    fn color(&self, x: isize, y: isize) -> bool {
        if x < 0 || y < 0 || x >= self.size as isize || y >= self.size as isize { false } else { self.get(x as usize, y as usize) }
    }
}

fn draw(version: u8, codewords: &[u8], mask: u8, ec_bits: u32) -> Qr {
    let size = 4 * version as usize + 17;
    let mut g = Grid { size, m: vec![false; size * size], f: vec![false; size * size] };
    // timing
    for i in 0..size {
        g.set(6, i, i % 2 == 0);
        g.set(i, 6, i % 2 == 0);
    }
    // finders + separators
    for (cx, cy) in [(3isize, 3isize), (size as isize - 4, 3), (3, size as isize - 4)] {
        for dy in -4isize..=4 {
            for dx in -4isize..=4 {
                let dist = dx.abs().max(dy.abs());
                let (x, y) = (cx + dx, cy + dy);
                if x >= 0 && y >= 0 && x < size as isize && y < size as isize {
                    g.set(x as usize, y as usize, dist != 2 && dist != 4);
                }
            }
        }
    }
    // alignment (one pattern at the bottom-right for versions 2-6)
    if version >= 2 {
        let c = size as isize - 7;
        for dy in -2isize..=2 {
            for dx in -2isize..=2 {
                g.set((c + dx) as usize, (c + dy) as usize, dx.abs().max(dy.abs()) != 1);
            }
        }
    }
    // reserve the format areas so data placement skips them
    for i in 0..9 {
        if !g.is_fn(8, i) { g.set(8, i, false); }
        if !g.is_fn(i, 8) { g.set(i, 8, false); }
    }
    for i in 0..8 {
        if !g.is_fn(size - 1 - i, 8) { g.set(size - 1 - i, 8, false); }
        if !g.is_fn(8, size - 1 - i) { g.set(8, size - 1 - i, false); }
    }
    // data, zigzag from the bottom right
    let bits: Vec<bool> = codewords.iter().flat_map(|&b| (0..8).rev().map(move |i| (b >> i) & 1 == 1)).collect();
    let mut i = 0usize;
    let mut right = size as isize - 1;
    while right >= 1 {
        if right == 6 { right = 5; }
        for vert in 0..size {
            for j in 0..2 {
                let x = (right - j) as usize;
                let upward = ((right + 1) & 2) == 0;
                let y = if upward { size - 1 - vert } else { vert };
                if !g.is_fn(x, y) {
                    // the last modules past the data are the remainder bits: zero, but still masked
                    let mut dark = match bits.get(i) { Some(&b) => { i += 1; b } None => false };
                    if masked(mask, x, y) { dark = !dark; }
                    g.set(x, y, dark);
                }
            }
        }
        right -= 2;
    }
    // format information (EC level + mask), two copies, XOR 0x5412
    let data_bits = (ec_bits << 3) | mask as u32;
    let mut rem = data_bits;
    for _ in 0..10 { rem = (rem << 1) ^ ((rem >> 9) * 0x537); }
    let bits15 = ((data_bits << 10) | rem) ^ 0x5412;
    let bit = |i: usize| (bits15 >> i) & 1 == 1;
    for i in 0..6 { g.set(8, i, bit(i)); }
    g.set(8, 7, bit(6));
    g.set(8, 8, bit(7));
    g.set(7, 8, bit(8));
    for i in 9..15 { g.set(14 - i, 8, bit(i)); }
    for i in 0..8 { g.set(size - 1 - i, 8, bit(i)); }
    for i in 8..15 { g.set(8, size - 15 + i, bit(i)); }
    g.set(8, size - 8, true); // the dark module
    Qr { version, modules: g.m, size }
}

fn masked(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => (x / 3 + y / 2) % 2 == 0,
        5 => (x * y) % 2 + (x * y) % 3 == 0,
        6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
        _ => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
    }
}

/// Standard four-rule penalty; the mask with the lowest score is used.
fn penalty(q: &Qr) -> u32 {
    let n = q.size;
    let mut p = 0u32;
    // rule 1: runs of 5+
    for i in 0..n {
        for horizontal in [true, false] {
            let mut run = 1u32;
            let mut prev = if horizontal { q.modules[i * n] } else { q.modules[i] };
            for j in 1..n {
                let cur = if horizontal { q.modules[i * n + j] } else { q.modules[j * n + i] };
                if cur == prev { run += 1; } else { if run >= 5 { p += run - 2; } run = 1; prev = cur; }
            }
            if run >= 5 { p += run - 2; }
        }
    }
    // rule 2: 2x2 blocks
    for y in 0..n - 1 {
        for x in 0..n - 1 {
            let c = q.modules[y * n + x];
            if c == q.modules[y * n + x + 1] && c == q.modules[(y + 1) * n + x] && c == q.modules[(y + 1) * n + x + 1] {
                p += 3;
            }
        }
    }
    // rule 3: finder-like patterns
    let pat = [true, false, true, true, true, false, true];
    for y in 0..n {
        for x in 0..n {
            for horizontal in [true, false] {
                let fits = (0..7).all(|k| {
                    let (xx, yy) = if horizontal { (x + k, y) } else { (x, y + k) };
                    xx < n && yy < n && q.modules[yy * n + xx] == pat[k]
                });
                if fits {
                    // 4 light modules on either side
                    let before = (1..=4).all(|k| if horizontal { x as isize - k as isize >= 0 && !q.modules[y * n + (x - k)] } else { y as isize - k as isize >= 0 && !q.modules[(y - k) * n + x] });
                    let after = (1..=4).all(|k| {
                        let (xx, yy) = if horizontal { (x + 6 + k, y) } else { (x, y + 6 + k) };
                        xx < n && yy < n && !q.modules[yy * n + xx]
                    });
                    if before || after { p += 40; }
                }
            }
        }
    }
    // rule 4: dark/light balance
    let dark = q.modules.iter().filter(|&&d| d).count();
    let total = n * n;
    let k = (dark as f64 * 20.0 / total as f64).abs() as u32;
    p + k.saturating_sub(10) * 10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_login_url_and_stays_inside_the_version() {
        let url = "https://music.163.com/login?codekey=0123456789abcdef0123456789abcdef";
        let q = encode(url.as_bytes()).expect("fits");
        assert!(q.version >= 3 && q.version <= 6, "version {}", q.version);
        assert_eq!(q.size, 4 * q.version as usize + 17);
    }

    #[test]
    fn rejects_what_cannot_fit() {
        let long = vec![b'x'; 200];
        assert!(encode(&long).is_none());
    }

    #[test]
    fn finder_patterns_are_in_three_corners() {
        let q = encode(b"https://music.163.com/login?codekey=0123456789abcdef").unwrap();
        for (cx, cy) in [(0, 0), (q.size - 7, 0), (0, q.size - 7)] {
            for dy in 0..7 { for dx in 0..7 {
                let d = dx == 0 || dx == 6 || dy == 0 || dy == 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4);
                assert_eq!(get(&q, cx + dx, cy + dy), d, "finder at ({cx},{cy}) offset ({dx},{dy})");
            } }
        }
        // timing pattern alternates on row 6
        for x in 8..q.size - 8 { assert_eq!(get(&q, x, 6), x % 2 == 0); }
    }

    /// Prints the matrix so it can be diffed against a reference encoder (dev aid; no assertion on looks).
    #[test]
    #[ignore]
    fn dump_matrix() {
        let q = encode_with(b"https://music.163.com/login?codekey=b44dae5f-bc78-40f5-ae1d-fe26b47937f9", 5, Some(0)).unwrap();
        println!("size {}", q.size);
        let (data_cw, ec_cw, blocks) = EC_M[5];
        let cw = with_ecc(b"https://music.163.com/login?codekey=b44dae5f-bc78-40f5-ae1d-fe26b47937f9", 5, data_cw, ec_cw, blocks).unwrap();
        println!("cw {}", cw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(""));
        for y in 0..q.size {
            let row: String = (0..q.size).map(|x| if get(&q, x, y) { '#' } else { '.' }).collect();
            println!("{row}");
        }
    }
}
