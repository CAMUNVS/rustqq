#Requires -Version 5.1
<#
  一键出包：release 编译 → 便携 zip + 安装包 exe + 校验和
  用法：powershell -File packaging\build-release.ps1 [-Version 0.2.8.4] [-SkipBuild]
#>
param(
    [string]$Version = "0.2.8.4",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# 安装器里的版本号（界面、VERSIONINFO、注册表 DisplayVersion）都跟着这个走，
# 否则 installer 自己的 crate 版本永远停在 0.x，属性面板和实际发布版对不上。
$env:RUSTQQ_VERSION = $Version
# 旧脚本仍读 OPENQQ_VERSION，保留一份兼容值
$env:OPENQQ_VERSION = $Version

# ---- 环境：把 rc.exe 拉进 PATH，否则 exe 会静默没有图标 ----
# 只认名字是版本号的目录：bin 下面还有 x64 / x86 这种目录，按字符串降序会把
# "x64" 排到 10.0.xxxx 前面，拼出来是个不存在的路径（这个坑踩过一次）。
$kitsRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
$kits = Get-ChildItem $kitsRoot -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^\d+\.\d+' } |
    Sort-Object { [version]($_.Name -replace '[^\d.].*$', '') } -Descending |
    Select-Object -First 1
if ($kits) {
    $env:PATH = (Join-Path $kits.FullName "x64") + ";" + $env:PATH
    Write-Host "      rc.exe 取自 $($kits.Name)"
}

$cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
if (-not (Test-Path $cargo)) { throw "找不到 cargo：$cargo" }

# ---- 抹掉 exe 里的本机路径 ----
# 依赖的 panic 位置会把绝对路径编进去：不处理的话，用户看到崩溃栈就能读出
# C:\Users\<用户名>\.cargo\registry\...，既露了目录结构也露了打包者是谁。
# 只在出包时注入，日常 cargo build 不受影响；等号右边留空表示整段前缀删掉。
# RUSTFLAGS 按空白切分、不支持引号，所以路径带空格时干脆跳过（这种情况罕见，
# 真碰上就得改用 .cargo\config.toml 的 rustflags 数组）。
if ($env:USERPROFILE -and $env:USERPROFILE -notmatch '\s') {
    $flag = "--remap-path-prefix=$env:USERPROFILE="
    if ($env:RUSTFLAGS) {
        if ($env:RUSTFLAGS -notmatch 'remap-path-prefix') { $env:RUSTFLAGS = "$($env:RUSTFLAGS) $flag" }
    } else {
        $env:RUSTFLAGS = $flag
    }
    Write-Host "      编译路径已 remap：$env:USERPROFILE → (空)"
} else {
    Write-Warning "USERPROFILE 含空格或为空，跳过 remap-path-prefix"
}

# ---- 1. 主程序 release ----
if (-not $SkipBuild) {
    Write-Host "[1/6] cargo build --release"
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "release 编译失败" }

    # 扫码登录是独立 crate（WebView2 依赖不进主程序），产物要跟主 exe 放一起：
    # 主程序按 exe 同目录找 qzone-login.exe，缺了就在状态栏提示找不到。
    Write-Host "[2/6] cargo build --release (qzone-login)"
    Push-Location "qzone-login"
    & $cargo build --release
    $qzoneCode = $LASTEXITCODE
    Pop-Location
    if ($qzoneCode -ne 0) { throw "qzone-login 编译失败" }
} else {
    Write-Host "[1/6] 跳过编译"
    Write-Host "[2/6] 跳过编译（qzone-login）"
}

# ---- 2. 组装载荷目录（安装器会把它整个嵌进去） ----
Write-Host "[3/6] 组装 dist\pkg"
$dist = Join-Path $root "dist"
$pkg = Join-Path $dist "pkg"
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
New-Item -ItemType Directory -Path $pkg -Force | Out-Null
Copy-Item "target\release\rustqq.exe" $pkg
Copy-Item "qzone-login\target\release\qzone-login.exe" $pkg
# native 由 build.rs 一并拷到 target\release\native：本版仍用上游预编译
# 注入运行时作为过渡（launcher/bootstrap/session.cjs），不带 third_party 源码目录。
if (Test-Path "target\release\native") {
    Copy-Item "target\release\native" $pkg -Recurse
} else {
    Write-Warning "target\release\native 不存在，本次包不带注入器资源"
}
# 内置协议端：两个 zip 随包走，运行期解压到 LocalAppData；没有就明确失败，别出个缺功能的包。
if (-not (Test-Path "target\release\runtime\napcat-v4.18.41.zip") -or
    -not (Test-Path "target\release\runtime\snowluma-v2.4.2.zip")) {
    throw "缺少内置协议端发行包。先运行 packaging\runtime\fetch-runtimes.ps1 再出包。"
}
Copy-Item "target\release\runtime" $pkg -Recurse
Copy-Item "packaging\runtime\RUNTIME-NOTICE.md" $pkg
Copy-Item "settings.example.json", "README.md", "LICENSE", "NOTICE" $pkg
Copy-Item "packaging\快速开始.txt" $pkg
# README 顶部的品牌图标：保留仓库里的原图标，随包一起带上。
New-Item -ItemType Directory -Path (Join-Path $pkg "assets") -Force | Out-Null
Copy-Item "assets\icon.svg" (Join-Path $pkg "assets\icon.svg")
Copy-Item "assets\icon-rq.svg" (Join-Path $pkg "assets\icon-rq.svg")

# ---- 2.5 门：本版仍使用上游预编译注入运行时作为过渡 ----
# 允许 native/ 下随包携带 openqq-launch.exe / openqq-bootstrap.dll / session.cjs；
# 但禁止把 third_party/ 源码目录整体塞进载荷，源码对应关系见 NOTICE 与发布页源码包。
if (Test-Path (Join-Path $pkg "third_party")) {
    throw "载荷里出现 third_party/ 目录（源码不进安装包）"
}
$notice = Join-Path $pkg "NOTICE"
if (-not (Test-Path $notice)) { throw "载荷缺少 NOTICE（上游 AGPL 署名）" }


# ---- 3. 编译安装器：先卸载器、再安装器 ----
# 顺序不能反：安装器在构建期把卸载器 exe 读进二进制里（include_bytes!），
# 卸载器还没编出来就只能退化成「复制安装器自身」那个 8MB 的大块头。
Write-Host "[4/6] 编译卸载器"
Push-Location "packaging\installer"
& $cargo build --release --bin rustqq-uninstaller
$code = $LASTEXITCODE
if ($code -eq 0) {
    Write-Host "[5/6] 编译安装器（嵌入载荷与卸载器）"
    & $cargo build --release --bin rustqq-setup
    $code = $LASTEXITCODE
}
Pop-Location
if ($code -ne 0) { throw "安装器编译失败" }

# ---- 4. 出包 ----
Write-Host "[6/6] 打 zip + 收安装包 + 校验和"
$stage = Join-Path $dist "RustQQ-$Version-win64"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item "$pkg\*" $stage -Recurse
Compress-Archive -Path $stage -DestinationPath (Join-Path $dist "RustQQ-$Version-win64-portable.zip") -CompressionLevel Optimal -Force
Copy-Item "packaging\installer\target\release\rustqq-setup.exe" (Join-Path $dist "RustQQ-Setup-$Version.exe") -Force

# 校验和：只算当前版本的两个资产，别把 dist 里旧版本一起写进发布文件。
# 不依赖 Get-FileHash（VsDevCmd 会改 PSModulePath，模块可能加载不到）
$sha = [System.Security.Cryptography.SHA256]::Create()
$assets = @(
    (Join-Path $dist "RustQQ-$Version-win64-portable.zip"),
    (Join-Path $dist "RustQQ-Setup-$Version.exe")
)
$lines = foreach ($f in $assets) {
    if (-not (Test-Path $f)) { throw "缺少产物：$f" }
    $fs = [IO.File]::OpenRead($f)
    try {
        $h = ([BitConverter]::ToString($sha.ComputeHash($fs)) -replace '-', '').ToLower()
    } finally {
        $fs.Dispose()
    }
    "$h  $(Split-Path -Leaf $f)"
}
$lines | Set-Content (Join-Path $dist "SHA256SUMS.txt") -Encoding ascii
$lines | Set-Content (Join-Path $dist "SHA256SUMS-$Version.txt") -Encoding ascii

Get-ChildItem $dist -File | Select-Object Name, @{ n = "MB"; e = { [math]::Round($_.Length / 1MB, 2) } }
Write-Host "完成：$dist"
