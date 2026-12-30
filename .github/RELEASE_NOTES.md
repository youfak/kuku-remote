# KuKu Remote `v0.1.9.057` (2026-12-30)

**Fix Windows NVENC connect crash (0xC0000005) and iOS tao AppState panic**  
*根治 Windows NVENC 连接闪退与 iOS tao 状态机崩溃*

### 🐛 Bug Fixes
- **`crash-resilience`**: Added isolated out-of-process Windows NVENC probe (--probe-nvenc) and driver-fingerprint persistent crash circuit breaker (auto-fallback to MFT/CPU with zero host crashes and auto-recovery on driver update), fixed shared D3D11 synchronization, TDR pre-checks, Frame-0 reconfigure and dynamic resize state machine; blocked iOS ExitRequested/exit calls to work around upstream tao AppState bug, eliminated synchronous UIKit/PiP/biometric re-entrancy, and preserved the first panic record in crash guard.

### 📋 中文更新说明
- **[修复 · `crash-resilience`]** Windows 端新增子进程 NVENC 隔离预检（--probe-nvenc）与基于驱动 DLL 指纹的持久化熔断器（故障驱动零主进程闪退自动降级 MFT/CPU，升级驱动后自动恢复），并修复 D3D11 共享上下文并发锁、TDR 前置检查、第 0 帧误重配及动态分辨率重建；iOS 端拦截 RunEvent::ExitRequested 与退出调用避开上游 tao 状态机缺陷，清除安全区/布局/PiP/生物识别同步重入并在崩溃守卫中保留首个 panic 现场。

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`, `kuku-remote-core-win-x64-0.1.9.057.exe.gz`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.057-arm64.dmg`, `KuKu-Remote-macos-arm64-0.1.9.057.app.tar.gz`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.057-x64.dmg`, `KuKu-Remote-macos-x64-0.1.9.057.app.tar.gz`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, `kuku-remote-core-linux-x64-0.1.9.057.gz`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Split UI OTA (`UIBundle`)**: `ui-bundle-0.1.9.057.tar.gz`
- **Web Remote Controller (`web-remote.kukuvm.com`)**: `web-remote-dist-0.1.9.057.tar.gz`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
