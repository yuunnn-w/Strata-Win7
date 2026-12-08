# Run an engine executable with CUDA 11.4 on PATH.
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string[]]$Args = @()
)
$ErrorActionPreference = "Stop"
$cuda = "C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v11.4"
$env:PATH = "$cuda\bin;" + $env:PATH
& $Exe @Args
exit $LASTEXITCODE
