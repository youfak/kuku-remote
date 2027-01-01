<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>Open-Source · End-to-End Encrypted · 144 Hz Cross-Platform Remote Desktop, Zero-SSH Terminal &amp; AI MCP Gateway</strong>
  </p>

  <p>
    <a href="https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml"><img src="https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml"><img src="https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml/badge.svg" alt="Release" /></a>
    <a href="https://github.com/kukuvm/kuku-remote/releases/latest"><img src="https://img.shields.io/github/v/release/kukuvm/kuku-remote?color=6366f1&amp;label=release" alt="GitHub Release" /></a>
    <a href="./LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-0ea5e9.svg" alt="License: AGPL-3.0-only" /></a>
    <img src="https://img.shields.io/badge/built_with-Rust-f97316.svg?logo=rust&amp;logoColor=white" alt="Built with Rust" />
    <img src="https://img.shields.io/badge/platforms-Win%20%7C%20macOS%20%7C%20Linux%20%7C%20Android%20%7C%20iOS%20%7C%20Web-22c55e.svg" alt="Platforms" />
  </p>

  <p>
    <a href="https://remote.kukuvm.com"><strong>Website</strong></a> · <a href="https://yc.kukuvm.com"><strong>China Mirror</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Web Controller</strong></a> · <a href="https://github.com/youfak/kuku-relay"><strong>Self-Hosted Relay (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>Security</strong></a>
  </p>

  <p>
    <sub><strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

> **Fork notice:** This is the Cloudflare relay adaptation in [youfak/kuku-remote](https://github.com/youfak/kuku-remote), based on [kukuvm/kuku-remote](https://github.com/kukuvm/kuku-remote). The badges, official downloads, attestation and update instructions refer to upstream. Download fork builds from [Community packages](https://github.com/youfak/kuku-remote/actions/workflows/community-build.yml).

<p align="center">
  <img src="./assets/readme/en/home.png" alt="KuKu Remote desktop home (Bento workbench)" width="900" />
  <br />
  <sub>All screenshots and animations in this README are rendered from fictional demo data (no real accounts, devices or IP addresses). See <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">Regenerating README images</a>.</sub>
</p>

**KuKu Remote** is an open-source, end-to-end encrypted remote desktop for **Windows, macOS, Linux, Android, iOS/iPadOS and the browser**, written in **Rust**. It streams desktops at up to **144 Hz**, controls phones without root, and opens a **persistent remote terminal without SSH** — including an AI-agent friendly **MCP gateway**. A pure-CPU **KuKu Remote Lite** edition keeps legacy machines (Windows 7, macOS 11, glibc 2.28 Linux) in the fleet.

> [!IMPORTANT]
> Every official installer in [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) is built from this repository on GitHub-hosted runners and carries a **GitHub Artifact Attestation** you can verify.

<p align="center">
  <sub><strong><a href="#editions-at-a-glance">Editions at a glance</a> · <a href="#demos">Demos</a> · <a href="#feature-tour">Feature tour</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#connectivity--self-hosting">Connectivity & self-hosting</a> · <a href="#cloudflare-relay">Cloudflare relay</a> · <a href="#security-model">Security model</a> · <a href="#download--verify">Download & verify</a> · <a href="#updates">Updates</a> · <a href="#repository-layout">Repository layout</a> · <a href="#build-from-source--contribute">Build from source & contribute</a></strong></sub>
</p>

---

## Editions at a glance

| Edition | Runs on | Control others | Be controlled | Choose it when… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (full, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | You want everything: Bento workbench, screen wall, terminal, file transfer, toolbox, wireless second display |
| **KuKu Remote Lite** (pure-CPU `cpui`, no WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Old or locked-down machines, no WebView2/WebKitGTK, minimal footprint |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Phone-to-PC control, or rootless phone hosting with 10-finger touch (no Android ≤ 9 / 32-bit `armeabi-v7a` / x86-only emulators) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Screen share only | iPhone/iPad controller with Magic Keyboard, Split View & widgets |
| **Web Controller** | Any modern browser ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Zero install on a borrowed or managed computer |
| **`kuku-remote-agent` + `kuku` CLI** | Headless Linux x86_64/aarch64, macOS | via CLI | ✅ (terminal / files / MCP) | Servers without a desktop, scripts and AI agents |
| **HarmonyOS NEXT** *(preview)* | `src-ohos/` + `ohos/` | ✅ | Screen share | Build from source; no release package yet |

---

## Demos

<div align="center">
<table>
  <tr>
    <th align="center">Remote desktop stage</th>
    <th align="center">Zero-SSH terminal</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Opening a remote desktop and switching stream quality" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Persistent remote terminal with tmux and an AI CLI" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — connect, switch quality, fullscreen with auto-hiding toolbar</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="KuKu Remote Lite remote session demo" width="720" /></td>
  </tr>
</table>
</div>

---

## Feature tour

### Home & device management

<table>
  <tr>
    <th align="center">Bento Workbench</th>
    <th align="center">Device Manager</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Bento home" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Device manager" /></td>
  </tr>
</table>

- **Six top-level views**: Home · Devices · Remote Connect · File Transfer · Screen Wall · Toolbox.
- **Bento Workbench** (or **Classic Compact**) home: device card with OS, resolution, refresh rate and route; live **display snapshots**; a 2×4 **Quick Tools** grid (Reboot, Shut Down, Lock Screen, Terminal, Record, Screenshot, Send / Receive File); live **CPU / RAM / disk / network** telemetry; and your **favorite devices**.
- **Device manager**: search by name, remark or IP; **remarks**, **favorites ★**, **custom groups**, "offline · 3 h ago" timestamps, and distinct markers for Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM and browser (Chrome / Safari / Firefox / Edge) devices. Remarks, favorites and preferences roam across your devices in real time.
- **Virtual Devices (KuKuVM)**: Android VMs from [KuKuVM](https://kukuvm.com) appear next to physical devices, can be booted remotely and get silent APK installs.

### Connect anywhere

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Remote Connect" width="900" /></p>

- Connect with a **9-digit device ID**, LAN IP or hostname plus a **5-minute dynamic security code** or a **custom password** — or simply sign in: devices on the same account trust each other without prompts.
- **LAN discovery**, **favorites**, **QR-code login** (trusted or temporary device that signs out when idle), OAuth sign-in and **Private Cloud (zero login)** with your own relay.
- Routes are raced automatically: **LAN direct → WAN P2P (KRP-UDP) → your self-hosted relay → official multi-lane relay**, with a color chip showing which one you are on. NAT type detection, port-stride prediction and birthday-paradox hole punching keep P2P working behind most routers, Clash/TUN fake-IP, Tailscale and EasyTier.
- Per-device or global **Force Relay**, a TCP/WSS-only mode for networks that throttle UDP, a **pinned P2P listen port** with optional UPnP / NAT-PMP / PCP mapping and DDNS, and a configurable **network proxy**.

### Remote desktop stage

<p align="center"><img src="./assets/readme/en/stage.png" alt="Remote desktop stage with control center" width="900" /></p>

- **Up to 144 fps** with hardware encoding (Windows DXGI → WGC → GDI capture + Media Foundation H.264, macOS ScreenCaptureKit + VideoToolbox, Linux X11/Wayland) and HDR tone mapping.
- **Quality presets** (Smart Auto, Original, Ultra, HD, Smooth, Low-latency, Saver) per device or as a global default; **viewport scale** Fit / 1:1 / Stretch / Custom (50–200 %), plus remote **system display scaling**, resolution modes and a live **minimap** when the image overflows.
- **Multi-monitor**: display tabs, all-displays view, one window per display, up to 4 **virtual extended displays**, and **Wireless Second Display** that turns a tablet, phone or laptop into an extra monitor.
- **Chrome-style tabs**: drag a session out into its own window and drop it back to merge; keep the main window or hide it behind the stage.
- **Keyboard done right**: Mac ↔ Windows modifier mapping (Smart Hybrid / Strict / Swap), capture of system shortcuts (Win, Alt+Tab, Cmd+Tab, Cmd+Space…), F1–F12 passthrough, trackpad gesture passthrough, Ctrl+Alt+Del and lock shortcuts.
- **Remote audio**, **Smart Clipboard** (text, images and files, with copy/paste and drag-and-drop in both directions), **recording and screenshots**, and toolbar modes (Smart / Pinned / Pull-tab / Locked with a floating ball).

### Screen wall

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Screen wall" width="900" /></p>

Watch many machines at once in Auto / 2×2 / 3×3 / 4×4 grids with Fit or Fill, 1 s – 5 s refresh, auto-connect and dim / wake all. Headless servers appear as terminal tiles; double-click any tile to open a dedicated 60–144 Hz session.

### Zero-SSH terminal, MCP gateway & CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Zero-SSH terminal" width="900" /></p>

- Persistent multi-tab **PTY sessions** (PowerShell, zsh, bash) with split panes that **survive disconnects** — no SSH port exposed, works through every route above, including headless Linux servers via the ~6 MB static `kuku-remote-agent`.
- Tuned for **Claude Code, Codex, Gemini CLI and tmux**: Shift+Enter, bracketed paste, 0 ms out-of-band Ctrl+C, 256 KiB flow control, a mobile symbol bar and a loopback **OAuth callback tunnel** for CLI logins on remote servers.
- **MCP gateway** (`127.0.0.1:17581` or `kuku mcp stdio`) with 41 `kuku_*` tools for view / background / operate modes, per-scope host switches, a human-in-the-loop **pause hotkey** and an audit log.
- **`kuku` CLI**: `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` for scripts and automation.

### File transfer & APK install

<p align="center"><img src="./assets/readme/en/files.png" alt="Dual-pane file transfer" width="900" /></p>

Dual-pane, end-to-end encrypted file manager with chunked transfers and drag-and-drop between panes. `.apk` and split `.apks` bundles are inspected offline and pushed to Android phones or KuKuVM (silent install on KuKuVM).

### Toolbox & port mapping

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Toolbox" width="900" /></p>

Terminal, Wireless Second Display, file transfer, screen wall, APK installer and the **AI MCP Gateway & Security Center** in one place. **Port Mapping** forwards TCP ports (`-L`) or a SOCKS5 proxy (`-D`) through the encrypted session, with cloud sync, JSON import/export and host-side policy.

### Security & privacy

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Host security settings" width="900" /></p>

- Host verification: dynamic security code, custom password, **manual approval**, optional verification even for your own account, and **paired trusted controllers**.
- **Host Privacy Blackout** (Ctrl+Alt+Shift+B) blanks the physical screen and hides the cursor while you work; **enable it by default** and **auto-lock the host on disconnect**, remembered per device.
- **Host guard banner** with emergency stop, **anti-fraud warning** before hosting is enabled, **App Lock** (PIN / pattern / biometrics) on mobile, a **Boss Key** that instantly hides every window, guest power-control restrictions, and a local security audit log.

### Personalize

<table>
  <tr>
    <th align="center">Appearance &amp; Themes</th>
    <th align="center">In-App Announcements</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Appearance settings" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Announcements dialog" /></td>
  </tr>
</table>

Light / Dark / System appearance, accent palettes with a custom color picker, five base colors, adjustable corner radius, solid or gradient buttons and Bento / Classic home layouts — all in **Settings → General**. Announcements open in place from the bell, and **About → Changelog** is fetched live.

### Mobile controller

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Mobile device list" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Mobile remote stage" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Mobile profile" width="230" /></td>
  </tr>
</table>

- **Screen Touch** or **Mouse Pointer** modes, a 3-state **virtual mouse** with scroll joystick, one-finger panning when zoomed, a full **PC keyboard** and a Termux-style two-row shortcut bar.
- Auto / landscape / portrait orientation, **Picture-in-Picture** when you switch apps, and an **Apps** tab that launches Android / KuKuVM apps remotely and pins them as home-screen shortcuts (desktop `.lnk` / `.app` / `.desktop`, Android shortcuts, iOS widgets).
- **Android flavors**: `controller` (zero sensitive permissions, verified with `aapt2` in CI), `agent` (rootless hosting with a 10-finger accessibility gesture synthesizer, internal audio, APK installer, AMOLED black-overlay keep-awake) and `full` (both).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="KuKu Remote Lite device list" width="900" /></p>

**KuKu Remote Lite** is a native, pure-CPU edition built with the [`cpui`](https://github.com/DEEIX-AI/cpui) toolkit. It needs **no WebView2, WebKitGTK or GPU driver**, ships as a single small binary, and shares the same Rust engine (`kuku-remote-backend`), account, bookmarks and relays as the full client.

| Platform | Baseline |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (also Server 2008 R2+), no WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon and Intel |
| Linux | x64 / ARM64 with glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; no GTK / WebKitGTK |

<details>
  <summary><strong>📸 View all 6 KuKu Remote Lite screenshots (Stage, Edge-to-Edge Fullscreen, Host, Relays, Service &amp; Dark Theme)</strong></summary>

<table>
  <tr>
    <th align="center">Remote session with toolbar</th>
    <th align="center">Edge-to-edge fullscreen (toolbar auto-hides)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Lite remote session" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Lite fullscreen" /></td>
  </tr>
  <tr>
    <th align="center">Host — be controlled</th>
    <th align="center">Relays & private cloud</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Lite host tab" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Lite relay tab" /></td>
  </tr>
  <tr>
    <th align="center">Service, updates & diagnostics</th>
    <th align="center">Dark theme</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Lite service tab" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Lite dark theme" /></td>
  </tr>
</table>
</details>

- **Remote**: account devices split into **Online** and **Offline** groups with one-click **Connect**, plus LAN, private-cloud and direct-address connections.
- **Viewer**: Fit / 1:1, monitor switching, 30 / 60 fps, quality presets chosen automatically by route (Original on LAN, Ultra on P2P, Balanced on relay) and switchable from the toolbar, clipboard sync, Ctrl+Alt+Del, and **edge-to-edge fullscreen** whose toolbar appears at the top edge and hides when you move away (or pin it).
- **Host**: start / pause hosting, device ID and dynamic code, approval prompts, trusted controllers and MCP switches — the host still serves the terminal, files and MCP to full clients.
- **Account / Relay / Service**: password or QR login, self-hosted relays with encrypted share codes, private cloud, network proxy, LAN-only / relay-only modes, background service, launch at login, smart updates and diagnostics. Closing the window quits cleanly; tray mode is optional.
- **Deliberately not in Lite**: Bento workbench, screen wall, GUI file-transfer and terminal workbench, hot UI updates and mobile builds — use the full client for those.

---

## Connectivity & self-hosting

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu Remote 3-tier transport and E2EE architecture" width="880" />
</p>

1. **Tier 0 — LAN / WAN P2P (`KRP-UDP`)**: Happy-Eyeballs racing, UPnP / PCP / NAT-PMP, XOR FEC with NACK/TLP tail recovery; typical LAN latency 3–15 ms.
2. **Tier 1 — Your own relay**: deploy the [native Rust server](https://github.com/youfak/kuku-relay) on a VPS, router or NAS for KRP-UDP forwarding and same-port STUN. Without a server, use the Cloudflare option below, subject to platform quotas.
3. **Tier 2 — Official cloud mesh**: sign in to connect across NATs with multi-lane relays.

**VPS / Docker:** [Deployment guide](https://github.com/youfak/kuku-relay/blob/main/docs/docker.md) · [Configuration template](https://github.com/youfak/kuku-relay/blob/main/.env.docker.example). The deployment card defaults to the GitHub community build; the official mirror still uses upstream. Base Compose uses `ghcr.io/youfak/kuku-relay:latest`. For a dedicated admin port, SSH or automatic WSS via Caddy, use `scripts/admin-compose.sh` in the server repository. Preserve your project name, data volume and keys during migration.

Relays are shared with **encrypted share codes** (`kuku-relay://enc1/…`) and can optionally sync across your devices (end-to-end encrypted or metadata-only). If your own relay is unreachable, KuKu Remote **asks before** falling back to official relays.

### Cloudflare relay

**Mixed deployments:** The WSS pool accepts TLS-enabled native VPS relays as well as Workers. To include saved plaintext VPS endpoints, explicitly select **WS + WSS** in Network settings on both ends and confirm. Up to five distinct keyed addresses are selected in saved order. Approve each WS entry separately on each device. New or changed entries are not automatically trusted. Both ends need at least one common relay. The client never rewrites a WSS endpoint as WS. Plain WS exposes access credentials and signaling: use it only on trusted private networks or encrypted tunnels, with separate keys per relay. Prefer WSS on public networks. Returning to WSS-only stops new WS standby and discovery; disconnect existing sessions separately.

**Optional private relay pool (native app):** Save trusted WSS relays on both ends and select the automatic private pool in Settings → Network → relay priority. The host registers with up to five distinct keyed endpoints. The controller queries just the target ID in parallel without sending a device PIN. At least one live endpoint must be common to both sides; the manually selected defaults need not match.

The client ranks candidates using both reported and measured RTT, jitter, load and recent failures. Missing metrics use neutral estimates. Direct P2P remains preferred unless overridden. Network failures can move a connection to another eligible relay, using the existing bounded reconnect loop for disconnected sessions. This is not lossless migration. Identity or authorization failures stop connection attempts. The standalone Web controller does not use the pool.

First contact waits for the full discovery round to check identities. With a known host ID and pinned identity key, the client collects candidates for about 120 ms after the first match, then retries remaining nodes once if necessary. This window is not a connection deadline. Matching concurrent probes share one request. Repeated failures open a circuit for 5, 15, 30, 60 or 180 seconds; the next connection can then try one recovery probe. Offline targets do not count as relay outages. Lower routing scores are better. The last 64 route events stay in local memory, without access keys, PINs or device addresses.

Automatic reconnect can recover direct P2P unless relay-only policy or a direct-path cooldown applies. LAN remains an option if the directory is unreachable. Heartbeats are staggered at about 17 seconds per node; overlapping ACKs are not used for RTT. Healthy signals suppress redundant HTTP announcements. Metadata refreshes every ten minutes. Each additional standby consumes quota.

**Routing profiles** are local to each device: balanced, lowest latency, quality, economy, stability, VPS only and Cloudflare only. Mark each relay type explicitly. Strict profiles exclude unclassified or nonmatching pool candidates before network requests. Duplicate pinned server identities prefer WSS. Quality uses sustained video payload rate, not file bytes. Confirmed offline results expire after three seconds or on network reset. Automatic quality adapts to congestion and codec pressure; interactive sessions reduce file transfer bursts.

For Worker device binding, copy the native app's Ed25519 public key to the device issuance form on that Worker. Import the corresponding credential only on the originating device, over WSS. Read-only portable sessions have no persistent binding.

**Single relay setup:**

1. Follow `cloudflare/README.md` in a revision of [youfak/kuku-relay](https://github.com/youfak/kuku-relay) that contains the Worker and Durable Objects. No VPS is required.
2. Configure both devices with the same `wss://<worker>.<subdomain>.workers.dev` endpoint and access key, or import the generated `kuku-relay://v1/…` code. **Keep it private:** unlike encrypted share codes, it contains the access key.
3. Set relay transport to **Auto**, test the key and connect by device code. Temporarily select relay-only routing to test the relay rather than a direct connection. A healthy endpoint alone does not verify pairing.

For configured private WSS data channels, native clients can fall back to same-node KRP-HTTP v1 (HTTPS batch uploads and long polling) on an upgrade timeout, EOF before a response or selected proxy errors. Authentication failures (401/403), invalid TLS certificates and post-upgrade handshake failures do not trigger this fallback. TCP/WS-only mode disables it. The browser also supports HTTP streaming. Signaling still needs WebSockets.

The free Worker has no UDP listener. When a node advertises `supports_stun_udp=false`, the client skips same-port STUN on that node. External hints only prioritize built-in STUN servers permitted by local policy. UDP is peer-to-peer; a punch reply does not prove connectivity. Prefer WSS to conserve HTTP request quotas.

Run the relevant native tests from the client repository:

```sh
cargo test --locked -p kuku-remote --lib -- http_relay:: self_hosted_stun_
```

---

## Security model

- **Mandatory end-to-end encryption** on every route: `X25519` key exchange, `HKDF-SHA256`, `ChaCha20-Poly1305`, with `Ed25519` host identity pinning. Relays only see ciphertext; a changed host key requires explicit re-trust.
- **Fail-closed hosting**: a host refuses to listen without an account binding or a strong credential; unencrypted sessions get no input, files, clipboard or terminal.
- **Transparent builds**: see [`SECURITY.md`](./SECURITY.md) for upstream installer provenance and signing fingerprints. These do not attest to local fork builds.

---

## Download & verify

**[Latest complete community release](https://github.com/youfak/kuku-remote/releases/latest):** Successful full builds of `main` publish verified assets and `SHA256SUMS` under `community-v<four-part-version>-r<run-number>-a<attempt>`. When a platform is missing, verified packages can appear as a [prerelease](https://github.com/youfak/kuku-remote/releases) without replacing Latest. Cancelled, Android-only and checksum-failing runs do not publish.

**Upstream sync:** [Sync upstream](https://github.com/youfak/kuku-remote/actions/workflows/sync-upstream.yml) checks `kukuvm/kuku-remote:main` every six hours or on demand. It skips unchanged revisions and stops for review on conflicts, downgrades or changes to GitHub automation. A successful merge starts community packaging and publication using the upstream four-part `VERSION`. Auto-sync builds use Android test signatures only.

**Community builds:** Pushes to `main` trigger [Actions → Community packages](https://github.com/youfak/kuku-remote/actions/workflows/community-build.yml). You can also select **Run workflow**. Sign in, open a successful run and download the matching **Artifact** (14 days, includes `SHA256SUMS`).

- `kuku-remote-windows-x64`: NSIS installer, MSI, Lite and CLI.
- Linux (x64 and ARM64): DEB, Lite and CLI. macOS (Intel and Apple Silicon): archived app, Lite and CLI.
- iOS / iPadOS (ARM64): universal IPA, requires local signing and a valid provisioning profile before installation.
- `kuku-remote-android-arm64-full`, `kuku-remote-android-arm64-controller` and `kuku-remote-android-arm64-agent`: Android 10+ ARM64 APKs with certificate details and checksums.
- `kuku-remote-web`: static web controller. The separate `desktop-frontend` artifact is an intermediate build, not an installer.

**Android only:** select `android_only` under **Run workflow**. The three editions use separate `.oss` IDs and can coexist with official builds. Without signing secrets, each build uses a temporary test signature (`*-test.apk`). Test builds cannot update one another in place. Save your data before uninstalling an older build.

**For in-place updates:** configure a dedicated community keystore under **Settings → Secrets and variables → Actions**: `OSS_ANDROID_KEYSTORE_B64` (single-line Base64), `OSS_ANDROID_STORE_PASS`, `OSS_ANDROID_KEY_ALIAS` and optionally `OSS_ANDROID_KEY_PASS` (defaults to the store password). Only `main` uses these secrets to produce `*-community.apk`. Keep the same signing key and application ID and do not lower the version code. Never commit private keys or keystores.

**Apple builds:** One Mac per attempt builds the requested iOS/iPadOS and macOS Intel / Apple Silicon packages, checking and uploading each separately. The default sequence is `macos-26-intel` → `macos-15-intel` → `macos-26`. If still incomplete, a Linux runner waits 10 minutes and checks main and the artifact inventory again before one final attempt on the preferred label. Only missing Apple packages in this run are retried. A newer main stops recovery. Capacity is not guaranteed; check the release assets even if an earlier attempt is red.

- Set the Actions variable `COMMUNITY_APPLE_RUNNER` to one of these labels or `macos-latest` for a different first choice. `COMMUNITY_APPLE_RETRY_MINUTES` accepts 1–30.
- For manual repairs choose `target=apple-only` (all three Apple packages) or one specific target. Pass the original full `base_run` on the same main SHA to reuse the other packages.

**Recovery and supplements:** The full workflow checks the four-part `VERSION` against the base Cargo, Tauri and frontend versions. The six-hour sync checks for missed main builds. The frontend and missing non-Apple native artifacts get one retry independently of Apple recovery. See **Verify packages and publish** even if the original attempt is red.

- Choose **Run workflow → main** with `target=all` or just one target such as `macos-arm64`. A single target or `target=android-only` publishes a separate pre-release. Legacy `android_only` produces artifacts only.
- Supply `base_run` (numeric ID from the original full run URL) to combine the new target with unexpired packages from that exact main SHA and workflow. Otherwise start a new full build. Only verified complete sets become latest. Missing platforms are identified on pre-releases; invalid packages block publication.
- [Persistent Android signing](docs/android-signing.md): set `REQUIRE_ANDROID_SIGNING=true` to disallow temporary keys. Optionally pin `OSS_ANDROID_CERT_SHA256`. Upstream sync does not use persistent signing secrets unless explicitly trusted via `SIGN_SYNC_ANDROID=true`.

Community builds do not use upstream signing or notarization credentials. The instructions below are for **upstream releases**.

Get the latest release from **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** (mainland China mirror: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Platform | Asset | Notes |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Full client, pre-login service and UAC secure-desktop support |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Drag-to-Applications installer; pinned signature keeps Screen Recording & Accessibility grants |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Controller and host (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Controller and host |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Single executable, no WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Headless agent | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Static daemon for terminal, files and MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` and `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Signing fingerprint in [`SECURITY.md`](./SECURITY.md); Android ≤ 9, 32-bit `armeabi-v7a`, and x86-only emulators are not supported |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Unsigned, for sideloading tools |

Linux one-line install / upgrade (auto-detects root or rootless user service):

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

Verify the provenance of an upstream release:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Updates

Official desktop builds update on three tracks: **UI bundles** in under a second (with an anti-brick boot watchdog), silent **core patches**, and full installers — all signed with Ed25519 and gated by an IPC ABI check. Builds from source set `KUKU_IS_COMMUNITY_BUILD=1`, which disables split OTA so official updates never overwrite your changes; mobile builds from source get a `.oss` bundle-id suffix.

---

## Repository layout

```text
.
├── Cargo.toml        # Standalone Rust workspace (AGPL-3.0-only)
├── VERSION           # Build version X.Y.Z.BBB
├── crate/            # KRP v1 transport, KRP-UDP (FEC/NACK), X25519 E2EE, PTY & MCP core
├── backend/          # kuku-remote-backend: shared engine for the full client and Lite (capture, encode, hosting, vaults)
├── src/              # React 19 + TypeScript UI (desktop, mobile and web controller)
├── src-tauri/        # Tauri 2 shell: commands, windows, tray, boss key, keyboard hooks, mobile entry
├── src-lite/         # KuKu Remote Lite: pure-CPU cpui UI
├── web-wasm/         # Pure-Rust WASM E2EE & APK microkernel for the Web Controller
├── agent-cli/        # Headless daemon (kuku-remote-agent)
├── cli/              # kuku CLI (kuku remote …, kuku mcp stdio)
├── plugins/          # Native Kotlin (Android 3 flavors) & Swift (iOS) plugins
├── src-ohos/, ohos/  # HarmonyOS NEXT runtime (preview)
├── assets/           # README images and macOS DMG artwork
└── scripts/          # Packaging, compatibility checks and README demo capture
```

## Related KuKu open-source repositories

| Repository | Purpose |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Self-hosted and community relay node |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Zero-allocation lossless screen tile codec, 4-phase dirty diff & SIMD/WASM microkernel |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1` wire codecs and mesh DTOs |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Multi-touch, keymap, macro and input domain models |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Pure-Rust APK / APKS / AXML / ARSC inspector |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | Official &amp; curated plugins (terminal, screen wall, port/folder mapping, MCP gateway, PIV, app launcher, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | Zero-dependency TypeScript &amp; Rust (`no_std` WASM + Sidecar) plugin SDK, ABI v1.6.0 schema &amp; CLI |

> **Scope**: all KuKu Remote clients (full, Lite, web, mobile), `kuku-remote-agent`, the CLI, the protocol/APK libraries and `kuku-relay` are open source. The managed KuKu Cloud control plane and the macOS [KuKuVM](https://kukuvm.com) engine are closed source.

---

## Build from source & contribute

See **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** for prerequisites and the full, Lite, agent and Android builds.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # full client
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Acknowledgements

<!-- KUKU-CONTRIBUTORS:START -->
Thanks to **[LINUX DO](https://linux.do/)** and every community contributor who helps improve KuKu Remote through pull requests, issue reports, translations, and self-hosted relay nodes.

<p align="center">
  <a href="https://github.com/WilliamWang1721" title="@WilliamWang1721"><img src="https://avatars.githubusercontent.com/u/140129782?v=4&amp;s=96" width="44" height="44" alt="@WilliamWang1721" /></a>
  <a href="https://github.com/taogl88" title="@taogl88"><img src="https://avatars.githubusercontent.com/u/190446906?v=4&amp;s=96" width="44" height="44" alt="@taogl88" /></a>
  <a href="https://github.com/Ryan119911" title="@Ryan119911"><img src="https://avatars.githubusercontent.com/u/94781150?v=4&amp;s=96" width="44" height="44" alt="@Ryan119911" /></a>
  <a href="https://github.com/star2000" title="@star2000"><img src="https://avatars.githubusercontent.com/u/42126168?v=4&amp;s=96" width="44" height="44" alt="@star2000" /></a>
  <a href="https://github.com/Sunakier" title="@Sunakier"><img src="https://avatars.githubusercontent.com/u/128236579?v=4&amp;s=96" width="44" height="44" alt="@Sunakier" /></a>
  <a href="https://github.com/ArtichoKaleyard" title="@ArtichoKaleyard"><img src="https://avatars.githubusercontent.com/u/148449486?v=4&amp;s=96" width="44" height="44" alt="@ArtichoKaleyard" /></a>
  <a href="https://github.com/CyrilPeng" title="@CyrilPeng"><img src="https://avatars.githubusercontent.com/u/48341401?v=4&amp;s=96" width="44" height="44" alt="@CyrilPeng" /></a>
  <a href="https://github.com/stevessr" title="@stevessr"><img src="https://avatars.githubusercontent.com/u/89645372?v=4&amp;s=96" width="44" height="44" alt="@stevessr" /></a>
  <a href="https://github.com/ra9fael" title="@ra9fael"><img src="https://avatars.githubusercontent.com/u/42881610?v=4&amp;s=96" width="44" height="44" alt="@ra9fael" /></a>
  <a href="https://github.com/MonteNegroX" title="@MonteNegroX"><img src="https://avatars.githubusercontent.com/u/133212006?v=4&amp;s=96" width="44" height="44" alt="@MonteNegroX" /></a>
  <a href="https://github.com/r0n9" title="@r0n9"><img src="https://avatars.githubusercontent.com/u/11883963?v=4&amp;s=96" width="44" height="44" alt="@r0n9" /></a>
  <a href="https://github.com/yixing233" title="@yixing233"><img src="https://avatars.githubusercontent.com/u/66261780?v=4&amp;s=96" width="44" height="44" alt="@yixing233" /></a>
  <a href="https://github.com/Azincc" title="@Azincc"><img src="https://avatars.githubusercontent.com/u/25275727?v=4&amp;s=96" width="44" height="44" alt="@Azincc" /></a>
  <a href="https://github.com/YozoraTempest" title="@YozoraTempest"><img src="https://avatars.githubusercontent.com/u/54313560?v=4&amp;s=96" width="44" height="44" alt="@YozoraTempest" /></a>
  <a href="https://github.com/jtao1395" title="@jtao1395"><img src="https://avatars.githubusercontent.com/u/315632410?v=4&amp;s=96" width="44" height="44" alt="@jtao1395" /></a>
  <a href="https://github.com/ultraypy" title="@ultraypy"><img src="https://avatars.githubusercontent.com/u/56919476?v=4&amp;s=96" width="44" height="44" alt="@ultraypy" /></a>
</p>

<p align="center"><sub><a href="https://github.com/WilliamWang1721">@WilliamWang1721</a> · <a href="https://github.com/taogl88">@taogl88</a> · <a href="https://github.com/Ryan119911">@Ryan119911</a> · <a href="https://github.com/star2000">@star2000</a> · <a href="https://github.com/Sunakier">@Sunakier</a> · <a href="https://github.com/ArtichoKaleyard">@ArtichoKaleyard</a> · <a href="https://github.com/CyrilPeng">@CyrilPeng</a> · <a href="https://github.com/stevessr">@stevessr</a> · <a href="https://github.com/ra9fael">@ra9fael</a> · <a href="https://github.com/MonteNegroX">@MonteNegroX</a> · <a href="https://github.com/r0n9">@r0n9</a> · <a href="https://github.com/yixing233">@yixing233</a> · <a href="https://github.com/Azincc">@Azincc</a> · <a href="https://github.com/YozoraTempest">@YozoraTempest</a> · <a href="https://github.com/jtao1395">@jtao1395</a> · <a href="https://github.com/ultraypy">@ultraypy</a></sub></p>

<p align="center"><strong><a href="https://remote.kukuvm.com/contributors/">View community contributors →</a></strong></p>
<!-- KUKU-CONTRIBUTORS:END -->

---

## Star History

<div align="center">
<a href="https://www.star-history.com/?repos=kukuvm%2Fkuku-remote&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
 </picture>
</a>
</div>

---

## License

Licensed exclusively under **[`AGPL-3.0-only`](./LICENSE)** (commercial OEM licensing available; see [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) and [`CLA.md`](./CLA.md)).
