# Assemble the Win7 release zip (weight-free; see docs/MODEL.txt for the model files to add).
param(
    [string]$EngineBuild = "build\engine",
    [string]$ShellExe = "shell\target\release\strata-server.exe",
    [string]$VisionExe = "build\vision\bin\strata-vision.exe",
    [string]$Out = "dist",
    [string]$CudaBin = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4\bin",
    # Model directory to take expert-profile.bin / draft_vocab.bin from (optional)
    [string]$MetadataDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Get-Content "VERSION" -Raw).Trim()
$stage = Join-Path $Out "strata-win7-$version-x64"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage -Force | Out-Null

# Programs and the CUDA runtime.
Copy-Item (Join-Path $EngineBuild "strata.exe") (Join-Path $stage "strata-engine.exe")
Copy-Item (Join-Path $EngineBuild "strata-device.exe") (Join-Path $stage "strata-device.exe")
Copy-Item $ShellExe (Join-Path $stage "strata-server.exe")
if (-not (Test-Path $VisionExe)) { throw "strata-vision.exe not found: $VisionExe (build it with tools/build-vision.ps1)" }
Copy-Item $VisionExe (Join-Path $stage "strata-vision.exe")
foreach ($dll in @("cudart64_110.dll", "cublas64_11.dll", "cublasLt64_11.dll")) {
    Copy-Item (Join-Path $CudaBin $dll) (Join-Path $stage $dll)
}

# Configuration, launchers, page and notes: the folder is meant to be moved as a whole.
New-Item -ItemType Directory -Path (Join-Path $stage "profiles") -Force | Out-Null
Copy-Item "profiles\strata-*.toml" (Join-Path $stage "profiles")
Copy-Item "strata.toml" $stage
Copy-Item "start*.bat" $stage
Copy-Item "web" $stage -Recurse
# UPSTREAM.md is the maintainer's provenance/merge log for the page, not part of the shipped UI.
Remove-Item (Join-Path $stage "web\UPSTREAM.md") -Force -ErrorAction SilentlyContinue
Copy-Item "LICENSE" $stage
Copy-Item "NOTICE" $stage
Copy-Item "VERSION" $stage
Copy-Item "docs\MODEL.txt" $stage
Copy-Item "docs\WIN7-README.txt" $stage
Copy-Item "docs\AGENT_GUIDE.md" $stage

# Weight-derived metadata that is not a model file. It comes from a model directory, so it is
# only copied when one is given; a run without it still produces a usable (weight-free) package.
if ($MetadataDir -and (Test-Path $MetadataDir)) {
    foreach ($f in @("expert-profile.bin", "draft_vocab.bin")) {
        $src = Join-Path $MetadataDir $f
        if (Test-Path $src) { Copy-Item $src $stage }
    }
}

# SHA256SUMS over everything staged except the manifest itself.
$files = Get-ChildItem $stage -File -Recurse | Where-Object { $_.Name -ne "SHA256SUMS" }
$lines = foreach ($f in $files) {
    $h = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.ToLower()
    $rel = $f.FullName.Substring((Resolve-Path $stage).Path.Length + 1).Replace('\', '/')
    "$h  ./$rel"
}
$lines | Set-Content (Join-Path $stage "SHA256SUMS") -Encoding ascii

$zip = Join-Path $Out "strata-win7-$version-x64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Write-Host "OK: $zip"
