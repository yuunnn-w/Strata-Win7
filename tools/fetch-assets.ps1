# Download the pinned VC-LTL5 / YY-Thunks assets and verify their hashes.
#
# The hashes in assets/win7/assets.lock are intentionally "TBD" in the design
# draft; fill them before using this in CI.
param(
    [string]$Dest = "assets\win7"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$lock = Get-Content "assets\win7\assets.lock" -Raw

function Get-LockValue([string]$section, [string]$key) {
    $m = [regex]::Match($lock, "(?ms)^\[$section\](.*?)(?=^\[|\z)")
    if (-not $m.Success) { throw "section $section not found" }
    [regex]::Match($m.Groups[1].Value, "(?m)^$key\s*=\s*`"([^`"]*)`"").Groups[1].Value
}

$downloads = @(
    @{ Name = "vc-ltl"; Url = (Get-LockValue "vc_ltl" "url"); Sha = (Get-LockValue "vc_ltl" "sha256") },
    @{ Name = "yy-thunks"; Url = (Get-LockValue "yy_thunks" "url"); Sha = (Get-LockValue "yy_thunks" "sha256") }
)

New-Item -ItemType Directory -Path $Dest -Force | Out-Null
foreach ($d in $downloads) {
    $file = Join-Path $Dest ($d.Name + [IO.Path]::GetExtension($d.Url))
    if (-not (Test-Path $file)) {
        Write-Host "Downloading $($d.Url)"
        Invoke-WebRequest -Uri $d.Url -OutFile $file -UseBasicParsing
    }
    if ($d.Sha -and $d.Sha -ne "TBD") {
        $actual = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
        if ($actual -ne $d.Sha.ToLower()) { throw "SHA256 mismatch for $file" }
    } else {
        Write-Warning "SHA256 for $($d.Name) is not pinned; update assets.lock before release."
    }
}

Write-Host "Downloaded. Extract VC-LTL5 and YY-Thunks manually into assets/win7/ (see assets/win7/README.md)."
