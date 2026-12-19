# Download, verify and extract the pinned Win7 CRT assets (VC-LTL5 + YY-Thunks).
#
# Reads assets/win7/assets.lock (URL + SHA256 per archive), downloads into a local cache under
# build/, verifies the archive hash and extracts only the files the build needs:
#
#   assets/win7/vc-ltl/x64/{libucrt,libvcruntime,ucrt,vcruntime}.lib
#   assets/win7/yy-thunks/YY_Thunks_for_Win7.obj
#   assets/win7/yy-thunks/YY.Depends.Analyzer.exe   (+ Config/ for /Target:6.1.7600)
#
# Idempotent: files that are already there are left alone unless -Force is given.
param(
    [string]$Dest = "assets\win7",
    [switch]$Force,
    [string]$Proxy = $env:HTTPS_PROXY
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$lockPath = Join-Path $Dest "assets.lock"
if (-not (Test-Path $lockPath)) { throw "missing $lockPath" }
$lock = Get-Content $lockPath -Raw

function Get-LockValue([string]$Section, [string]$Key) {
    $m = [regex]::Match($lock, "(?ms)^\[$Section\](.*?)(?=^\[|\z)")
    if (-not $m.Success) { throw "section $Section not found in assets.lock" }
    $v = [regex]::Match($m.Groups[1].Value, "(?m)^$Key\s*=\s*`"([^`"]*)`"").Groups[1].Value
    if (-not $v) { throw "key $Key not found in [$Section]" }
    return $v
}

function Get-Archive([string]$Url, [string]$Sha) {
    $cache = Join-Path "build" "assets-cache"
    New-Item -ItemType Directory -Path $cache -Force | Out-Null
    $file = Join-Path $cache ([IO.Path]::GetFileName(([Uri]$Url).AbsolutePath))
    $ok = $false
    if (Test-Path $file) {
        $have = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
        if ($have -eq $Sha.ToLower()) { $ok = $true }
        else { Remove-Item $file -Force }
    }
    if (-not $ok) {
        Write-Host "Downloading $Url"
        if ($Proxy) { Invoke-WebRequest -Uri $Url -OutFile $file -UseBasicParsing -Proxy $Proxy }
        else { Invoke-WebRequest -Uri $Url -OutFile $file -UseBasicParsing }
        $have = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
        if ($have -ne $Sha.ToLower()) {
            Remove-Item $file -Force
            throw "SHA256 mismatch for $file`: expected $Sha, got $have"
        }
    }
    return $file
}

# 7z first (fast, handles both formats), then tar (Windows 10+ bsdtar reads 7z and zip),
# then Expand-Archive for zip.
function Expand-To([string]$Archive, [string]$OutDir) {
    if (Test-Path $OutDir) { Remove-Item $OutDir -Recurse -Force }
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    $sevenZip = @("C:\Program Files\7-Zip\7z.exe", "C:\Program Files (x86)\7-Zip\7z.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($sevenZip) {
        & $sevenZip x $Archive "-o$OutDir" -y | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7z failed on $Archive" }
        return
    }
    if (Get-Command tar -ErrorAction SilentlyContinue) {
        & tar -xf $Archive -C $OutDir
        if ($LASTEXITCODE -eq 0) { return }
    }
    if ($Archive -match '\.zip$') {
        Expand-Archive -Path $Archive -DestinationPath $OutDir -Force
        return
    }
    throw "cannot extract $Archive : install 7-Zip or use a Windows build with tar.exe"
}

$vcLtlOut = Join-Path $Dest "vc-ltl\x64"
$yyOut = Join-Path $Dest "yy-thunks"
$needVc = $Force -or -not (Test-Path (Join-Path $vcLtlOut "ucrt.lib"))
$needYy = $Force -or -not (Test-Path (Join-Path $yyOut "YY_Thunks_for_Win7.obj")) `
    -or -not (Test-Path (Join-Path $yyOut "YY.Depends.Analyzer.exe")) `
    -or -not (Test-Path (Join-Path $yyOut "Config\x64\6.1.7600.txt"))

if (-not $needVc -and -not $needYy) {
    Write-Host "assets already present under $Dest"
    exit 0
}

if ($needVc) {
    $url = Get-LockValue "vc_ltl" "url"
    $sha = Get-LockValue "vc_ltl" "sha256"
    $ver = Get-LockValue "vc_ltl" "version"
    $archive = Get-Archive $url $sha
    $tmp = Join-Path "build" "assets-extract\vc-ltl"
    Expand-To $archive $tmp
    $libs = Join-Path $tmp "TargetPlatform\6.0.6000.0\lib\x64"
    if (-not (Test-Path $libs)) { throw "VC-LTL archive layout changed: $libs not found" }
    New-Item -ItemType Directory -Path $vcLtlOut -Force | Out-Null
    foreach ($f in @("libucrt.lib", "libvcruntime.lib", "ucrt.lib", "vcruntime.lib")) {
        Copy-Item (Join-Path $libs $f) (Join-Path $vcLtlOut $f) -Force
    }
    Write-Host "VC-LTL $ver -> $vcLtlOut"
}

if ($needYy) {
    $url = Get-LockValue "yy_thunks" "url"
    $sha = Get-LockValue "yy_thunks" "sha256"
    $ver = Get-LockValue "yy_thunks" "version"
    $archive = Get-Archive $url $sha
    $tmp = Join-Path "build" "assets-extract\yy-thunks"
    Expand-To $archive $tmp
    New-Item -ItemType Directory -Path $yyOut -Force | Out-Null
    $obj = Join-Path $tmp "objs\x64\YY_Thunks_for_Win7.obj"
    if (-not (Test-Path $obj)) { throw "YY-Thunks archive layout changed: $obj not found" }
    Copy-Item $obj (Join-Path $yyOut "YY_Thunks_for_Win7.obj") -Force
    $analyzer = Join-Path $tmp "YY.Depends.Analyzer.exe"
    if (Test-Path $analyzer) { Copy-Item $analyzer (Join-Path $yyOut "YY.Depends.Analyzer.exe") -Force }

    $url = Get-LockValue "yy_depends" "url"
    $sha = Get-LockValue "yy_depends" "sha256"
    $archive = Get-Archive $url $sha
    $tmp = Join-Path "build" "assets-extract\yy-depends"
    Expand-To $archive $tmp
    if (Test-Path (Join-Path $tmp "Config")) {
        if (Test-Path (Join-Path $yyOut "Config")) { Remove-Item (Join-Path $yyOut "Config") -Recurse -Force }
        Copy-Item (Join-Path $tmp "Config") (Join-Path $yyOut "Config") -Recurse -Force
    }
    Write-Host "YY-Thunks $ver -> $yyOut"
}

Remove-Item (Join-Path "build" "assets-extract") -Recurse -Force -ErrorAction SilentlyContinue
Write-Host "Win7 assets ready under $Dest"
