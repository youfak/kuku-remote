# KuKu Remote `v0.1.9.052` (2026-12-28)

**Harden Windows virtual display driver downloader pure-Rust TLS & solidify 111 anti-regression guards & Fix Win10 MttVDD 24.12.24 zero-mode recovery, legacy Intel QSV blur, WinService RDP bridge & auth error frame, add macOS AC-only keep-awake (#122) & real GitHub README contributors**  
*加固 Windows 虚拟屏驱动下载纯 Rust TLS 链路并固化 111 项防复发回归门禁、修复 Win10 虚拟屏 24.12.24 零模式恢复、老 Intel QSV 画质模糊、Win 服务 RDP 桥接与错误帧，新增 Mac 仅接电源防休眠 (#122) 及重构真实开源 README 贡献墙*

### 🐛 Bug Fixes
- **`windows`**: Configure preconfigured pure-Rust webpki-roots TLS (tls_backend_preconfigured) on the Windows MttVDD driver archive HTTP downloader to eliminate bare reqwest TLS drift, backed by workspace-wide static invariants and 111 anti-regression test guards
- **`windows`**: Fix Win10 MttVDD 24.12.24 zombie enum_modes=0 output and skipped recovery: emit clean deduplicated 5-block 24.12.24 XML with default GPU, track usable_mtt_adapters (attached or enum_modes>0) to trigger safe-XML + PnP recovery, log reboot_required, and add regression tests
- **`windows`**: Fix KuKuRemoteService closing auth-rejected pipe clients without writing a structured error frame (causing os error 233 and breaking UAC fallback), support spawning/preserving --uac-helper in active logged-in RDP sessions when console is inactive, guard pipe self-heal by active session state, and add regression tests

### ✨ Improvements & Architecture
- **`video`**: Fix legacy Intel QSV (e.g. HD 4600) blur caused by disabled static refinement, MaxQP=42 clamp, and QualityVsSpeed=20/0: unlock static QP/quality convergence without rate-reset pulses, tune QSV quality balance (45–50), preserve Aperture on sRGB fallback, eliminate 1D NV12 double copy, smooth Overlay cold-start pacing to prevent 2.5s UDP stalls, and add regression tests
- **`macos`**: Add macOS Keep-Awake 'Only when plugged in (AC power)' option (#122): monitor AC power via IOKit (IOPSCopyPowerSourcesInfo) to pause keep-awake & release assertions on battery and auto-resume on AC power with zero IPC ABI break, 10-locale i18n, and unit tests

### 🔧 Build, Signing & Release Pipeline
- **`oss`**: Refactor all 10 OSS README contributor sections and sync script: remove hardcoded seed points and pixel placeholder PNGs, and render real clickable GitHub avatars from merged OSS PRs & acknowledgements (excluding maintainer accounts and closed-source cloud changes)

### 📋 中文更新说明
- **[修复 · `windows`]** 为 Windows MttVDD 虚拟屏驱动归档下载 HTTP 客户端补齐纯 Rust webpki-roots TLS 预配置（tls_backend_preconfigured），消除绕过统一 TLS 工厂的隐患，并全仓静态门禁锁死 111 项历史云端缺陷防复发回归测试
- **[修复 · `windows`]** 修复 Windows 10 降级 MttVDD 24.12.24 后因 XML 含 26.12.3 残留块与重复 60Hz 刷新率导致虚拟输出处于 enum_modes=0 僵尸态及跳过恢复的问题：为 24.12.24 生成纯净无重复 5 块 XML（默认 GPU default），新增 usable_mtt_adapters（已附着或 enum_modes>0）检测触发自动安全 XML + PnP 恢复并记录 reboot_required，同步补齐回归测试
- **[优化 · `video`]** 修复老款 Intel 核显（HD 4600 等）启用 Quick Sync 硬编后因禁用静态锐化、MaxQP 锁死 42 及 QualityVsSpeed=20/0 导致画面比软编更糊的问题：静态细化允许降 MaxQP 与提升 Quality（不触发重置码率脉冲）、调优 QSV 画质平衡档（45–50）、sRGB 降级保留 Aperture 裁剪属性并消除 1D NV12 整帧二次拷贝；优化 EasyTier/Overlay 冷启动温和慢启动与在途窗口抑爆，缓解 2.5s UDP stall，同步纳入回归测试
- **[修复 · `windows`]** 修复 KuKuRemoteService 管道鉴权拒接非提权调用时未回写错误帧即断管导致客户端收到 os error 233 无法回退 UAC 的问题；修复服务主循环在 RDP 会话下不拉起并主动杀掉 --uac-helper 导致 RDP 持续 uac_pipe_avail=false 及无效自愈重启的问题，补齐会话态校验与回归测试
- **[优化 · `macos`]** 新增 Mac 端防止休眠「仅在连接电源时开启」选项（#122）：通过 IOKit（IOPSCopyPowerSourcesInfo）实时监测交流电源状态，拔电自动暂停防休眠并释放合盖/唤醒断言避免耗干电量，插回电源自动恢复，零 IPC ABI 变更并补齐 10 语言文案与单元测试
- **[构建 · `oss`]** 重构 10 份多语言开源 README 贡献者墙与同步脚本：彻底移除硬编码假种子积分与像素占位图，改从 8 个开源仓真实已合并 PR 与社区致谢生成高清可点击 GitHub 头像墙（排除维护者本人，且不混入闭源云端改动）

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.052-arm64.dmg`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.052-x64.dmg`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
