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

//! Game layout facts (Xbox Series build b99f876b hosted by larp). Offsets only; see ../PLAN.md.
//! All reads are raw and unchecked: callers only pass addresses that came from the game's own pointers.

pub const GLOBAL_RVA: usize = 0xab5cdf8; // qword: pointer to the radio object R
pub const VTABLE_RVA: usize = 0x61da110; // R's vtable (sanity check)

pub const O_LIST: usize = 0x40;    // station pointer list (count O_COUNT); the first O_WHEEL entries are the wheel
pub const O_COUNT: usize = 0x840;  // u32
pub const O_WHEEL: usize = 0x964;  // u32
pub const O_CHANGE: usize = 0x978; // u32 change flag (write 0x00010001)
pub const O_CUR: usize = 0xF60;    // current station pointer (0 when out of a car)
pub const O_ON: usize = 0x1000;    // u8 radio on
pub const O_PLAYER_VEH: usize = 0xF90; // the player's vehicle (driver or passenger)
pub const FN_VEH_EMITTER: usize = 0x643e10; // (vehicle, u8 flags (bit 0 = "player drives"), u8 0) -> radio emitter
pub const EM_STATION: usize = 0x1c0;      // emitter -> station
pub const EM_STATE: usize = 0x38c;        // u32: 2 = playing (the player's car radio on); 0 = off (e.g. getting into a
                                          // parked car: the radio stays off until it starts); NPC car radios sit at 1

pub const ST_ASSET: usize = 0x360; // station -> asset record; asset+8 = u32 name hash

/// Pause Menu / Frontend / Modal globals for Xbox Series build 1.0.2.1 (`b99f876b74d4a77f`).
pub const UI_FRONTEND_ACTIVE: usize = 0x0984_8c01;
pub const USER_PAUSE: usize = 0x0abb_e2e0;
pub const MENU_PAUSE: usize = 0x0abb_e2e1;
pub const SYS_PAUSE: usize = 0x0744_6278;
pub const EXTRA_PAUSE: usize = 0x0745_3ed0;

#[inline]
pub fn any_pause_flag(frontend: u8, user_pause: u8, menu_pause: u8, sys_pause: u8, extra_pause: u32) -> bool {
    frontend != 0 || user_pause != 0 || menu_pause != 0 || sys_pause != 0 || extra_pause != 0
}

/// Safely reads GTA VI's pause/menu state from the mapped game image at `image`.
/// Returns `false` if `image == 0` or any global is unreadable.
pub fn is_game_paused(image: usize) -> bool {
    if image == 0 {
        return false;
    }
    unsafe {
        let read_u8 = |rva: usize| -> u8 {
            let a = image + rva;
            if crate::probe::readable(a, 1) { rb(a) } else { 0 }
        };
        let read_u32 = |rva: usize| -> u32 {
            let a = image + rva;
            if crate::probe::readable(a, 4) { rd(a) } else { 0 }
        };
        any_pause_flag(
            read_u8(UI_FRONTEND_ACTIVE),
            read_u8(USER_PAUSE),
            read_u8(MENU_PAUSE),
            read_u8(SYS_PAUSE),
            read_u32(EXTRA_PAUSE),
        )
    }
}

#[inline] pub unsafe fn rq(a: usize) -> usize { core::ptr::read_unaligned(a as *const usize) }
#[inline] pub unsafe fn rd(a: usize) -> u32 { core::ptr::read_unaligned(a as *const u32) }
#[inline] pub unsafe fn rb(a: usize) -> u8 { core::ptr::read_unaligned(a as *const u8) }

pub fn radio_object(image: usize) -> usize {
    unsafe {
        let r = rq(image + GLOBAL_RVA);
        if r == 0 { return 0; }
        if rq(r) != image + VTABLE_RVA { return 0; }
        r
    }
}
pub fn station_count(r: usize) -> u32 { unsafe { rd(r + O_COUNT) } }
pub fn wheel_count(r: usize) -> u32 { unsafe { rd(r + O_WHEEL) } }
pub fn current_station(r: usize) -> usize { unsafe { rq(r + O_CUR) } }
pub fn radio_on(r: usize) -> bool { unsafe { rb(r + O_ON) == 1 } }
/// The player's vehicle radio emitter, driver or passenger (0 = not in a vehicle): 0x643e10, the lookup the game's own
/// current-station code uses (0x643d90 -> 0x643db0), with the "player drives" bit given. The game passes R+0xFFF
/// there, so its answer (R+0xF60, written at image+0xad8828) is 0 for a passenger.
/// 0x643e10: vehicle+0x9c id -> 0x4dd3120 (table lookup) -> entity vcall +0x160 -> 0x4dd9c70(.., 0x6e24e5b7) + 0x70.
pub unsafe fn player_emitter(image: usize, r: usize) -> usize {
    let veh = rq(r + O_PLAYER_VEH);
    if veh == 0 { return 0; }
    let f: unsafe extern "system" fn(usize, u32, u32) -> usize = std::mem::transmute(image + FN_VEH_EMITTER);
    f(veh, 1, 0)
}

/// The station the player hears on the car radio (driver or passenger), 0 when the radio is off or not in a vehicle.
/// The radio flag R+0x1000 alone is not enough: getting into a parked car it is already 1 while the car radio is
/// still off (emitter state 0). Without a vehicle emitter: the game's own answer (R+0xF60, e.g. a scripted radio).
pub unsafe fn player_station(image: usize, r: usize) -> usize {
    let em = player_emitter(image, r);
    if em != 0 { return if rd(em + EM_STATE) == 2 { rq(em + EM_STATION) } else { 0 }; }
    current_station(r)
}
/// The station the player's car radio is tuned to, playing or not (emitter+0x1c0, as the wheel's song text helpers read
/// it); without a vehicle emitter, R+0xF60.
#[cfg(feature = "dev")]
pub unsafe fn player_tuned(image: usize, r: usize) -> usize {
    let em = player_emitter(image, r);
    if em != 0 { rq(em + EM_STATION) } else { current_station(r) }
}
pub fn station_at(r: usize, i: usize) -> usize { unsafe { rq(r + O_LIST + 8 * i) } }
pub fn station_hash(st: usize) -> u32 {
    unsafe {
        let a = rq(st + ST_ASSET);
        if a == 0 { 0 } else { rd(a + 8) }
    }
}
pub fn set_changed(r: usize) { unsafe { core::ptr::write_unaligned((r + O_CHANGE) as *mut u32, 0x00010001) } }

#[cfg(test)]
mod tests {
    use super::any_pause_flag;

    #[test]
    fn pause_flags_detect_any_active_pause_source() {
        assert!(!any_pause_flag(0, 0, 0, 0, 0));
        assert!(any_pause_flag(1, 0, 0, 0, 0));
        assert!(any_pause_flag(0, 1, 0, 0, 0));
        assert!(any_pause_flag(0, 0, 1, 0, 0));
        assert!(any_pause_flag(0, 0, 0, 1, 0));
        assert!(any_pause_flag(0, 0, 0, 0, 1));
    }
}
