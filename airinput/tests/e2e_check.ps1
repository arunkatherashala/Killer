# End-to-end check without a camera: Killer air mouse + a fake tracker. It moves the real mouse pointer (never clicks).
#   .\tests\e2e_check.ps1 [-Killer <killer.exe>]
param([string]$Killer = (Join-Path $PSScriptRoot '..\..\..\asistand_ki\SOURCE\src\v2-rust\killer\target\release\killer.exe'))
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$python = Join-Path $root '.conda\python.exe'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class Dpi { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }'
[Dpi]::SetProcessDPIAware() | Out-Null   # so Cursor.Position is in the same real pixels as the air mouse
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds

$log = Join-Path $env:TEMP 'airmouse_e2e.txt'
$air = Start-Process $Killer -ArgumentList 'run', (Join-Path $root 'airmouse.killer') -PassThru -NoNewWindow -RedirectStandardOutput $log
try {
    Start-Sleep -Seconds 2
    $failed = $false
    foreach ($case in @(@(0.5, 0.465, 'centre'), @(0.82, 0.15, 'top-right (area corner)'), @(0.18, 0.78, 'bottom-left (area corner)'))) {
        & $python (Join-Path $PSScriptRoot 'fake_tracker.py') point $case[0] $case[1] 1.5
        $p = [System.Windows.Forms.Cursor]::Position
        $expectX = [math]::Round(($case[0] - 0.18) / 0.64 * ($screen.Width - 1))
        $expectY = [math]::Round(($case[1] - 0.15) / 0.63 * ($screen.Height - 1))
        $ok = ([math]::Abs($p.X - $expectX) -le 6) -and ([math]::Abs($p.Y - $expectY) -le 6)
        "{0,-28} cursor=({1},{2}) expected=({3},{4}) {5}" -f $case[2], $p.X, $p.Y, $expectX, $expectY, $(if ($ok) { 'ok' } else { 'FAIL' })
        if (-not $ok) { $failed = $true }
    }
    "waiting for the air mouse to notice the tracker is gone (20 s)..."
    $null = $air.WaitForExit(40000)
    if (-not $air.HasExited) { "FAIL: air mouse did not exit after the tracker stopped"; $failed = $true }
    else { "air mouse exited with code $($air.ExitCode)" }
    Get-Content $log
    if ($failed) { exit 1 }
}
finally {
    if (-not $air.HasExited) { $air.Kill() }
}
