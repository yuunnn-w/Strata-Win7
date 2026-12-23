# Build the patched Strata engine for Win7 / CUDA 11.4 / sm_75 + sm_80 + sm_86.
#
# Usage:
#   .\tools\build-engine.ps1 -Configuration Release
#   .\tools\build-engine.ps1 -Configuration Release -UpstreamDir vendor\strata -BuildDir build\engine
#
# The script expects a VS2019 x64 environment (vcvars64.bat) and CUDA 11.4.2.
param(
    [string]$Configuration = "Release",
    [string]$UpstreamDir = "vendor\strata",
    [string]$BuildDir = "build\engine",
    [string]$Arch = "75-real;80-real;86-real;86-virtual",
    [string]$Geometry = "q4_lite",
    [switch]$SkipPatch,
    # Fail instead of falling back to the modern CRT when assets/win7 is missing (CI passes this).
    [switch]$RequireWin7,
    [string]$Proxy = $env:HTTPS_PROXY
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Import-VcVars {
    $candidates = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files (x86)\Microsoft Visual Studio\2019\Community\VC\Auxiliary\Build\vcvars64.bat",
        "C:\Program Files\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
    )
    $vcvars = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $vcvars) { throw "vcvars64.bat (VS2019) not found" }
    # Do not redirect vcvars output to nul: it breaks environment initialization.
    $lines = cmd /c "`"$vcvars`" && set"
    foreach ($line in $lines) {
        if ($line -match '^([^=]+)=(.*)$') {
            [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process')
        }
    }
}

Import-VcVars

$cuda = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4"
if (-not (Test-Path $cuda)) { throw "CUDA 11.4 not found at $cuda" }
$env:CUDA_PATH = $cuda
$env:CUDA_PATH_V11_4 = $cuda
$env:PATH = "$cuda\bin;" + $env:PATH

# --- upstream checkout -------------------------------------------------------
$lockText = Get-Content "UPSTREAM.lock" -Raw
$repo = [regex]::Match($lockText, 'repo\s*=\s*"([^"]+)"').Groups[1].Value
$commit = [regex]::Match($lockText, 'commit\s*=\s*"([^"]+)"').Groups[1].Value
if (-not (Test-Path "$UpstreamDir\.git")) {
    Write-Host "Cloning $repo -> $UpstreamDir"
    git clone $repo $UpstreamDir
}
# Optional proxy for GitHub (the build machine's LAN proxy).  Unset: git uses its own configuration.
if ($Proxy) {
    $env:HTTPS_PROXY = $Proxy
    $env:HTTP_PROXY = $Proxy
}
git -C $UpstreamDir fetch --tags --quiet
if ($LASTEXITCODE -ne 0) {
    # Offline builds are legitimate once the clone has the locked commit; CI has the network.
    Write-Warning "git fetch failed (offline?); using the existing clone at $commit"
}
git -C $UpstreamDir reset --hard $commit
if ($LASTEXITCODE -ne 0) { throw "git reset --hard $commit failed in $UpstreamDir (commit missing locally?)" }
git -C $UpstreamDir clean -fdx -q
if ($LASTEXITCODE -ne 0) { throw "git clean -fdx failed in $UpstreamDir" }

if (-not $SkipPatch) {
    $series = Get-Content "patches\series" | Where-Object { $_.Trim() -ne "" }
    foreach ($p in $series) {
        # Absolute: git -C resolves a relative patch path against the upstream tree, not this root.
        $patch = (Resolve-Path (Join-Path "patches" $p.Trim())).Path
        Write-Host "Applying $patch"
        # Strict first: a clean checkout must take the patch without fuzz.  --3way only as a diagnostic
        # fallback after an upstream bump (its blob hashes ignore core.autocrlf, so it fails on a CRLF tree).
        git -C $UpstreamDir apply $patch
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "strict apply failed for $p; retrying with --3way"
            git -C $UpstreamDir apply --3way $patch
            if ($LASTEXITCODE -ne 0) { throw "Patch failed: $patch" }
        }
    }
}

# --- Win7 CRT / thunks -------------------------------------------------------
# VC-LTL5 replaces the UCRT/vcruntime import libraries; YY-Thunks supplies the
# Windows 8+ APIs the CRT calls.  Assets are local (assets.lock); when they are
# absent the build stays a modern-CRT build and the Win7 audit will say so.
$win7Link = ""
$vcLtlDir = [IO.Path]::Combine($root, "assets", "win7", "vc-ltl", "x64")
$yyObj = [IO.Path]::Combine($root, "assets", "win7", "yy-thunks", "YY_Thunks_for_Win7.obj")
if ((Test-Path $vcLtlDir) -and (Test-Path $yyObj)) {
    $win7Link = "/LIBPATH:`"$vcLtlDir`" /NODEFAULTLIB:kernel32.lib `"$yyObj`" kernel32.lib"
    Write-Host "Win7 CRT: VC-LTL5 + YY-Thunks"
} elseif ($RequireWin7) {
    throw "assets/win7 is missing (run tools/fetch-assets.ps1); -RequireWin7 refuses to build a non-Win7 engine"
} else {
    Write-Warning "assets/win7 is missing; building with the modern CRT (not a Win7 release)"
}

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

# --- configure ---------------------------------------------------------------
$compat = (Resolve-Path "$UpstreamDir\engine\include\strata\cuda\cuda11_compat.hpp").Path -replace '\\','/'
$ninja = (Resolve-Path "tools\ninja.exe" -ErrorAction SilentlyContinue).Path
if (-not $ninja) {
    # CI runners carry ninja on PATH; a local checkout keeps a standalone copy in tools\ (not next to w64devkit).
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
$jobs = [Math]::Max(1, [Math]::Min(12, [Environment]::ProcessorCount))
$rc = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/rc.exe"
$mt = "C:/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/mt.exe"
if (-not (Test-Path $rc)) {
    $rc = (Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter rc.exe |
           Where-Object { $_.FullName -match '\\x64\\rc\.exe$' } | Select-Object -First 1).FullName -replace '\\','/'
    $mt = $rc -replace 'rc\.exe$', 'mt.exe'
}

& $cmake @(
    "-S", "$UpstreamDir\engine",
    "-B", $BuildDir,
    "-G", "Ninja",
    "-DCMAKE_MAKE_PROGRAM=$ninja",
    "-DCMAKE_C_COMPILER=cl",
    "-DCMAKE_CXX_COMPILER=cl",
    "-DCMAKE_RC_COMPILER=$rc",
    "-DCMAKE_MT=$mt",
    "-DCMAKE_BUILD_TYPE=$Configuration",
    "-DCMAKE_CUDA_COMPILER=$cuda\bin\nvcc.exe",
    "-DCUDAToolkit_ROOT=$cuda",
    "-DCMAKE_CUDA_ARCHITECTURES=$Arch",
    "-DCMAKE_CUDA_STANDARD=17",
    "-DCMAKE_CUDA_FLAGS=--pre-include=$compat",
    "-DSTRATA_GEOMETRY=$Geometry",
    "-DSTRATA_ENABLE_CUDA=ON",
    "-DSTRATA_BUILD_TESTS=OFF",
    "-DSTRATA_NATIVE_EXPERTS=ON",
    "-DSTRATA_PORTABLE=ON",
    # Every engine family and backend that is not the Qwen4-35B-A3B CUDA engine is named off here.
    # Upstream adds a new family per release and sometimes moves a default; a build that only names the
    # ones that existed at pin time silently starts compiling the newest one into our CUDA 11.4 binary.
    "-DSTRATA_BUILD_INKLING=OFF",
    "-DSTRATA_BUILD_INKLING2=OFF",
    "-DSTRATA_BUILD_HY4_FLASH=OFF",
    "-DSTRATA_BUILD_HY4=OFF",
    "-DSTRATA_BUILD_LING32=OFF",
    "-DSTRATA_BUILD_SPLIT=OFF",
    "-DSTRATA_BUILD_NEMOCHONK=OFF",
    "-DSTRATA_BUILD_NEMOCHONK_PACK=OFF",
    "-DSTRATA_ENABLE_HIP=OFF",
    "-DSTRATA_ENABLE_SYCL=OFF",
    "-DSTRATA_HIP_GFX906=OFF",
    "-DSTRATA_BW_Q4_BUILD=OFF",
    "-DSTRATA_CPU_OPT_ZNVER3=OFF",
    "-DSTRATA_CUDA_IQ_CUR_SLOT=OFF",
    # v0.2.37 added provider dispatch: ON is upstream's default and it is runtime-off; pinned so a flip is deliberate.
    "-DSTRATA_ENABLE_MOE_PROVIDER=ON",
    "-DSTRATA_BUILD_GLIMMER=OFF",
    "-DSTRATA_BUILD_MUSE_GLIMMER=OFF",
    "-DSTRATA_BUILD_DSV41=OFF",
    "-DCMAKE_EXE_LINKER_FLAGS=$win7Link"
)
if ($LASTEXITCODE -ne 0) { throw "CMake configure failed" }

Repair-Win7Link @("$BuildDir\strata.exe", "$BuildDir\strata-device.exe") @($vcLtlDir, $yyObj)
& $cmake --build $BuildDir --target strata -j $jobs
if ($LASTEXITCODE -ne 0) { throw "Engine build failed" }
& $cmake --build $BuildDir --target strata-device -j $jobs
if ($LASTEXITCODE -ne 0) { throw "strata-device build failed" }

# Check the fatbin, not just the CMake cache: every requested native architecture must have a
# cubin, and every virtual (or plain numeric) architecture must have PTX in the delivered exe.
$cuobjdump = "$cuda\bin\cuobjdump.exe"
if (-not (Test-Path $cuobjdump)) {
    throw "cuobjdump.exe not found at $cuobjdump (the CUDA 'cuobjdump' component has to be installed beside nvcc)"
}
$elf = (& $cuobjdump --list-elf "$BuildDir\strata.exe" | Out-String)
$ptx = (& $cuobjdump --list-ptx "$BuildDir\strata.exe" | Out-String)
if ($LASTEXITCODE -ne 0) { throw "cuobjdump could not inspect $BuildDir\strata.exe" }
foreach ($item in ($Arch -split ';')) {
    if ($item -notmatch '^(\d+)(-real|-virtual)?$') { continue }
    $sm = "sm_$($matches[1])"
    $kind = $matches[2]
    if ($kind -ne '-virtual' -and $elf -notmatch [regex]::Escape($sm)) {
        throw "Missing $sm cubin in $BuildDir\strata.exe"
    }
    if ($kind -ne '-real' -and $ptx -notmatch [regex]::Escape($sm)) {
        throw "Missing $sm PTX in $BuildDir\strata.exe"
    }
}
Write-Host "CUDA fatbin verified: $Arch"
Write-Host "OK: $BuildDir\strata.exe"
