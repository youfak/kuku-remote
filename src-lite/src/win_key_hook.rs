//! Win7-compatible native `WH_KEYBOARD_LL` system shortcut hook for `kuku-remote-lite`.
//!
//! Captures OS-reserved chords (`Alt+Tab`, `Alt+Shift+Tab`, `Alt+Esc`, `Alt+F4`, `Win+*`) when
//! the remote stage screen is focused and forwards them as genuine USB HID usages while
//! preserving 1-to-1 key-down/key-up pairing so `Alt`/`Win` never get stuck locally or remotely.

#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_LCTRL: u8 = 0x01;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_LSHIFT: u8 = 0x02;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_LALT: u8 = 0x04;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_LWIN: u8 = 0x08;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_RCTRL: u8 = 0x10;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_RSHIFT: u8 = 0x20;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_RALT: u8 = 0x40;
#[cfg(any(target_os = "windows", test))]
pub(crate) const MOD_RWIN: u8 = 0x80;

#[cfg(any(target_os = "windows", test))]
const LLKHF_EXTENDED: u32 = 0x01;
#[cfg(any(target_os = "windows", test))]
const LLKHF_LOWER_IL_INJECTED: u32 = 0x02;
#[cfg(any(target_os = "windows", test))]
const LLKHF_INJECTED: u32 = 0x10;
#[cfg(any(target_os = "windows", test))]
const LLKHF_ALTDOWN: u32 = 0x20;

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn is_self_injected_kuku_key(flags: u32, extra_info: usize) -> bool {
    (flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)) != 0
        && extra_info == kuku_remote_backend::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO
}

#[cfg(any(target_os = "windows", test))]
#[inline]
pub(crate) fn should_prefer_null_hmod_on_retry(zero_delta_streak: u32) -> bool {
    zero_delta_streak % 2 == 1
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookHidEvent {
    pub hid_usage: u16,
    pub pressed: bool,
    pub modifiers: u8,
}

#[cfg(any(target_os = "windows", test))]
fn canonical_win_vk(vk: u32, scan_code: u32, flags: u32) -> u32 {
    let ext = (flags & LLKHF_EXTENDED) != 0;
    match vk {
        0x10 => {
            if scan_code == 0x36 {
                0xA1
            } else {
                0xA0
            }
        }
        0x11 => {
            if ext {
                0xA3
            } else {
                0xA2
            }
        }
        0x12 => {
            if ext {
                0xA5
            } else {
                0xA4
            }
        }
        other => other,
    }
}

#[cfg(any(target_os = "windows", test))]
fn modifier_bit_for_vk(canon_vk: u32) -> u8 {
    match canon_vk {
        0xA2 => MOD_LCTRL,
        0xA3 => MOD_RCTRL,
        0xA0 => MOD_LSHIFT,
        0xA1 => MOD_RSHIFT,
        0xA4 => MOD_LALT,
        0xA5 => MOD_RALT,
        0x5B => MOD_LWIN,
        0x5C => MOD_RWIN,
        _ => 0,
    }
}

#[cfg(any(target_os = "windows", test))]
fn win32_vk_to_hid_usage(canon_vk: u32, flags: u32) -> Option<u16> {
    let ext = (flags & LLKHF_EXTENDED) != 0;
    Some(match canon_vk {
        0x41..=0x5A => 0x04 + (canon_vk - 0x41) as u16,
        0x31..=0x39 => 0x1E + (canon_vk - 0x31) as u16,
        0x30 => 0x27,
        0x0D => {
            if ext {
                0x58
            } else {
                0x28
            }
        }
        0x1B => 0x29,
        0x08 => 0x2A,
        0x09 => 0x2B,
        0x20 => 0x2C,
        0xBD => 0x2D,
        0xBB => 0x2E,
        0xDB => 0x2F,
        0xDD => 0x30,
        0xDC => 0x31,
        0xBA => 0x33,
        0xDE => 0x34,
        0xC0 => 0x35,
        0xBC => 0x36,
        0xBE => 0x37,
        0xBF => 0x38,
        0x70..=0x7B => 0x3A + (canon_vk - 0x70) as u16,
        0x2C => 0x46,
        0x2D => 0x49,
        0x24 => 0x4A,
        0x21 => 0x4B,
        0x2E => 0x4C,
        0x23 => 0x4D,
        0x22 => 0x4E,
        0x27 => 0x4F,
        0x25 => 0x50,
        0x28 => 0x51,
        0x26 => 0x52,
        0xA2 => 0xE0,
        0xA0 => 0xE1,
        0xA4 => 0xE2,
        0x5B => 0xE3,
        0xA3 => 0xE4,
        0xA1 => 0xE5,
        0xA5 => 0xE6,
        0x5C => 0xE7,
        _ => return None,
    })
}

#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
pub struct LiteWinKeyFilter {
    held_vks: [u64; 4],
    swallowed_vks: [u64; 4],
    phys_mods: u8,
}

#[cfg(any(target_os = "windows", test))]
impl LiteWinKeyFilter {
    #[inline]
    fn is_set(words: &[u64; 4], vk: usize) -> bool {
        (words[vk >> 6] & (1u64 << (vk & 63))) != 0
    }

    #[inline]
    fn set(words: &mut [u64; 4], vk: usize) {
        words[vk >> 6] |= 1u64 << (vk & 63);
    }

    #[inline]
    fn clear(words: &mut [u64; 4], vk: usize) -> bool {
        let mask = 1u64 << (vk & 63);
        let w = &mut words[vk >> 6];
        let was = (*w & mask) != 0;
        *w &= !mask;
        was
    }

    /// Reconciles unswallowed modifier VKs against `GetAsyncKeyState` so missed key-ups while
    /// unfocused (e.g. pressing `Win+D` on the local desktop or interacting with UAC) never leave
    /// `held_vks` poisoned and cause subsequent remote chords to pass through locally.
    pub fn sync_unswallowed_os_modifiers(&mut self, os_mods: u8) {
        const MAP: [(u32, u8); 8] = [
            (0xA2, MOD_LCTRL),
            (0xA3, MOD_RCTRL),
            (0xA0, MOD_LSHIFT),
            (0xA1, MOD_RSHIFT),
            (0xA4, MOD_LALT),
            (0xA5, MOD_RALT),
            (0x5B, MOD_LWIN),
            (0x5C, MOD_RWIN),
        ];
        for (vk, bit) in MAP {
            let idx = vk as usize;
            if Self::is_set(&self.swallowed_vks, idx) {
                continue;
            }
            if (os_mods & bit) != 0 {
                Self::set(&mut self.held_vks, idx);
                self.phys_mods |= bit;
            } else {
                Self::clear(&mut self.held_vks, idx);
                self.phys_mods &= !bit;
            }
        }
    }

    pub fn process_key(
        &mut self,
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        extra_info: usize,
        is_down: bool,
        stage_focused: bool,
    ) -> (bool, Option<HookHidEvent>) {
        if is_self_injected_kuku_key(flags, extra_info) || vk_code == 0 || vk_code >= 256 {
            return (false, None);
        }
        let canon_vk = canonical_win_vk(vk_code, scan_code, flags);
        let vk = canon_vk as usize;
        let mod_bit = modifier_bit_for_vk(canon_vk);
        let was_held = Self::is_set(&self.held_vks, vk);
        let was_swallowed = Self::is_set(&self.swallowed_vks, vk);
        if is_down {
            Self::set(&mut self.held_vks, vk);
        } else {
            Self::clear(&mut self.held_vks, vk);
        }

        let next_mods = if is_down {
            self.phys_mods | mod_bit
        } else {
            self.phys_mods & !mod_bit
        };

        if !is_down {
            self.phys_mods = next_mods;
            if Self::clear(&mut self.swallowed_vks, vk) {
                let emit = win32_vk_to_hid_usage(canon_vk, flags).map(|hid_usage| HookHidEvent {
                    hid_usage,
                    pressed: false,
                    modifiers: self.phys_mods,
                });
                return (true, emit);
            }
            return (false, None);
        }

        if !stage_focused {
            self.phys_mods = next_mods;
            return (false, None);
        }

        // Never hijack a key whose initial press passed through to Windows before focus arrived
        // (e.g. returning via `Alt+Tab` while `Alt` is still held).
        if was_held && !was_swallowed {
            self.phys_mods = next_mods;
            return (false, None);
        }

        let Some(hid_usage) = win32_vk_to_hid_usage(canon_vk, flags) else {
            self.phys_mods = next_mods;
            return (false, None);
        };

        let effective_mods =
            if (flags & LLKHF_ALTDOWN) != 0 && (next_mods & (MOD_LALT | MOD_RALT)) == 0 {
                next_mods | MOD_LALT
            } else {
                next_mods
            };
        let any_alt = (effective_mods & (MOD_LALT | MOD_RALT)) != 0;
        let any_win = (effective_mods & (MOD_LWIN | MOD_RWIN)) != 0;
        let should_swallow = was_swallowed
            || matches!(canon_vk, 0x5B | 0x5C | 0xA4 | 0xA5)
            || any_alt
            || any_win;

        self.phys_mods = next_mods;
        if should_swallow {
            Self::set(&mut self.swallowed_vks, vk);
            (
                true,
                Some(HookHidEvent {
                    hid_usage,
                    pressed: true,
                    modifiers: effective_mods,
                }),
            )
        } else {
            (false, None)
        }
    }

    pub fn drain_swallowed_releases(&mut self) -> Vec<HookHidEvent> {
        let mut out = Vec::new();
        for vk in 1u32..256 {
            if Self::clear(&mut self.swallowed_vks, vk as usize) {
                let mod_bit = modifier_bit_for_vk(vk);
                self.phys_mods &= !mod_bit;
                let flags = if matches!(vk, 0xA3 | 0xA5) {
                    LLKHF_EXTENDED
                } else {
                    0
                };
                if let Some(hid_usage) = win32_vk_to_hid_usage(vk, flags) {
                    out.push(HookHidEvent {
                        hid_usage,
                        pressed: false,
                        modifiers: self.phys_mods,
                    });
                }
            }
        }
        self.held_vks = [0; 4];
        self.phys_mods = 0;
        out
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use kuku_remote::KrpRemoteClient;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Arc, Mutex, OnceLock};

    const WH_KEYBOARD_LL: i32 = 13;
    const HC_ACTION: i32 = 0;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const WM_APP_SYNC_ARM: u32 = 0x8001;
    const WM_APP_REFRESH_HOOK: u32 = 0x8002;
    const PM_NOREMOVE: u32 = 0x0000;
    const THREAD_PRIORITY_HIGHEST: i32 = 2;

    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct RectW {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct GuiThreadInfo {
        cb_size: u32,
        flags: u32,
        hwnd_active: *mut c_void,
        hwnd_focus: *mut c_void,
        hwnd_capture: *mut c_void,
        hwnd_menu_owner: *mut c_void,
        hwnd_move_size: *mut c_void,
        hwnd_caret: *mut c_void,
        rc_caret: RectW,
    }

    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
    }

    // Do NOT add `#[link(name = "user32")]` or `#[link(name = "kernel32")]` here:
    // root-crate `#[link]` attrs are placed BEFORE `build.rs`'s `yy_thunks_win7.lib`
    // on MSVC `link.exe`, causing LNK2005 multiply-defined symbols on Win7 builds.
    // Dependencies (`kuku-remote-backend`, `winit`, `windows-sys`) already link both
    // `user32.lib` and `kernel32.lib` AFTER `yy_thunks_win7.lib`.
    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            lpfn: unsafe extern "system" fn(i32, usize, isize) -> isize,
            hmod: *mut c_void,
            dw_thread_id: u32,
        ) -> *mut c_void;
        fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
        fn CallNextHookEx(hhk: *mut c_void, n_code: i32, w_param: usize, l_param: isize) -> isize;
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn GetGUIThreadInfo(id_thread: u32, lpgui: *mut GuiThreadInfo) -> i32;
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn PeekMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
            w_remove_msg: u32,
        ) -> i32;
        fn GetMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn PostThreadMessageW(
            id_thread: u32,
            msg: u32,
            w_param: usize,
            l_param: isize,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    }

    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThread() -> *mut c_void;
        fn GetCurrentThreadId() -> u32;
        fn SetThreadPriority(h_thread: *mut c_void, n_priority: i32) -> i32;
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn GetLastError() -> u32;
    }

    enum HookDispatchItem {
        Key {
            client: Option<Arc<KrpRemoteClient>>,
            event: HookHidEvent,
        },
        Diag {
            level: kuku_proto::DiagLevel,
            message: String,
        },
    }

    thread_local! {
        static THREAD_LOCAL_FILTER: RefCell<LiteWinKeyFilter> =
            RefCell::new(LiteWinKeyFilter::default());
    }

    static HOOK_ARMED: AtomicBool = AtomicBool::new(false);
    static HOOK_STARTED: AtomicBool = AtomicBool::new(false);
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static HOOK_CALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
    static WATCHDOG_LAST_CB_COUNT: AtomicU64 = AtomicU64::new(u64::MAX);
    static WATCHDOG_LAST_REFRESH_MS: AtomicU64 = AtomicU64::new(0);
    static WATCHDOG_ZERO_STREAK: AtomicU32 = AtomicU32::new(0);
    static HOOK_START_INSTANT: OnceLock<std::time::Instant> = OnceLock::new();
    static EVENT_TX: OnceLock<SyncSender<HookDispatchItem>> = OnceLock::new();
    static ACTIVE_CLIENT: OnceLock<Mutex<Option<Arc<KrpRemoteClient>>>> = OnceLock::new();
    static DRAIN_CLIENT: OnceLock<Mutex<Option<Arc<KrpRemoteClient>>>> = OnceLock::new();

    fn monotonic_ms() -> u64 {
        HOOK_START_INSTANT
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis() as u64
    }

    fn get_or_spawn_event_tx() -> &'static SyncSender<HookDispatchItem> {
        EVENT_TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<HookDispatchItem>(256);
            let _ = std::thread::Builder::new()
                .name("kuku-lite-keyhook-dispatch".into())
                .spawn(move || {
                    while let Ok(item) = rx.recv() {
                        match item {
                            HookDispatchItem::Key { client, event } => {
                                let cli = client.or_else(|| {
                                    ACTIVE_CLIENT
                                        .get()
                                        .and_then(|l| l.lock().ok())
                                        .and_then(|g| g.clone())
                                });
                                if let Some(c) = cli {
                                    let _ = c.send_hid_key_with_modifiers(
                                        event.hid_usage,
                                        event.pressed,
                                        event.modifiers,
                                    );
                                }
                            }
                            HookDispatchItem::Diag { level, message } => {
                                kuku_proto::record_diag(level, "lite.keyhook", &message);
                            }
                        }
                    }
                });
            tx
        })
    }

    fn post_diag(level: kuku_proto::DiagLevel, message: String) {
        if let Some(tx) = EVENT_TX.get() {
            let _ = tx.try_send(HookDispatchItem::Diag { level, message });
        }
    }

    fn query_async_os_modifiers() -> u8 {
        const CHECKS: [(i32, u8); 8] = [
            (0xA2, MOD_LCTRL),
            (0xA3, MOD_RCTRL),
            (0xA0, MOD_LSHIFT),
            (0xA1, MOD_RSHIFT),
            (0xA4, MOD_LALT),
            (0xA5, MOD_RALT),
            (0x5B, MOD_LWIN),
            (0x5C, MOD_RWIN),
        ];
        let mut mods = 0u8;
        for (vk, bit) in CHECKS {
            if (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0 {
                mods |= bit;
            }
        }
        mods
    }

    fn is_own_window_foreground() -> bool {
        let mut fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            let mut gui = GuiThreadInfo {
                cb_size: std::mem::size_of::<GuiThreadInfo>() as u32,
                flags: 0,
                hwnd_active: std::ptr::null_mut(),
                hwnd_focus: std::ptr::null_mut(),
                hwnd_capture: std::ptr::null_mut(),
                hwnd_menu_owner: std::ptr::null_mut(),
                hwnd_move_size: std::ptr::null_mut(),
                hwnd_caret: std::ptr::null_mut(),
                rc_caret: RectW {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
            };
            if unsafe { GetGUIThreadInfo(0, &mut gui) } != 0 {
                fg = if !gui.hwnd_active.is_null() {
                    gui.hwnd_active
                } else {
                    gui.hwnd_focus
                };
            }
        }
        if fg.is_null() || unsafe { IsIconic(fg) } != 0 {
            return false;
        }
        let mut pid: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(fg, &mut pid) };
        pid != 0 && pid == unsafe { GetCurrentProcessId() }
    }

    fn send_event_now(evt: HookHidEvent) {
        if let Some(tx) = EVENT_TX.get() {
            let _ = tx.try_send(HookDispatchItem::Key {
                client: None,
                event: evt,
            });
        }
    }

    unsafe extern "system" fn ll_keyboard_proc(
        n_code: i32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        if n_code == HC_ACTION && l_param != 0 {
            let is_down = matches!(w_param, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_up = matches!(w_param, WM_KEYUP | WM_SYSKEYUP);
            if is_down || is_up {
                HOOK_CALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
                let info = unsafe { &*(l_param as *const KbdLlHookStruct) };
                let focused = HOOK_ARMED.load(Ordering::Acquire) && is_own_window_foreground();
                if focused {
                    WATCHDOG_ZERO_STREAK.store(0, Ordering::Release);
                    WATCHDOG_LAST_CB_COUNT.store(u64::MAX, Ordering::Release);
                }
                let (swallow, emit) = THREAD_LOCAL_FILTER.with(|cell| {
                    let Ok(mut filter) = cell.try_borrow_mut() else {
                        return (false, None);
                    };
                    if focused {
                        filter.sync_unswallowed_os_modifiers(query_async_os_modifiers());
                    }
                    filter.process_key(
                        info.vk_code,
                        info.scan_code,
                        info.flags,
                        info.dw_extra_info,
                        is_down,
                        focused,
                    )
                });
                if let Some(evt) = emit {
                    send_event_now(evt);
                }
                if swallow {
                    return 1;
                }
            }
        }
        unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) }
    }

    fn install_hook_handle() -> *mut c_void {
        let prefer_null =
            should_prefer_null_hmod_on_retry(WATCHDOG_ZERO_STREAK.load(Ordering::Acquire));
        let (mut hhk, mut hmod_mode) = if prefer_null {
            (
                unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, std::ptr::null_mut(), 0) },
                "null",
            )
        } else {
            let hmod = unsafe { GetModuleHandleW(std::ptr::null()) };
            (
                unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, hmod, 0) },
                "exe_module",
            )
        };
        if hhk.is_null() {
            if prefer_null {
                let hmod = unsafe { GetModuleHandleW(std::ptr::null()) };
                let fallback =
                    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, hmod, 0) };
                if !fallback.is_null() {
                    hhk = fallback;
                    hmod_mode = "exe_module";
                }
            } else {
                let fallback = unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, std::ptr::null_mut(), 0)
                };
                if !fallback.is_null() {
                    hhk = fallback;
                    hmod_mode = "null";
                }
            }
        }
        if hhk.is_null() {
            let err = unsafe { GetLastError() };
            post_diag(
                kuku_proto::DiagLevel::Warn,
                format!("WH_KEYBOARD_LL install failed err={err}"),
            );
        } else {
            post_diag(
                kuku_proto::DiagLevel::Info,
                format!("WH_KEYBOARD_LL installed hmod={hmod_mode}"),
            );
        }
        hhk
    }

    fn drain_thread_local_releases_to(cli: &Arc<KrpRemoteClient>) {
        let releases = THREAD_LOCAL_FILTER.with(|cell| {
            cell.try_borrow_mut()
                .map(|mut f| f.drain_swallowed_releases())
                .unwrap_or_default()
        });
        let tx = EVENT_TX.get();
        for evt in releases {
            if let Some(sender) = tx
                && sender
                    .try_send(HookDispatchItem::Key {
                        client: Some(Arc::clone(cli)),
                        event: evt,
                    })
                    .is_ok()
            {
                continue;
            }
            let _ = cli.send_hid_key_with_modifiers(evt.hid_usage, false, evt.modifiers);
        }
    }

    fn sync_thread_hook_state(hhk: &mut *mut c_void, reason: &str) {
        if HOOK_ARMED.load(Ordering::Acquire) {
            if let Some(prev_cli) = DRAIN_CLIENT
                .get()
                .and_then(|l| l.lock().ok())
                .and_then(|mut g| g.take())
            {
                drain_thread_local_releases_to(&prev_cli);
            }
            if !hhk.is_null() && reason == "refresh" {
                unsafe {
                    let _ = UnhookWindowsHookEx(*hhk);
                }
                *hhk = std::ptr::null_mut();
            }
            if hhk.is_null() {
                THREAD_LOCAL_FILTER.with(|cell| {
                    if let Ok(mut f) = cell.try_borrow_mut() {
                        f.sync_unswallowed_os_modifiers(query_async_os_modifiers());
                    }
                });
                *hhk = install_hook_handle();
            }
        } else {
            if let Some(cli) = DRAIN_CLIENT
                .get()
                .and_then(|l| l.lock().ok())
                .and_then(|mut g| g.take())
                .or_else(|| {
                    ACTIVE_CLIENT
                        .get()
                        .and_then(|l| l.lock().ok())
                        .and_then(|g| g.clone())
                })
            {
                drain_thread_local_releases_to(&cli);
            }
            if !hhk.is_null() {
                unsafe {
                    let _ = UnhookWindowsHookEx(*hhk);
                }
                *hhk = std::ptr::null_mut();
                post_diag(
                    kuku_proto::DiagLevel::Info,
                    "WH_KEYBOARD_LL unhooked while idle".to_owned(),
                );
            }
        }
    }

    fn post_hook_thread_msg(msg: u32) {
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, msg, 0, 0);
            }
        }
    }

    fn ensure_hook_thread_started() {
        let _ = ACTIVE_CLIENT.get_or_init(|| Mutex::new(None));
        let _ = DRAIN_CLIENT.get_or_init(|| Mutex::new(None));
        let _ = get_or_spawn_event_tx();
        if HOOK_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("kuku-lite-keyhook".into())
            .spawn(|| {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                }
                let mut msg = Msg {
                    hwnd: std::ptr::null_mut(),
                    message: 0,
                    w_param: 0,
                    l_param: 0,
                    time: 0,
                    pt: Point { x: 0, y: 0 },
                };
                // Prime the Win32 message queue before publishing HOOK_THREAD_ID so
                // PostThreadMessageW never fails with ERROR_INVALID_THREAD_ID.
                unsafe {
                    let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                }
                HOOK_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);

                let mut hhk: *mut c_void = std::ptr::null_mut();
                sync_thread_hook_state(&mut hhk, "startup");

                while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                    match msg.message {
                        WM_APP_SYNC_ARM => sync_thread_hook_state(&mut hhk, "sync"),
                        WM_APP_REFRESH_HOOK => sync_thread_hook_state(&mut hhk, "refresh"),
                        _ => unsafe {
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        },
                    }
                }
                if !hhk.is_null() {
                    unsafe {
                        let _ = UnhookWindowsHookEx(hhk);
                    }
                }
                HOOK_THREAD_ID.store(0, Ordering::Release);
                HOOK_STARTED.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            HOOK_STARTED.store(false, Ordering::Release);
            post_diag(
                kuku_proto::DiagLevel::Warn,
                "kuku-lite-keyhook thread spawn failed".to_owned(),
            );
        }
    }

    pub fn update_capture_state(armed: bool, client: Option<Arc<KrpRemoteClient>>) {
        if armed {
            let mut changed = !HOOK_ARMED.load(Ordering::Acquire);
            let prev_client = if let Some(lock) = ACTIVE_CLIENT.get()
                && let Ok(mut g) = lock.lock()
            {
                let same = match (g.as_ref(), client.as_ref()) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    changed = true;
                    std::mem::replace(&mut *g, client)
                } else {
                    None
                }
            } else {
                changed = true;
                let lock = ACTIVE_CLIENT.get_or_init(|| Mutex::new(None));
                if let Ok(mut g) = lock.lock() {
                    std::mem::replace(&mut *g, client)
                } else {
                    None
                }
            };
            if let Some(prev) = prev_client
                && let Ok(mut g) = DRAIN_CLIENT.get_or_init(|| Mutex::new(None)).lock()
            {
                *g = Some(prev);
            }
            HOOK_ARMED.store(true, Ordering::Release);
            ensure_hook_thread_started();
            if changed {
                post_hook_thread_msg(WM_APP_SYNC_ARM);
            }
        } else {
            let was_armed = HOOK_ARMED.swap(false, Ordering::AcqRel);
            let prev_client = ACTIVE_CLIENT
                .get()
                .and_then(|l| l.lock().ok())
                .and_then(|mut g| g.take());
            if was_armed {
                if let Some(cli) = prev_client
                    && let Ok(mut g) = DRAIN_CLIENT.get_or_init(|| Mutex::new(None)).lock()
                {
                    *g = Some(cli);
                }
                post_hook_thread_msg(WM_APP_SYNC_ARM);
            }
        }
    }

    pub fn request_hook_refresh() {
        if !HOOK_ARMED.load(Ordering::Acquire) {
            return;
        }
        ensure_hook_thread_started();
        post_hook_thread_msg(WM_APP_REFRESH_HOOK);
    }

    pub fn notify_stage_key_activity() {
        if !HOOK_ARMED.load(Ordering::Acquire) {
            return;
        }
        let cb_count = HOOK_CALLBACK_COUNT.load(Ordering::Relaxed);
        let prev_cb = WATCHDOG_LAST_CB_COUNT.swap(cb_count, Ordering::AcqRel);
        if prev_cb == u64::MAX || prev_cb != cb_count {
            return;
        }
        let now_ms = monotonic_ms().max(1);
        let streak = WATCHDOG_ZERO_STREAK.load(Ordering::Acquire);
        let backoff_ms = match streak {
            0 => 1_000,
            1 => 2_000,
            2 => 4_000,
            _ => 8_000,
        };
        let last_refresh = WATCHDOG_LAST_REFRESH_MS.load(Ordering::Acquire);
        if last_refresh > 0 && now_ms.saturating_sub(last_refresh) < backoff_ms {
            return;
        }
        WATCHDOG_LAST_REFRESH_MS.store(now_ms, Ordering::Release);
        let next_streak = streak.saturating_add(1);
        WATCHDOG_ZERO_STREAK.store(next_streak, Ordering::Release);
        post_diag(
            kuku_proto::DiagLevel::Warn,
            format!("WH_KEYBOARD_LL watchdog re-seat cb_count={cb_count} streak={next_streak}"),
        );
        post_hook_thread_msg(WM_APP_REFRESH_HOOK);
    }
}

#[cfg(target_os = "windows")]
pub use imp::{notify_stage_key_activity, request_hook_refresh, update_capture_state};

#[cfg(not(target_os = "windows"))]
pub fn update_capture_state(
    _armed: bool,
    _client: Option<std::sync::Arc<kuku_remote::KrpRemoteClient>>,
) {
}

#[cfg(not(target_os = "windows"))]
pub fn request_hook_refresh() {}

#[cfg(not(target_os = "windows"))]
pub fn notify_stage_key_activity() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_tab_repeat_and_release_stays_paired() {
        let mut f = LiteWinKeyFilter::default();

        // AltLeft down
        let (sw, ev) = f.process_key(0xA4, 0x38, 0, 0, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0xE2,
                pressed: true,
                modifiers: MOD_LALT
            })
        );

        // First Tab down/up while Alt held
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x2B,
                pressed: true,
                modifiers: MOD_LALT
            })
        );
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, false, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x2B,
                pressed: false,
                modifiers: MOD_LALT
            })
        );

        // Alt+Shift+Tab while Alt still held
        let (sw, ev) = f.process_key(0xA0, 0x2A, LLKHF_ALTDOWN, 0, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().modifiers, MOD_LALT | MOD_LSHIFT);
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, 0, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().modifiers, MOD_LALT | MOD_LSHIFT);

        // Drain on focus loss releases Shift, Alt, and Tab cleanly.
        let rel = f.drain_swallowed_releases();
        assert_eq!(rel.len(), 3);
        assert!(rel.iter().all(|e| !e.pressed));
    }

    #[test]
    fn win_d_and_preheld_alt_passthrough() {
        let mut f = LiteWinKeyFilter::default();

        // Pre-held Alt before stage focus -> do not hijack Alt or steal its release.
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, false), (false, None));
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA4, 0x38, 0, 0, false, true), (false, None));

        // Win+D while focused -> both swallowed & forwarded.
        let (sw, ev) = f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().hid_usage, 0xE3);
        let (sw, ev) = f.process_key(0x44, 0x20, 0, 0, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x07,
                pressed: true,
                modifiers: MOD_LWIN
            })
        );
    }

    #[test]
    fn stale_win_cleared_by_os_modifier_sync_allows_win_d() {
        let mut f = LiteWinKeyFilter::default();

        // Simulate pressing Win while unfocused (e.g. local desktop Win+D) and missing key-up.
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, false),
            (false, None)
        );
        // Before reconciliation, a repeat Win down while focused would stay passed through.
        // Reconciling with GetAsyncKeyState reporting no modifiers held clears stale held_vks.
        f.sync_unswallowed_os_modifiers(0);

        let (sw, ev) = f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, 0, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().hid_usage, 0xE3);
        let (sw, ev) = f.process_key(0x44, 0x20, 0, 0, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x07,
                pressed: true,
                modifiers: MOD_LWIN
            })
        );
    }

    #[test]
    fn injected_filter_skips_only_kuku_self_injected_and_retry_alternates() {
        let mut f = LiteWinKeyFilter::default();
        let self_tag = kuku_remote_backend::desktop_host::KUKU_SYNTHETIC_WIN_EXTRA_INFO;

        // KuKu's own SendInput injection is passed through.
        assert_eq!(
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED | LLKHF_INJECTED, self_tag, true, true),
            (false, None)
        );

        // Third-party/OEM remapper injected Win+D is still swallowed and forwarded.
        let (sw, ev) =
            f.process_key(0x5B, 0x5B, LLKHF_EXTENDED | LLKHF_INJECTED, 0x1234, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().hid_usage, 0xE3);
        let (sw, ev) = f.process_key(0x44, 0x20, LLKHF_INJECTED, 0x1234, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x07,
                pressed: true,
                modifiers: MOD_LWIN
            })
        );

        assert!(!should_prefer_null_hmod_on_retry(0));
        assert!(should_prefer_null_hmod_on_retry(1));
        assert!(!should_prefer_null_hmod_on_retry(2));
        assert!(should_prefer_null_hmod_on_retry(3));
    }
}
