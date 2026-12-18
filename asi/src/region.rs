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

//! Region split for the client-free stream: a Chinese-locale Windows defaults to the NetEase chart; everywhere
//! else defaults to the local music library. Judged from the user default locale (no network, no extra
//! dependency). An explicit `stream_mode` in minuo_radio.toml overrides this; see streamsrc.rs / localsrc.rs.

use std::sync::OnceLock;
use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

/// True when the Windows user locale is a Chinese variant (Simplified/Traditional, mainland/Taiwan/HK/MO,
/// any `zh-*` tag). Used to pick the default client-free source: NetEase at home, the local library abroad.
pub fn is_cn() -> bool {
    static CN: OnceLock<bool> = OnceLock::new();
    *CN.get_or_init(|| {
        let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
        let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            // cannot read the locale: conservative, keep the NetEase path rather than dropping the user's music
            return true;
        }
        let name = String::from_utf16_lossy(&buf[..n as usize - 1]).to_ascii_lowercase();
        name.starts_with("zh")
    })
}
