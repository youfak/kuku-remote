# KuKu Remote Plugin Microkernel Architecture (`PLUGIN_ARCHITECTURE.md`)

> **Status**: Design Specification (`feat/plugin-architecture` branch)  
> **Scope**: Cross-platform remote desktop/mobile client, lightweight CPU-rendered client, and web controller.  
> **Goal**: Evolve KuKu Remote into a **minimal clean-core microkernel** with **3-tier heterogeneous plugin runtimes**, **per-plugin isolated configuration**, **dual-mode build profiles**, and **dual-track release versioning** — keeping the default Settings experience compact (4 tabs / 9 core cards) while preserving strict security and platform store compliance.

---

## 1. Design Principles & Non-Negotiable Security Boundaries

1. **Minimal Clean Core by Default**:
   - Fresh installations ship with a compact core UI (4 top-level Settings tabs / 9 core cards) and all optional plugins disabled (`enabled: false`) in `plugins-state.json`.
   - Core transport, E2EE (`E2EE_REQUIRED`), session authentication, pairing/trusted-controller checks, anti-fraud privacy shields, base screen capture/decode/input injection, OS permission guidance, and the plugin host remain immutable inside the microkernel.
2. **Privileged Pre-Login Service Zero-Plugin Lock**:
   - Privileged OS pre-login/lockscreen services (Windows Service `SYSTEM`, Linux systemd `root`, macOS root LaunchDaemon) hard-code `PLUGINS_HARD_DISABLED = true` and never load any user-space plugin code or config.
   - All plugin files and settings live strictly under `<user_data_dir>/plugins/`.
3. **Three-Tier Signing Key Separation**:
   - `OFFICIAL_OTA_AUTHORITY_PUBKEY` (offline cold key): signs core OTA artifacts and `official` plugins exclusively.
   - `MARKETPLACE_VERIFIED_PUBKEY` (separate verification key): signs audited `verified` community plugins; compromise cannot forge core updates or official plugins.
   - `KILL_SWITCH_PUBKEY`: signs the global `revoked_plugins.json` revocation list (CRL) so compromised releases are disabled promptly.
4. **Zero-Trust Sandbox & No Arbitrary Native Third-Party Binaries**:
   - Community plugins only support **Tier 1 (Declarative JSON/Schema)** and **Tier 2 (Isolated `iframe` UI + WebAssembly)**. OS-native executable binaries (`.exe`, `.dll`, `.so`, `.dylib`, Mach-O) are forbidden for arbitrary third-party submissions.
   - **Tier 3 (Out-of-Process Native Sidecar)** is restricted to `official` signed plugins (or audited open-source partner plugins built and signed reproducibly by official CI). Sidecars never request OS screen-recording or accessibility permissions directly — they must broker through the microkernel, which displays the host guard banner whenever sensitive capabilities run.
5. **Legacy OS & Portable Mode Compatibility**:
   - Browser/WebView platforms reuse built-in `WebAssembly` + `Web Worker`. Headless or lightweight CPU-rendered targets use a tiny zero-JIT interpreter with fuel metering so legacy OS compatibility gates remain green (`Windows 7 SP1`, `macOS 11+`, `Linux glibc <= 2.28`).
   - USB Portable Mode keeps all plugin packages, configs, and secrets inside sibling `kuku-data/plugins/` with zero host-machine traces.
6. **Per-Plugin Config & Code Separation**:
   - User plugin configs are physically decoupled from package binaries so upgrades and normal uninstalls never wipe user rules.

---

## 2. Three-Tier Heterogeneous Plugin Runtime

```text
+-----------------------------------------------------------------------+
| Layer 0: Immutable Microkernel (AGPL-3.0-only)                        |
|   KRP v1 Transport · E2EE · Auth & Anti-Fraud · Core AV/Input         |
|   OS Permissions · Pre-Login Services (no plugins) · Plugin Host      |
+-----------------------------------------------------------------------+
                                   |
+-----------------------------------------------------------------------+
| Layer 1: Plugin Host & Capability Broker                              |
|   Unified PluginLoader (bundledRegistry + packages/)                  |
|   Lazy Lifecycle (activationEvents) · 2-Strike Crash Quarantine       |
|   AEAD Secret Storage · KRP OP_EXT_ENVELOPE Router                    |
+-----------------------------------------------------------------------+
         |                         |                         |
         v                         v                         v
+-------------------+   +---------------------+   +---------------------+
| Tier 1            |   | Tier 2              |   | Tier 3              |
| Declarative Pack  |   | Sandboxed UI + WASM |   | Native Sidecar      |
| JSON/Schema only  |   | kukuplugin://<id>/  |   | Unix Sock/NamedPipe |
| All OSes & Stores |   | iframe + Web Worker |   | Official signed only|
+-------------------+   +---------------------+   +---------------------+
```

### 2.1 Zero-Escape Sandbox & Resource Quotas
- Custom read-only local URI scheme **`kukuplugin://<plugin-id>/...`** (mapped to `http://kukuplugin.localhost/<plugin-id>/...` on WebView2).
- Third-party UI runs inside `<iframe sandbox="allow-scripts">` **without** `allow-same-origin` (`origin === "null"`), isolating host storage and native IPC completely.
- Enforced dynamic CSP blocks covert exfiltration via image/font/CSS beacons, form actions, and undeclared network hosts:
  `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; connect-src <user-approved HTTPS allowlist>; form-action 'none'; frame-ancestors 'self';`
- Default per-plugin quotas: `<= 64 MiB` memory (plus WASM fuel cap), `<= 10 MiB` local storage, `<= 5,000 ms` RPC timeout, and `<= 64 KiB/s` KRP extension token bucket (official high-throughput plugins may request dedicated `{sid}__plg_<tag>` substream lanes).
- **2-Strike Auto-Quarantine**: Two uncaught plugin errors or abnormal sidecar exits within 5 minutes transition only that plugin to `quarantined` without disrupting active remote sessions or core UI.

### 2.2 Six Unified Frontend Extension Slots
| Slot ID | Location | Typical Plugins |
|---|---|---|
| `settings.section` | Settings Center (`Extensions`, shown only when enabled) | All configurable plugins |
| `stage.toolbar` | Remote session top/floating toolbar | Terminal, keymap, virtual display, mic, power |
| `stage.overlay` | Transparent interactive layer above remote video | Touch keymap overlay, annotations, OCR |
| `stage.sidebar` | Collapsible remote session side panel | File tools, quick macros |
| `device.action` | Device card/row action menu | WoL wake, SSH terminal, port mapping |
| `nav.workspace` | Main sidebar dedicated workspace tab | Screen wall, advanced file manager, plugin hub |

---

## 3. Package Format (`.kpk`), `manifest.json` & Isolated Config Layout

### 3.1 Disk Layout Under `<user_data_dir>/plugins/`
```text
<user_data_dir>/plugins/
├── plugins-state.json          # Global enable/disable & quarantine state table
├── configs/
│   └── <plugin-id>.json        # Independent per-plugin configuration (preserved on upgrade)
├── secrets/
│   └── <plugin-id>.enc         # Host-managed AEAD ciphertext for type="secret" fields
└── packages/
    └── <plugin-id>@<ver>/      # Extracted .kpk bundles (not used in store builds)
```

### 3.2 `.kpk` Archive Structure
```text
<plugin-id>-<semver>.kpk        (deterministic ZIP, <= 15 MiB)
├── manifest.json               # ID, semver, tier, topology, compat, permissions, settings_schema
├── locales/{zh-CN,en}.json     # Localized labels & descriptions
├── data/                       # Tier 1 declarative presets/templates
├── ui/                         # Tier 2 ESM frontend assets & styles
├── wasm/plugin.wasm            # Tier 2 optional WebAssembly module
├── bin/<os>-<arch>/            # Tier 3 official signed sidecar binaries only
├── CHECKSUMS.sha256            # Per-file SHA-256 digest list
└── SIGNATURE.ed25519           # Ed25519 signature over CHECKSUMS.sha256
```

### 3.3 Dual-Mode Plugin Settings
- **Declarative `settings_schema`** (`boolean`, `select`, `number`, `string`, `hotkey`, `secret`; `scope`: `controller | host | shared`) automatically renders native forms in both the Tauri React UI and the CPU-rendered Lite client.
- **Custom `SettingsPanel`** slots handle rich interactive editors (such as touch keymap layout or port-mapping tables) while reading/writing exclusively through `sdk.config.get()/set()`.
- **Two-Way Visibility**: Disabled plugins leave zero footprint in Settings. Enabled plugins appear under `Extensions` and inject bilingual `search_keywords` into Settings search.

### 3.4 Capability Scope Tiers
- **Basic**: `storage.local`, `ui.settings`, `ui.toolbar`, `ui.workspace`.
- **Confirmable**: `device.list:read`, `session.lifecycle:read`, `krp.ext:send`, `net.https:<explicit-domain>`.
- **High-Sensitivity** (explicit warning + active host guard banner): `session.frame:snapshot`, `session.input:inject`, `clipboard:readwrite`, `fs.scoped:<user-picked-dir>`.
- **Permanently Forbidden**: Account tokens, E2EE private keys, PIN/TOTP vaults, anti-fraud state machines, OTA update authority, privileged service directories, and global keyboard hooks.

---

## 4. Dual-Mode Build Profiles & Dual-Track Release Versioning

The client supports building from a single plugin source repository across three profiles (`--bundle-profile`):

| Track / Profile | Build & Distribution | Version Format | Plugin Loading | OTA / Store Policy |
|---|---|---|---|---|
| **Website Agile (`minimal`)** | Official GitHub Actions (`release.yml`) | 4-segment **`X.Y.Z.BBB`** (e.g. `0.2.0.001`) | 0 plugins embedded; `.kpk` downloaded on demand from the official plugin registry | Split OTA + independent plugin updates enabled |
| **App Store Stable (`store`)** | Internal controlled packaging scripts | Clean 3-segment **`X.Y.Z`** (e.g. `0.2.0`); internal `versionCode`/`CFBundleVersion` tracks `((X*100+Y)*100+Z)*100 + store_seq` | Stable plugins compiled as local async Lazy Chunks; toggled locally via `plugins-state.json` | Dynamic code downloaders, OTA checks, and store-prohibited terms compiled out |
| **Offline Enterprise (`offline-full`)** | Internal / private CI | `X.Y.Z-offline` or `X.Y.Z.BBB` | All allowed plugins embedded as Lazy Chunks; default `enabled: false` | Online OTA disabled |

- **Cross-Track Compatibility Anchor**: KRP handshakes and plugin compatibility matrices compare the 3-segment baseline (`KUKU_APP_BASE_SEMVER`, `X.Y.Z`) and `HOST_PLUGIN_API_VERSION = 1`, allowing store-stable controllers (`0.2.0`) to interoperate seamlessly with agile website hosts (`0.2.0.045`).
- **Same-Account Official Provisioning**: For `dual_peer` plugins on minimal hosts, only `same_account` or `trusted_controller` sessions may trigger `ext.plugin.provision.v1` to install an `official` cold-key-signed `.kpk` (fetched from the official endpoint or relayed directly over encrypted KRP on offline LAN hosts). Cross-account assist sessions and third-party plugins are strictly blocked from remote provisioning.
- **External Plugin SDKs**: Standalone open-source Plugin SDK packages communicate strictly over `postMessage` JSON-RPC, WASM boundaries, or out-of-process IPC so third-party extensions remain cleanly decoupled from the `AGPL-3.0-only` client microkernel.

---

## 5. Planned 13 Official Modular Plugins

| # | Plugin ID | Feature Scope | Tier | Topology |
|---:|---|---|:---:|---|
| 1 | `kuku.terminal` | Remote terminal & SSH fallback | 2 + 3 | `dual_peer` |
| 2 | `kuku.port-mapping` | TCP `-L` port mapping & local SOCKS5 `-D` | 2 + 3 | `dual_peer` |
| 3 | `kuku.mcp-gateway` | Local AI MCP control gateway | 3 | `host_only` |
| 4 | `kuku.screen-wall` | Multi-device real-time screen wall | 2 | `controller_only` |
| 5 | `kuku.file-tools` | Dual-pane file manager & APK batch installer | 2 | `dual_peer` |
| 6 | `kuku.touch-keymap` | Touch virtual keymap editor & preset packs | 1 + 2 | `controller_only` |
| 7 | `kuku.gamepad-vigem` | Physical gamepad passthrough & ViGEmBus / uinput | 3 | `dual_peer` |
| 8 | `kuku.virtual-display` | Windows VDD & wireless extended display | 2 + 3 | `dual_peer` |
| 9 | `kuku.mic-uplink` | Controller mic uplink & host virtual microphone | 2 + 3 | `dual_peer` |
| 10 | `kuku.power-control` | Wake-on-LAN & custom power webhook templates | 1 + 2 | `dual_peer` |
| 11 | `kuku.piv-security` | Hardware PIV smart-card auth & lock-on-removal | 3 | `controller_only` |
| 12 | `kuku.labs-gfx` | KuKu-GFX hybrid lossless tile codec lab | 2 | `dual_peer` |
| 13 | `kuku.expert-tuning` | Expert codec/GPU/network/host-TOTP & efficiency UI | 1 + 2 | `controller_only` |

---

## 6. Default Clean-Core Settings Layout (4 Tabs / 9 Cards)

1. **General**: (1) Appearance, Theme & Language; (2) Startup & Pre-Login Service (desktop host only).
2. **Display & Network**: (3) Quality Preset (`Auto / Sharp / Smooth / Data Saver`), Basic Audio & Text Clipboard; (4) Connection Status (collapsed link for proxy / private relay).
3. **Security & Permissions**: (5) OS Permission Checklist; (6) Host Access Password / Dynamic Code & Privacy Shield; (7) App Lock.
4. **Account & About**: (8) Account Sign-In, 2FA & Base Sync; (9) Version Info & Feedback (update check present on website builds only; compiled out on store builds).

---

## 7. Phased Rollout on `feat/plugin-architecture`

- **Phase 0**: Branch fork from `main` & public architecture specification (this document).
- **Phase 1**: Frontend `PluginRegistry`, 6 extension slots, `plugins-state.json`, declarative `settingsSchema` renderer, local Plugin Hub UI, and 4-tab / 9-card Settings refactor.
- **Phase 2**: Rust `kuku-plugin-host`, `kukuplugin://` protocol, sandbox CSP, `OP_EXT_ENVELOPE` routing, 2-Strike quarantine, privileged service zero-plugin lock, first 4 extracted plugins (`kuku.touch-keymap`, `kuku.screen-wall`, `kuku.mcp-gateway`, `kuku.terminal`), and dual-mode build profiles.
- **Phase 3**: Remaining 9 official plugins, legacy upgrade migration detector, registry client integration, and store compliance verification gate.
- **Phase 4**: Public open-source Plugin SDK packages, CLI (`init / dev / lint / pack / publish`), and community developer onboarding.
