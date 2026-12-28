//! Event-driven kernel routing & interface-change watcher for macOS and iOS (`PF_ROUTE`).
//!
//! Eliminates polling lag when users toggle Wi-Fi, connect Ethernet dongles, or start/stop
//! `utun*` interfaces (Tailscale, EasyTier, WireGuard, Surge, Shadowrocket, ClashX). An
//! unprivileged `AF_ROUTE` (`PF_ROUTE`) raw socket blocks at 0% CPU inside XNU until the kernel
//! emits `RTM_ADD` / `RTM_DELETE` / `RTM_CHANGE` / `RTM_NEWADDR` / `RTM_DELADDR` / `RTM_IFINFO`,
//! coalesces bursts over a `45ms` debounce window, and bumps [`super::env::NetworkEnvManager`].

use std::sync::OnceLock;

static WATCHER_STARTED: OnceLock<()> = OnceLock::new();

/// Ensures the background OS route-change listener is running on macOS/iOS (idempotent, no-op on
/// other platforms).
pub fn ensure_apple_route_watcher_started() {
    WATCHER_STARTED.get_or_init(|| {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let _ = std::thread::Builder::new()
                .name("kuku-apple-route".into())
                .spawn(run_apple_pf_route_loop);
        }
    });
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn run_apple_pf_route_loop() {
    use std::time::{Duration, Instant};

    const RTM_ADD_DARWIN: u8 = 0x1;
    const RTM_DELETE_DARWIN: u8 = 0x2;
    const RTM_CHANGE_DARWIN: u8 = 0x3;
    const RTM_NEWADDR_DARWIN: u8 = 0xc;
    const RTM_DELADDR_DARWIN: u8 = 0xd;
    const RTM_IFINFO_DARWIN: u8 = 0xe;

    let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
    if fd < 0 {
        return;
    }
    unsafe {
        let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }

    let mut buf = [0u8; 4096];
    let mut last_notify = Instant::now() - Duration::from_secs(10);

    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) };
        if n <= 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        let valid = (n as usize).min(buf.len());
        let mut relevant = false;
        let mut off = 0usize;
        while off + 4 <= valid {
            let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
            if msglen < 4 || off + msglen > valid {
                break;
            }
            let rtm_type = buf[off + 3];
            if matches!(
                rtm_type,
                RTM_ADD_DARWIN
                    | RTM_DELETE_DARWIN
                    | RTM_CHANGE_DARWIN
                    | RTM_NEWADDR_DARWIN
                    | RTM_DELADDR_DARWIN
                    | RTM_IFINFO_DARWIN
            ) {
                relevant = true;
                break;
            }
            off += msglen;
        }
        if relevant && last_notify.elapsed() >= Duration::from_millis(45) {
            // Brief 25ms coalesce so multi-route batch updates (e.g. utun bring-up) settle into one epoch.
            std::thread::sleep(Duration::from_millis(25));
            // Drain any immediately queued follow-up messages in non-blocking mode.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL, 0);
                if flags >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                    while libc::read(fd, buf.as_mut_ptr().cast::<libc::c_void>(), buf.len()) > 0 {}
                    let _ = libc::fcntl(fd, libc::F_SETFL, flags);
                }
            }
            last_notify = Instant::now();
            super::env::NetworkEnvManager::global().notify_os_route_changed("apple_pf_route");
        }
    }

    unsafe {
        let _ = libc::close(fd);
    }
}
