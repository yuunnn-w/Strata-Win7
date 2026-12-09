# Build the Rust shell.
param(
    [switch]$Win7,
    [string]$Target = "x86_64-win7-windows-msvc",
    # A nightly with a complete rust-std; a latest nightly can be half-installed and fail build-std.
    [string]$Toolchain = "nightly-2026-11-28"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$shell = Join-Path $root "shell"
Push-Location $shell
try {
    if ($Win7) {
        & rustup toolchain install $Toolchain --profile minimal --component rust-src
        $env:STRATA_WIN7_LTL = "1"
        & cargo +$Toolchain build --release -Z build-std=std,panic_abort --target $Target --locked
    } else {
        & cargo build --release --locked
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}
