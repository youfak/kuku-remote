# KuKu Remote `v0.1.9.060` (2026-12-30)

**Unlock Direct LAN H.264 clarity bitrate, fix Haswell Intel QSV macroblocks & Windows OTA boot-guard race**  
*解锁直连局域网与低延迟 H.264 清晰度码率，根治老 Intel QSV 宏块涂抹与 Windows OTA 启动守卫误杀*

### 🐛 Bug Fixes
- **`win-qsv-lan-qos-ota`**: 1) Fix Direct LAN cold-start, Wi-Fi (srtt<=15ms), and clean TCP sessions being throttled to 4.88 Mbps by is_abundant_network, and upgrade low-RTT direct/overlay H.264 clarity floor with FPS scaling (1080p >= 5.0 Mbps @ 30fps / >= 6.5 Mbps @ 60fps) while preserving OfficialRelay/data_saver caps; 2) Fix Haswell Intel HD 4600 QSV mid-frame macroblock smearing & static-refinement freeze via crisp desktop-text init bounds (Quality>=82, MinQP<=15, MaxQP<=30), 1.8x peak / 250ms VBV headroom, honoring <=35fps OutputType, and safe bitrate-only static refinement (zero MEError); 3) Fix Windows OTA 15s Boot Guardian kill race & false abnormal_exit(exit_code=1) reports on slow elevated WebView2 laptops by spawning the 6s health confirm before synchronous window build, widening Windows grace to 30s, and clearing active_<pid>.json before guard termination.

### 📋 中文更新说明
- **[修复 · `win-qsv-lan-qos-ota`]** 1) 修复直连局域网在冷启动未探测、Wi-Fi（srtt<=15ms）与干净 TCP 下被 is_abundant_network 误限速至 4.88 Mbps 的问题，并按帧率提升低延迟直连/虚拟组网 H.264 清晰度底线（1080p 30fps >= 5.0 Mbps / 60fps >= 6.5 Mbps），同时保持官方中继与省流模式窄带保护不变；2) 根治 Haswell Intel HD 4600 QSV 编码白底 PDF 出现帧内巨型 16x16 宏块且停滚不回锐的问题：初始化锁定文字高清晰度下界（Quality>=82, MinQP<=15, MaxQP<=30）、峰均比扩至 1.8x 与 250ms VBV 缓冲、<=35fps 时遵循原生帧率不再强锁 60fps，并改为纯码率静态精修冲刺（零 MEError）；3) 修复 Windows 老本 OTA 升级后因提权 WebView2 冷启超 15s 被启动守卫误杀并上报假 abnormal_exit(exit_code=1) 的竞态：提前启动 6s 核心健康确认、Windows 守卫宽限扩至 30s 并在超时强杀前清理 active_<pid>.json。

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.060-arm64.dmg`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.060-x64.dmg`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
