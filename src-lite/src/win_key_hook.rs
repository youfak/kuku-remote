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
const LLKHF_ALTDOWN: u32 = 0x20;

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

    pub fn process_key(
        &mut self,
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        is_down: bool,
        stage_focused: bool,
    ) -> (bool, Option<HookHidEvent>) {
        if vk_code == 0 || vk_code >= 256 {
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
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Arc, Mutex, OnceLock};

    const WH_KEYBOARD_LL: i32 = 13;
    const HC_ACTION: i32 = 0;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const LLKHF_INJECTED: u32 = 0x10;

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
        fn GetMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
    }

    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    }

    struct HookDispatchItem {
        client: Option<Arc<KrpRemoteClient>>,
        event: HookHidEvent,
    }

    static HOOK_ARMED: AtomicBool = AtomicBool::new(false);
    static HOOK_STARTED: AtomicBool = AtomicBool::new(false);
    static HOOK_LAST_FAIL_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static HOOK_START_INSTANT: OnceLock<std::time::Instant> = OnceLock::new();
    static FILTER: OnceLock<Mutex<LiteWinKeyFilter>> = OnceLock::new();
    static EVENT_TX: OnceLock<SyncSender<HookDispatchItem>> = OnceLock::new();
    static ACTIVE_CLIENT: OnceLock<Mutex<Option<Arc<KrpRemoteClient>>>> = OnceLock::new();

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
                        let cli = item.client.or_else(|| {
                            ACTIVE_CLIENT
                                .get()
                                .and_then(|l| l.lock().ok())
                                .and_then(|g| g.clone())
                        });
                        if let Some(client) = cli {
                            let _ = client.send_hid_key_with_modifiers(
                                item.event.hid_usage,
                                item.event.pressed,
                                item.event.modifiers,
                            );
                        }
                    }
                });
            tx
        })
    }

    fn is_own_window_foreground() -> bool {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        let _ = unsafe { GetWindowThreadProcessId(fg, &mut pid) };
        pid != 0 && pid == unsafe { GetCurrentProcessId() }
    }

    fn send_event_now(evt: HookHidEvent) {
        if let Some(tx) = EVENT_TX.get() {
            let _ = tx.try_send(HookDispatchItem {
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
                let info = unsafe { &*(l_param as *const KbdLlHookStruct) };
                if (info.flags & LLKHF_INJECTED) == 0 {
                    let focused = HOOK_ARMED.load(Ordering::Acquire) && is_own_window_foreground();
                    if let Some(lock) = FILTER.get()
                        && let Ok(mut filter) = lock.try_lock()
                    {
                        let (swallow, emit) = filter.process_key(
                            info.vk_code,
                            info.scan_code,
                            info.flags,
                            is_down,
                            focused,
                        );
                        if let Some(evt) = emit {
                            send_event_now(evt);
                        }
                        if swallow {
                            return 1;
                        }
                    }
                }
            }
        }
        unsafe { CallNextHookEx(std::ptr::null_mut(), n_code, w_param, l_param) }
    }

    fn ensure_hook_started() {
        let now_ms = monotonic_ms().max(1);
        let last_fail = HOOK_LAST_FAIL_MS.load(Ordering::Acquire);
        if last_fail > 0 && now_ms.saturating_sub(last_fail) < 5_000 {
            return;
        }
        if HOOK_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let _ = FILTER.get_or_init(|| Mutex::new(LiteWinKeyFilter::default()));
        let _ = ACTIVE_CLIENT.get_or_init(|| Mutex::new(None));
        let _ = get_or_spawn_event_tx();

        let _ = std::thread::Builder::new()
            .name("kuku-lite-keyhook".into())
            .spawn(|| {
                let hmod = unsafe { GetModuleHandleW(std::ptr::null()) };
                let mut hhk =
                    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, hmod, 0) };
                if hhk.is_null() {
                    hhk = unsafe {
                        SetWindowsHookExW(WH_KEYBOARD_LL, ll_keyboard_proc, std::ptr::null_mut(), 0)
                    };
                }
                if hhk.is_null() {
                    HOOK_LAST_FAIL_MS.store(monotonic_ms().max(1), Ordering::Release);
                    HOOK_STARTED.store(false, Ordering::Release);
                    return;
                }
                HOOK_LAST_FAIL_MS.store(0, Ordering::Release);
                let mut msg = Msg {
                    hwnd: std::ptr::null_mut(),
                    message: 0,
                    w_param: 0,
                    l_param: 0,
                    time: 0,
                    pt: Point { x: 0, y: 0 },
                };
                while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }
                unsafe {
                    let _ = UnhookWindowsHookEx(hhk);
                }
                HOOK_STARTED.store(false, Ordering::Release);
            });
    }

    fn drain_swallowed_releases_to(cli: &Arc<KrpRemoteClient>) {
        let releases = FILTER
            .get()
            .and_then(|l| l.lock().ok())
            .map(|mut f| f.drain_swallowed_releases())
            .unwrap_or_default();
        let tx = EVENT_TX.get();
        for evt in releases {
            let item = HookDispatchItem {
                client: Some(Arc::clone(cli)),
                event: evt,
            };
            if let Some(sender) = tx
                && sender.try_send(item).is_ok()
            {
                continue;
            }
            let _ = cli.send_hid_key_with_modifiers(evt.hid_usage, false, evt.modifiers);
        }
    }

    pub fn update_capture_state(armed: bool, client: Option<Arc<KrpRemoteClient>>) {
        if armed {
            ensure_hook_started();
            let prev_client = if let Some(lock) = ACTIVE_CLIENT.get()
                && let Ok(mut g) = lock.lock()
            {
                let same = match (g.as_ref(), client.as_ref()) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    std::mem::replace(&mut *g, client)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(cli) = prev_client {
                drain_swallowed_releases_to(&cli);
            }
            HOOK_ARMED.store(true, Ordering::Release);
        } else {
            let was_armed = HOOK_ARMED.swap(false, Ordering::AcqRel);
            let prev_client = ACTIVE_CLIENT
                .get()
                .and_then(|l| l.lock().ok())
                .and_then(|mut g| g.take());
            if was_armed
                && let Some(cli) = prev_client
            {
                drain_swallowed_releases_to(&cli);
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::update_capture_state;

#[cfg(not(target_os = "windows"))]
pub fn update_capture_state(
    _armed: bool,
    _client: Option<std::sync::Arc<kuku_remote::KrpRemoteClient>>,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_tab_repeat_and_release_stays_paired() {
        let mut f = LiteWinKeyFilter::default();

        // AltLeft down
        let (sw, ev) = f.process_key(0xA4, 0x38, 0, true, true);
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
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, true, true);
        assert!(sw);
        assert_eq!(
            ev,
            Some(HookHidEvent {
                hid_usage: 0x2B,
                pressed: true,
                modifiers: MOD_LALT
            })
        );
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, false, true);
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
        let (sw, ev) = f.process_key(0xA0, 0x2A, LLKHF_ALTDOWN, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().modifiers, MOD_LALT | MOD_LSHIFT);
        let (sw, ev) = f.process_key(0x09, 0x0F, LLKHF_ALTDOWN, true, true);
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
        assert_eq!(f.process_key(0xA4, 0x38, 0, true, false), (false, None));
        assert_eq!(f.process_key(0xA4, 0x38, 0, true, true), (false, None));
        assert_eq!(f.process_key(0xA4, 0x38, 0, false, true), (false, None));

        // Win+D while focused -> both swallowed & forwarded.
        let (sw, ev) = f.process_key(0x5B, 0x5B, LLKHF_EXTENDED, true, true);
        assert!(sw);
        assert_eq!(ev.unwrap().hid_usage, 0xE3);
        let (sw, ev) = f.process_key(0x44, 0x20, 0, true, true);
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
}
