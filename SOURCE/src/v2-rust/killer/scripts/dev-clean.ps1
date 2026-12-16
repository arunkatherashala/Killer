# Developer helper (not part of the Killer runtime): report the size of Killer's own cargo
# target directory; run `cargo clean` only with -Clean. Honors CARGO_TARGET_DIR.
# Usage: scripts\dev-clean.ps1 [-Clean]
param([switch]$Clean)
$ErrorActionPreference = 'Stop'
$crate = Split-Path -Parent $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $crate 'target' }
if (-not (Test-Path $target)) { Write-Host "no target dir at $target"; exit 0 }
function SizeOf($p) { (Get-ChildItem -LiteralPath $p -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum }
Write-Host "target: $target"
Write-Host ("size:   {0:N1} GB" -f ((SizeOf $target) / 1GB))
Get-ChildItem -LiteralPath $target -Directory | ForEach-Object {
  Write-Host ("  {0,-10} {1:N1} GB" -f $_.Name, ((SizeOf $_.FullName) / 1GB))
}
if ($Clean) {
  Write-Host 'running cargo clean ...'
  Push-Location $crate
  try { cargo clean --target-dir $target } finally { Pop-Location }
  Write-Host 'done'
} else {
  Write-Host 'report only; pass -Clean to run cargo clean'
}
