# Build the Rust shell.
param(
    [switch]$Win7,
    [string]$Target = "x86_64-win7-windows-msvc"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$shell = Join-Path $root "shell"
Push-Location $shell
try {
    if ($Win7) {
        & rustup toolchain install nightly
        & rustup component add rust-src --toolchain nightly
        $env:STRATA_WIN7_LTL = "1"
        & cargo +nightly build --release -Z build-std=std,panic_abort --target $Target --locked
    } else {
        & cargo build --release --locked
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
}
