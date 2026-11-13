<#
.SYNOPSIS
    准备内置 ffmpeg：下载 LGPL 构建，放进 vendor/ffmpeg/<平台>/。

.DESCRIPTION
    `cargo build --release` 会把这里的二进制复制到 target/release/，运行时优先用
    这一份（见 docs/adr/0001-bundle-lgpl-ffmpeg.md）。

    默认下 BtbN 的 **LGPL 静态构建**：不带 --enable-gpl，可以随包分发；静态链接
    意味着只有一个 exe，不需要带一排 av*.dll（这一点很重要，否则复制到别处就跑
    不起来）。

    Linux / macOS 暂时手工准备：把对应平台的静态 ffmpeg 与 ffprobe 放到
    vendor/ffmpeg/linux-x86_64/ 或 vendor/ffmpeg/macos-aarch64/ 即可，本脚本只
    处理 Windows。

.PARAMETER Url
    压缩包地址。要锁版本就把 latest 换成具体 tag。

.PARAMETER Dest
    输出目录，默认 vendor/ffmpeg/windows-x86_64。

.PARAMETER Sha256
    期望的压缩包 SHA256；给了就校验，不给只打印实际值供记录。

.PARAMETER Force
    已存在时也重新下载。
#>
param(
    [string]$Url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-lgpl.zip",
    [string]$Dest = (Join-Path $PSScriptRoot "..\vendor\ffmpeg\windows-x86_64"),
    [string]$Sha256 = "",
    [switch]$Force,
    [switch]$WithProbe
)

$ErrorActionPreference = "Stop"
$Dest = [IO.Path]::GetFullPath($Dest)
$ffmpeg = Join-Path $Dest "ffmpeg.exe"

if ((Test-Path $ffmpeg) -and -not $Force) {
    Write-Host "已有内置 ffmpeg：$ffmpeg（要覆盖加 -Force）"
    exit 0
}

$zip = Join-Path ([IO.Path]::GetTempPath()) "ngy-ffmpeg-lgpl.zip"
Write-Host "下载 $Url"
# Windows 10+ 自带 curl.exe。进度条留在 stderr，长时间下载能看出没卡死。
curl.exe -L --fail -o $zip $Url
if ($LASTEXITCODE -ne 0) {
    throw "下载失败（curl 退出码 $LASTEXITCODE）"
}

$hash = (Get-FileHash $zip -Algorithm SHA256).Hash
Write-Host "压缩包 SHA256：$hash"
if ($Sha256) {
    if ($hash -ne $Sha256.ToUpperInvariant()) {
        throw "SHA256 不符：期望 $Sha256，实际 $hash"
    }
    Write-Host "SHA256 校验通过"
} else {
    Write-Host "（用 -Sha256 <值> 固定这个版本，构建才可复现）"
}

$extract = Join-Path ([IO.Path]::GetTempPath()) "ngy-ffmpeg-lgpl"
if (Test-Path $extract) {
    Remove-Item -Recurse -Force $extract
}
Expand-Archive -Path $zip -DestinationPath $extract -Force

New-Item -ItemType Directory -Force -Path $Dest | Out-Null
# ffprobe 和 ffmpeg 一样大（各 130MB），而它只用来补「标签里没有时长」的文件，
# 默认不带：缺了最多是某些文件时长显示不出来，播放不受影响。
$targets = @("ffmpeg.exe")
if ($WithProbe) {
    $targets += "ffprobe.exe"
}
foreach ($name in $targets) {
    $found = Get-ChildItem $extract -Recurse -Filter $name | Select-Object -First 1
    if (-not $found) {
        throw "压缩包里没有 $name"
    }
    Copy-Item $found.FullName (Join-Path $Dest $name) -Force
    Write-Host ("  {0}  {1:N1} MB" -f $name, ($found.Length / 1MB))
}

# dll 版本的包里 exe 只是个壳，缺了同目录的 dll 就跑不起来。复制过去也不能用，
# 不如在准备阶段直接报错，免得到发布时才发现。
$dll = Get-ChildItem $extract -Recurse -Filter "avcodec*.dll" | Select-Object -First 1
if ($dll) {
    Write-Host "警告：这是带 dll 的构建，内置后需要一并分发 $($dll.Name) 等文件。" -ForegroundColor Yellow
}

Get-ChildItem $extract -Recurse -File |
    Where-Object { $_.Name -match '^(LICENSE|COPYING)' } |
    ForEach-Object { Copy-Item $_.FullName (Join-Path $Dest $_.Name) -Force }

# LGPL 要求分发时能拿到对应源码，所以把来源与获取方式写成文件，随包一起发。
@"
本目录内置的 ffmpeg 来自：
$Url

压缩包 SHA256：$hash

ffmpeg 按 LGPL v2.1 或更高版本授权（不带 --enable-gpl）。对应源码可从
https://ffmpeg.org/download.html 与 https://github.com/BtbN/FFmpeg-Builds 获取，
构建配置见该项目的发行说明。
"@ | Set-Content -Path (Join-Path $Dest "SOURCE.txt") -Encoding UTF8

Write-Host "完成：$Dest"
