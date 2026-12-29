#requires -Version 7.2
# 只有 -Configure 会写 GitHub；无参数只检查本机。密钥不会进入工作树或命令行。
[CmdletBinding()]
param(
    [switch]$Create,
    [switch]$Configure,
    [switch]$SignSync,
    [switch]$VerifyBuild,
    [string]$BackupPath,
    [string]$GhPath
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw '此工具需要 Windows 用户级 DPAPI。' }
if (($SignSync -or $VerifyBuild) -and !$Configure) { throw '需同时指定 -Configure。' }
$repo = 'youfak/kuku-remote'
$remote = "github.com/$repo"
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$dir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'KuKuRemote\signing'
$store = Join-Path $dir 'community.p12'
$protected = Join-Path $dir 'community.dpapi'
$aliasName = 'kuku-community'
$keytool = (Get-Command keytool.exe -CommandType Application -ErrorAction Stop).Source

function Invoke-Tool([string]$Exe, [string[]]$Options, [string]$InputText, [string]$StorePassword) {
    # 凭据只通过子进程 stdin 或 keytool 的专用子进程环境传递。
    $info = [Diagnostics.ProcessStartInfo]::new($Exe)
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $info.CreateNoWindow = $true
    foreach ($item in $Options) { $info.ArgumentList.Add($item) }
    if ($StorePassword) { $info.Environment['KUKU_STORE_PASS'] = $StorePassword }
    $info.Environment['GH_HOST'] = 'github.com'
    $info.Environment['GH_PROMPT_DISABLED'] = '1'
    foreach ($n in @('GH_DEBUG','GH_TRACE','JAVA_TOOL_OPTIONS','_JAVA_OPTIONS','JDK_JAVA_OPTIONS')) {
        [void]$info.Environment.Remove($n)
    }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if ($InputText) { $child.StandardInput.Write($InputText) }
        $child.StandardInput.Close()
        if (!$child.WaitForExit(45000)) { $child.Kill($true); throw '子进程运行超时。' }
        [void]$stderr.GetAwaiter().GetResult()
        if ($child.ExitCode -ne 0) {
            throw "工具执行失败：$([IO.Path]::GetFileName($Exe)) $($Options[0])，退出码 $($child.ExitCode)。请检查登录、权限和本地密钥库。"
        }
        return $stdout.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}

function Read-RepoSigning {
    $secretNames = Invoke-Tool $GhPath @('secret','list','--app','actions','--repo',$remote,'--json','name','--jq','.[].name')
    $signing = Invoke-Tool $GhPath @('variable','list','--repo',$remote,'--json','name,value','--jq',
        'map(select(.name == "OSS_ANDROID_CERT_SHA256" or .name == "REQUIRE_ANDROID_SIGNING" or .name == "SIGN_SYNC_ANDROID")) | map({key: .name, value: .value}) | from_entries')
    $vars = $signing | ConvertFrom-Json -AsHashtable
    return @{
        Names = @($secretNames -split '\r?\n' | Where-Object { $_ -like 'OSS_ANDROID_*' })
        Pin = ([string]$vars['OSS_ANDROID_CERT_SHA256']).Replace(':','').ToUpperInvariant()
        Required = $vars['REQUIRE_ANDROID_SIGNING']
        Sync = $vars['SIGN_SYNC_ANDROID']
    }
}

if ($Configure) {
    if (!$GhPath) {
        $cli = Get-Command gh.exe -CommandType Application -ErrorAction SilentlyContinue
        if ($cli) { $GhPath = $cli.Source }
        else { $GhPath = Join-Path $root 'target\signing-setup\bin\gh.exe' }
    }
    $GhPath = (Resolve-Path -LiteralPath $GhPath).Path
    if ($GhPath.StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase) -and
        (Get-FileHash -LiteralPath $GhPath -Algorithm SHA256).Hash -ne '0F91A3524706CD8DD4842BA269D972952683E5380DBF73C86330195E7A6E8CAB') {
        throw '仓库内 gh.exe 未通过指纹检查，请使用自行安装的 GitHub CLI。'
    }
    $access = Invoke-Tool $GhPath @('api','--hostname','github.com',"repos/$repo",'--jq','.full_name + ":" + (.permissions.admin|tostring)')
    if ($access -ne ($repo + ':true')) { throw "请使用 $repo 的管理员账号登录 GitHub CLI。" }
    $before = Read-RepoSigning
    if ($Create -and ($before.Names.Count -or $before.Pin)) {
        throw '远端已有签名项，请先核对原始密钥库。没有创建新证书。'
    }
}
if ($Create) {
    if ((Test-Path -LiteralPath $store) -or (Test-Path -LiteralPath $protected) -or
        (Test-Path -LiteralPath (Join-Path $HOME 'kuku-community.p12'))) {
        throw '检测到既有签名文件，拒绝覆盖。'
    }
    if ($dir.StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw '签名目录必须位于仓库外。'
    }
    [void][IO.Directory]::CreateDirectory($dir)
    $pass = [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
    $enc = [Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($pass),$null,
        [Security.Cryptography.DataProtectionScope]::CurrentUser)
    $file = [IO.File]::Open($protected,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None)
    try { $file.Write($enc,0,$enc.Length) } finally { $file.Dispose() }
    [void](Invoke-Tool $keytool @('-genkeypair','-noprompt','-storetype','PKCS12','-keystore',$store,
        '-alias',$aliasName,'-storepass:env','KUKU_STORE_PASS','-keyalg','RSA','-keysize','3072',
        '-validity','10000','-dname','CN=KuKu Community') '' $pass)
}
if (!(Test-Path -LiteralPath $store -PathType Leaf) -or !(Test-Path -LiteralPath $protected -PathType Leaf)) {
    throw '未找到本工具管理的本机签名。已发布过正式社区包时请复用原证书；仅首次使用 -Create。'
}
$pass = [Text.Encoding]::UTF8.GetString([Security.Cryptography.ProtectedData]::Unprotect(
    [IO.File]::ReadAllBytes($protected),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser))
try {
    $pem = Invoke-Tool $keytool @('-exportcert','-rfc','-storetype','PKCS12','-keystore',$store,
        '-alias',$aliasName,'-storepass:env','KUKU_STORE_PASS') '' $pass
    $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::CreateFromPem($pem)
    try {
        if ($cert.NotAfter -le (Get-Date)) { throw '签名证书过期。' }
        $pin = $cert.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
        Write-Host "Android certificate SHA-256: $pin"
        Write-Host "Expires: $($cert.NotAfter.ToString('yyyy-MM-dd'))"
    } finally { $cert.Dispose() }
    if ($BackupPath) {
        $dest = [IO.Path]::GetFullPath($BackupPath)
        if ($dest.StartsWith($root + '\',[StringComparison]::OrdinalIgnoreCase) -or (Test-Path -LiteralPath $dest)) {
            throw '备份必须是仓库外尚不存在的文件。'
        }
        # keytool 由用户在自己终端为离线备份设置独立密码，原始密码不回显。
        $proc = [Diagnostics.ProcessStartInfo]::new($keytool)
        $proc.UseShellExecute = $false
        $proc.Environment['KUKU_STORE_PASS'] = $pass
        foreach ($item in @('-importkeystore','-srckeystore',$store,'-srcstoretype','PKCS12',
            '-srcstorepass:env','KUKU_STORE_PASS','-srcalias',$aliasName,'-destkeystore',$dest,
            '-deststoretype','PKCS12')) { $proc.ArgumentList.Add($item) }
        $backup = [Diagnostics.Process]::Start($proc)
        try {
            $backup.WaitForExit()
            if ($backup.ExitCode -ne 0 -or !(Test-Path -LiteralPath $dest -PathType Leaf)) { throw '备份失败。' }
        } finally { $backup.Dispose() }
    }
    if (!$Configure) { return }
    $names = @('OSS_ANDROID_STORE_PASS','OSS_ANDROID_KEY_ALIAS','OSS_ANDROID_KEYSTORE_B64')
    if ($before.Pin -and $before.Pin -ne $pin) { throw '远端证书指纹不同，已停止。' }
    if ($before.Names.Count -and !$before.Pin) { throw '已有未知签名项且未固定指纹，请先人工核实。' }
    if ($before.Names -contains 'OSS_ANDROID_KEY_PASS') { throw '已有独立私钥密码，请先核实原签名。' }
    if ($before.Sync -eq 'true' -and !$SignSync) { throw '仓库已启用同步签名，请先核实 SIGN_SYNC_ANDROID。' }

    # 先固定证书和严格策略，再依次补全缺失项；中途失败可用同一证书继续。
    foreach ($pair in @(@('OSS_ANDROID_CERT_SHA256',$pin),@('REQUIRE_ANDROID_SIGNING','true'))) {
        [void](Invoke-Tool $GhPath @('variable','set',$pair[0],'--repo',$remote,'--body',$pair[1]))
    }
    foreach ($name in $names) {
        if ($before.Names -contains $name) { continue }
        $value = switch ($name) {
            'OSS_ANDROID_STORE_PASS' { $pass }
            'OSS_ANDROID_KEY_ALIAS' { $aliasName }
            'OSS_ANDROID_KEYSTORE_B64' { [Convert]::ToBase64String([IO.File]::ReadAllBytes($store)) }
        }
        try { [void](Invoke-Tool $GhPath @('secret','set',$name,'--repo',$remote,'--app','actions') $value) }
        finally { $value = $null }
    }
    if ($SignSync) {
        [void](Invoke-Tool $GhPath @('variable','set','SIGN_SYNC_ANDROID','--repo',$remote,'--body','true'))
    }
    $after = Read-RepoSigning
    if ($after.Pin -ne $pin -or $after.Required -ne 'true' -or
        ($SignSync -and $after.Sync -ne 'true') -or @($names | Where-Object { $after.Names -notcontains $_ }).Count) {
        throw '签名配置回读检查失败，请用 -Configure 重试。'
    }
    Write-Host "Verified secret names and signing policy for $repo. APK verification is still required."
    if ($VerifyBuild) {
        [void](Invoke-Tool $GhPath @('workflow','run','community-build.yml','--repo',$remote,'--ref','main','-f','android_only=true'))
        Write-Host 'Dispatched Android-only artifacts build on main (no release).'
    }
} finally { $pass = $null }
