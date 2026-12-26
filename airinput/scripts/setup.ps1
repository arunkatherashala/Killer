# One-time setup: creates the conda env (OpenCV + onnxruntime from conda-forge) and downloads the hand models.
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$conda = Join-Path $env:LOCALAPPDATA 'miniconda3\condabin\conda.bat'
if (-not (Test-Path $conda)) { $conda = (Get-Command conda -ErrorAction Stop).Source }
$env = Join-Path $root '.conda'
if (-not (Test-Path (Join-Path $env 'python.exe'))) {
    & $conda create -y -p $env --override-channels -c conda-forge python=3.12 opencv numpy onnxruntime
}
& (Join-Path $PSScriptRoot 'get_models.ps1')
Write-Host "ready: .\scripts\run.ps1"
