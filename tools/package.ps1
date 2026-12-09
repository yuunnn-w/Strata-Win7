# Assemble the Win7 release zip.
param(
    [string]$EngineBuild = "build\engine",
    [string]$ShellExe = "shell\target\release\strata-server.exe",
    [string]$VisionExe = "build\vision\bin\strata-vision.exe",
    [string]$Out = "dist",
    [string]$CudaBin = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4\bin"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Get-Content "VERSION" -Raw).Trim()
$stage = Join-Path $Out "strata-win7-$version-x64"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage -Force | Out-Null

Copy-Item (Join-Path $EngineBuild "strata.exe") (Join-Path $stage "strata-engine.exe")
Copy-Item $ShellExe (Join-Path $stage "strata-server.exe")
if (-not (Test-Path $VisionExe)) { throw "strata-vision.exe not found: $VisionExe (build it with tools/build-vision.ps1)" }
Copy-Item $VisionExe (Join-Path $stage "strata-vision.exe")
foreach ($dll in @("cudart64_110.dll", "cublas64_11.dll", "cublasLt64_11.dll")) {
    Copy-Item (Join-Path $CudaBin $dll) (Join-Path $stage $dll)
}
Copy-Item "LICENSE" $stage
Copy-Item "NOTICE" $stage
Copy-Item "docs\WIN7-README.txt" $stage -ErrorAction SilentlyContinue
Copy-Item "examples\strata-model.example.json" $stage
Copy-Item "strata.toml" $stage
Copy-Item "start.bat" $stage
Copy-Item "web" $stage -Recurse

# SHA256SUMS
$files = Get-ChildItem $stage -File | Where-Object { $_.Name -ne "SHA256SUMS" }
$lines = foreach ($f in $files) {
    $h = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.ToLower()
    "$h  $($f.Name)"
}
$lines | Set-Content (Join-Path $stage "SHA256SUMS") -Encoding ascii

$zip = Join-Path $Out "strata-win7-$version-x64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Write-Host "OK: $zip"
