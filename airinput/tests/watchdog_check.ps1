# Regression test for the stuck button: the tracker goes silent while the air mouse holds the left button down.
# Uses a throwaway test window as the click target, so nothing else on the desktop is ever clicked.
#   powershell -ExecutionPolicy Bypass -File .\tests\watchdog_check.ps1 [-Killer <killer.exe>]
param([string]$Killer = (Join-Path $PSScriptRoot '..\..\..\asistand_ki\SOURCE\src\v2-rust\killer\target\release\killer.exe'))
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$python = Join-Path $root '.conda\python.exe'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class Win { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int k); }
'@
[Win]::SetProcessDPIAware() | Out-Null
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds

$form = New-Object System.Windows.Forms.Form
$form.TopMost = $true; $form.StartPosition = 'Manual'; $form.Left = 600; $form.Top = 500; $form.Width = 400; $form.Height = 300
$state = @{ down = 0; up = 0 }
$form.Add_MouseDown({ $state.down++ }); $form.Add_MouseUp({ $state.up++ })
$form.Show(); [System.Windows.Forms.Application]::DoEvents()

# the frame position that maps onto the middle of the form (the core's active area is x 0.18..0.82, y 0.15..0.78)
$cx = $form.Left + $form.Width / 2; $cy = $form.Top + $form.Height / 2
$fx = 0.18 + $cx / ($screen.Width - 1) * 0.64; $fy = 0.15 + $cy / ($screen.Height - 1) * 0.63

$air = Start-Process $Killer -ArgumentList 'run', (Join-Path $root 'airmouse.killer') -PassThru -WindowStyle Hidden
try {
    Start-Sleep -Seconds 2
    # point for 1 s, pinch for 0.6 s (a press), then total silence
    $fake = Start-Process $python -ArgumentList (Join-Path $PSScriptRoot 'fake_tracker.py'), 'pinch', $fx, $fy, 0.6 -PassThru -WindowStyle Hidden
    $null = $fake.WaitForExit(15000)
    $deadline = [DateTime]::Now.AddSeconds(1.0)
    while ([DateTime]::Now -lt $deadline) { [System.Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 20 }
    $held = ([Win]::GetAsyncKeyState(1) -band 0x8000) -ne 0
    "form saw mouse down x$($state.down), up x$($state.up); button still held 1 s after the tracker went silent: $held"
    if ($state.down -lt 1) { "FAIL: the press never reached the test window"; exit 1 }
    if ($held -or $state.up -lt 1) { "FAIL: the button was left down"; exit 1 }
    "ok: released by the watchdog"
}
finally {
    if (-not $air.HasExited) { $air.Kill() }
    $form.Close()
}
