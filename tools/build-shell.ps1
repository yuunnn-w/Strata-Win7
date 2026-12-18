# Build the Rust shell.
param(
    [switch]$Win7,
    [string]$Target = "x86_64-win7-windows-msvc",
    # A dated nightly with a complete rust-std: the rolling `nightly` is sometimes half-installed and fails build-std.
    [string]$Toolchain = "nightly-2026-12-17"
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
