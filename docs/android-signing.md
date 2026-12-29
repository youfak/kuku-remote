# Android 社区版长期签名

覆盖升级需要保留**原签名密钥**，沿用同一应用 ID，并提高 `versionCode`。
三个社区版本共用一套密钥，但各自独立安装。已有 `*-community.apk` 时先找回原密钥库，
不要重新生成。旧 `*-test.apk` 的一次性密钥没有保留，首次切换时先备份应用数据，
再卸载旧测试包并安装同版本类型的社区包。这里的密钥与官方发行无关。

## Windows 快速配置（仅首次创建本分支的签名）

以下命令针对 `youfak/kuku-remote`，需要 PowerShell 7.2+、JDK 17+、GitHub CLI 和仓库管理权限。
如已有正式签名或希望另选密钥库，请跳过此节，按后文使用原证书。不要把密码、验证码、令牌或私钥发送到聊天。

```powershell
gh auth login --hostname github.com --web --git-protocol https
# 先核对 GitHub 仓库，无同名签名项才创建；指定仓库外的备份路径（父目录需存在）。
.\scripts\setup-android-signing.ps1 -Create -BackupPath 'D:\私有备份\kuku-android.p12' -Configure -VerifyBuild
```

- 请先把示例备份路径换成自己可写、未同步到公共云盘的独立位置。按提示给备份设置独立强密码，
  在另一台可信电脑用 `keytool -list -v -keystore 备份路径` 核对证书 SHA-256 并保管密码。
- 主密钥库位于 `%LOCALAPPDATA%\KuKuRemote\signing\community.p12`。其随机密码由当前用户的 Windows DPAPI 保护。
  仅复制 `community.dpapi` 到新电脑不能恢复，请在更换系统前完成备份。无参数运行脚本可查看本机证书指纹和到期日。
- `-Configure` 写入三个仓库 Secrets、`OSS_ANDROID_CERT_SHA256` 及 `REQUIRE_ANDROID_SIGNING=true`。
  提交中断时去掉 `-Create` 和已有备份路径，以同一证书重试。不同指纹、未知旧密钥、单独的旧私钥密码均会阻止写入。
  Secret 只能回读名称；需检查构建产物才可确认签名数据正确。
- `-VerifyBuild` 只触发 `main` 的三个 Android Artifacts，**不发布 Release**。在 Actions 中按第 3 节核验。
  已有测试包不会被重新签名。
- 默认不向自动上游同步提供签名凭据。在严格模式下，这类任务将拒绝生成测试 APK。
  审查后可手动在 `main` 上执行，或在确认信任同步代码后显式加 `-SignSync` 允许自动同步使用签名。
  具体风险见下文。后续章节的手动创建和上述自动创建二选一，切勿重复生成。

## 1. 仅首次创建

在自己受信任的电脑上使用 JDK 17 的 `keytool`。下面是 PowerShell 示例；
密钥库放在仓库外、仅本人可访问且未同步到公共云盘的目录中。密码由工具交互询问，
用密码管理器生成并保管长随机密码。示例证书有效期为 10,000 天，并非永不过期。

```powershell
$store = Join-Path $HOME 'kuku-community.p12'
if (Test-Path -LiteralPath $store) { throw '密钥库已存在，请先核对原签名' }
keytool -genkeypair -storetype PKCS12 -keystore $store -alias kuku-community -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=KuKu Community"
if ($LASTEXITCODE -ne 0) { throw '生成失败' }
keytool -list -v -keystore $store -alias kuku-community
```

记录证书的 **SHA256** 指纹、别名和到期日。把密钥库加密备份到两个独立位置，
另行保管密码，并在备份上运行 `keytool -list -v` 核对指纹。GitHub Secrets 不是备份。
复用旧密钥时，将示例路径和别名换成原值，跳过生成命令。

## 2. 配置 GitHub Actions

在**自己的客户端仓库**打开 **Settings → Secrets and variables → Actions**。
在 **Secrets** 中录入：

- `OSS_ANDROID_KEYSTORE_B64`：密钥库的单行 Base64。它等同于密钥库文件，不要贴进日志、聊天或代码。
- `OSS_ANDROID_STORE_PASS`：密钥库密码。
- `OSS_ANDROID_KEY_ALIAS`：上例为 `kuku-community`。
- `OSS_ANDROID_KEY_PASS`：仅当私钥密码不同于密钥库密码时需要。上例省略。

也可使用已登录的 GitHub CLI。在 PowerShell 中明确指定目标仓库，
确认无误后再执行；这些命令会写入或覆盖同名 Secrets。密码在提示时输入。

```powershell
$repo = 'OWNER/kuku-remote'  # 替换 OWNER
$store = Join-Path $HOME 'kuku-community.p12'
[Convert]::ToBase64String([IO.File]::ReadAllBytes($store)) | gh secret set OSS_ANDROID_KEYSTORE_B64 --repo $repo
gh secret set OSS_ANDROID_STORE_PASS --repo $repo
gh secret set OSS_ANDROID_KEY_ALIAS --repo $repo
```

在 **Variables** 中配置：

- `OSS_ANDROID_CERT_SHA256`：推荐固定为第 1 步记录的证书指纹。只填 64 个十六进制字符，
  或以冒号分隔的 32 组双位字符，大小写均可。它不是 APK 文件的哈希。
- `REQUIRE_ANDROID_SIGNING=true`：严格模式，签名步骤缺少持久密钥时失败。
  默认 `false`。只要传入了指纹或任一非空凭据，配置不完整就会失败，不回退到测试签名。
- `SIGN_SYNC_ANDROID=true`：可选。上游同步默认隔离签名密钥。开启后同步到
  `main` 的构建代码也可能接触长期密钥；仅在信任上游及其构建依赖、保护好分支后启用。
  希望逐次审查时保持关闭，审查后在 `main` 手动触发社区打包。

## 3. 核验产物

在 `main` 手动运行社区构建，下载 Android 构建产物。确认三个版本文件名均以
`-community.apk` 结尾，且各自 `certificate.txt` 的
`Signer #1 certificate SHA-256 digest` 都匹配备份指纹。每份 `SHA256SUMS` 覆盖 APK 和证书报告。
也可在解压目录用 Android SDK Build-Tools 的 `apksigner` 独立验证：

```powershell
Get-ChildItem *-community.apk | ForEach-Object {
    & "$env:ANDROID_HOME/build-tools/35.0.0/apksigner.bat" verify --verbose --print-certs $_.FullName
    if ($LASTEXITCODE -ne 0) { throw 'APK 验签失败' }
}
```

如指纹不符，暂停发布，先核对密钥库和别名，不要直接改成新指纹。
下次发布前，在测试设备上确认新版本可覆盖安装并保留数据。
开发时可在仓库根目录执行 `timeout 60s bash scripts/test-android-signing.sh`，
使用模拟 SDK 检查签名分支；这不代替真实 APK 验签。
