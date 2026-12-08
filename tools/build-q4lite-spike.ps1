# Compile spike for the 0.2.0 engine (strata-q4-lite, Qwen4 .strata).  Not a release build.
param(
    [string]$UpstreamDir = "vendor\strata",
    [string]$BuildDir = "build\q4lite",
    [string]$Arch = "86"
)
$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$lines = cmd /c "`"C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat`" && set"
foreach ($line in $lines) { if ($line -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process') } }
$cuda = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4"
$env:CUDA_PATH = $cuda
$ninja = (Resolve-Path "tools\ninja.exe").Path
$compat = (Resolve-Path "$UpstreamDir\engine\include\strata\cuda\cuda11_compat.hpp").Path

& "C:\Program Files\CMake\bin\cmake.exe" @(
    "-S", "$UpstreamDir/engine/src/q4lite",
    "-B", $BuildDir,
    "-G", "Ninja",
    "-DCMAKE_MAKE_PROGRAM=$ninja",
    "-DCMAKE_C_COMPILER=cl",
    "-DCMAKE_CXX_COMPILER=cl",
    "-DCMAKE_BUILD_TYPE=Release",
    "-DCMAKE_CUDA_COMPILER=$cuda\bin\nvcc.exe",
    "-DCMAKE_CUDA_ARCHITECTURES=$Arch",
    "-DCMAKE_CUDA_STANDARD=17",
    "-DCMAKE_CUDA_FLAGS=--pre-include=$compat",
    "-DQ4LITE_WIN7_COMPAT=$compat",
    "-DQ4LITE_CUDA_ARCH=$Arch",
    "-DQ4LITE_VENDORED_ZSTD=ON",
    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
    "-DCMAKE_EXE_LINKER_FLAGS=$win7Link"
) 2>&1 | tail -20
if ($LASTEXITCODE -ne 0) { Write-Host "CONFIGURE FAILED"; exit 2 }
& "C:\Program Files\CMake\bin\cmake.exe" --build $BuildDir --target strata-q4-lite -j 8 2>&1 | tee build\q4lite-spike.log | tail -40
if ($LASTEXITCODE -ne 0) { Write-Host "BUILD FAILED (see build\q4lite-spike.log)"; exit 3 }
Write-Host "SPIKE OK"
