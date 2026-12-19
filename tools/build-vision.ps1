# Build strata-vision (the mmproj image encoder) for Win7.
param(
    [string]$UpstreamDir = "vendor\strata",
    [string]$BuildDir = "build\vision",
    [string]$Configuration = "Release",
    # Fail instead of falling back to the modern CRT when assets/win7 is missing (CI passes this).
    [switch]$RequireWin7
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Import-VcVars {
    $candidates = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files (x86)\Microsoft Visual Studio\2019\Community\VC\Auxiliary\Build\vcvars64.bat"
    )
    $vcvars = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $vcvars) { throw "vcvars64.bat (VS2019) not found" }
    $lines = cmd /c "`"$vcvars`" && set"
    foreach ($line in $lines) {
        if ($line -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process') }
    }
}
Import-VcVars

$ninja = (Resolve-Path "tools\ninja.exe" -ErrorAction SilentlyContinue).Path
if (-not $ninja) {
    $found = Get-Command ninja -ErrorAction SilentlyContinue
    if ($found) { $ninja = $found.Source }
}
if (-not $ninja) { throw "ninja not found: put a standalone ninja.exe in tools\ or install ninja on PATH." }
$cmake = "C:\Program Files\CMake\bin\cmake.exe"
if (-not (Test-Path $cmake)) {
    $found = Get-Command cmake -ErrorAction SilentlyContinue
    if (-not $found) { throw "cmake not found (looked in C:\Program Files\CMake and on PATH)" }
    $cmake = $found.Source
}
$jobs = [Math]::Max(1, [Math]::Min(8, [Environment]::ProcessorCount))
$rc = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/rc.exe"
$mt = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/mt.exe"
if (-not (Test-Path $rc)) {
    $rc = (Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter rc.exe |
           Where-Object { $_.FullName -match '\x64\rc\.exe$' } | Select-Object -First 1).FullName -replace '\','/'
    $mt = $rc -replace 'rc\.exe$', 'mt.exe'
}

# VC-LTL5 + YY-Thunks, as build-engine.ps1 does: the vision reader ships in the same package.
$vcLtlDir = [IO.Path]::Combine($root, "assets", "win7", "vc-ltl", "x64")
$yyObj = [IO.Path]::Combine($root, "assets", "win7", "yy-thunks", "YY_Thunks_for_Win7.obj")
$win7Link = ""
if ((Test-Path $vcLtlDir) -and (Test-Path $yyObj)) {
    $win7Link = "/LIBPATH:`"$vcLtlDir`" /NODEFAULTLIB:kernel32.lib `"$yyObj`" kernel32.lib"
} elseif ($RequireWin7) {
    throw "assets/win7 is missing (run tools/fetch-assets.ps1); -RequireWin7 refuses to build a non-Win7 vision reader"
} else {
    Write-Warning "assets/win7 is missing; building the vision reader with the modern CRT"
}

& $cmake @(
    "-S", "$UpstreamDir/terminal/tools/vision",
    "-B", $BuildDir,
    "-G", "Ninja",
    "-DCMAKE_MAKE_PROGRAM=$ninja",
    "-DCMAKE_C_COMPILER=cl",
    "-DCMAKE_CXX_COMPILER=cl",
    "-DCMAKE_RC_COMPILER=$rc",
    "-DCMAKE_MT=$mt",
    "-DCMAKE_BUILD_TYPE=$Configuration",
    "-DSTRATA_PORTABLE=OFF",
    "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
    "-DCMAKE_EXE_LINKER_FLAGS=$win7Link"
)
if ($LASTEXITCODE -ne 0) { throw "vision configure failed" }

# The Win7 CRT assets are link-time inputs that CMake/Ninja does not track by content: a bumped
# VC-LTL5 / YY-Thunks would leave the old binary linked.  Drop the outputs when an asset is newer,
# so the build relinks against the pinned version.
function Repair-Win7Link([string[]]$Outputs, [string[]]$AssetPaths) {
    $newest = $null
    foreach ($a in $AssetPaths) {
        if (-not (Test-Path $a)) { continue }
        if (Test-Path $a -PathType Container) {
            foreach ($f in Get-ChildItem $a -Recurse -File) {
                if ($null -eq $newest -or $f.LastWriteTime -gt $newest) { $newest = $f.LastWriteTime }
            }
        } elseif ($null -eq $newest -or (Get-Item $a).LastWriteTime -gt $newest) {
            $newest = (Get-Item $a).LastWriteTime
        }
    }
    if ($null -eq $newest) { return }
    foreach ($out in $Outputs) {
        if (-not (Test-Path $out)) { continue }
        if ($newest -gt (Get-Item $out).LastWriteTime) {
            Write-Host "Win7 CRT asset is newer than $out; relinking"
            Remove-Item $out -Force
        }
    }
}

Repair-Win7Link @("$BuildDir\bin\strata-vision.exe") @($vcLtlDir, $yyObj)
& $cmake --build $BuildDir --target strata-vision -j $jobs
if ($LASTEXITCODE -ne 0) { throw "strata-vision build failed" }
Write-Host "OK: $BuildDir\bin\strata-vision.exe"
