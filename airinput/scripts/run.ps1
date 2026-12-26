# Starts the hand tracker and the Killer air mouse together; stops the tracker when the air mouse exits.
#   .\scripts\run.ps1 [-Killer <path to killer.exe>] [-Camera 0] [-Hands 2] [-Seconds 60] [-Log session.jsonl] [-NoPreview]
#   (if scripts are blocked: powershell -ExecutionPolicy Bypass -File .\scripts\run.ps1)
param(
    [string]$Killer = (Join-Path $PSScriptRoot '..\..\..\asistand_ki\SOURCE\src\v2-rust\killer\target\release\killer.exe'),
    [int]$Camera = 0,
    [int]$Hands = 2,
    [int]$Seconds = 0,
    [string]$Log = '',
    [switch]$NoPreview
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$python = Join-Path $root '.conda\python.exe'
if (-not (Test-Path $python)) { throw "conda env missing: run scripts\setup.ps1" }
if (-not (Test-Path $Killer)) { throw "killer.exe not found at $Killer (pass -Killer)" }
if (-not (Test-Path (Join-Path $root 'models\palm_detection_mediapipe_2023feb.onnx'))) { & (Join-Path $PSScriptRoot 'get_models.ps1') }

$trackerArgs = @('-u', (Join-Path $root 'tracker\tracker.py'), '--camera', $Camera, '--max-hands', $Hands)
if ($NoPreview) { $trackerArgs += '--no-preview' }
if ($Seconds -gt 0) { $trackerArgs += @('--seconds', $Seconds) }
$trackerLog = Join-Path $root 'logs\tracker.txt'
New-Item -ItemType Directory -Force (Split-Path $trackerLog) | Out-Null
$tracker = Start-Process $python -ArgumentList $trackerArgs -PassThru -WindowStyle Normal `
    -RedirectStandardOutput $trackerLog -RedirectStandardError (Join-Path $root 'logs\tracker_err.txt')
try {
    Start-Sleep -Seconds 2
    if ($Log) { $env:AIRMOUSE_LOG = $Log }
    & $Killer run (Join-Path $root 'airmouse.killer') 2>&1 | Tee-Object -FilePath (Join-Path $root 'logs\airmouse.txt')
}
finally {
    if (-not $tracker.HasExited) { $tracker.Kill() }
}
