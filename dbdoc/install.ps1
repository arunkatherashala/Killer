<#
.SYNOPSIS
  Installs dbdoc for the current user (no admin rights needed) and puts `dbdoc` on PATH.

.DESCRIPTION
  Run it from an unpacked release (dbdoc-<version>-windows-x64) or from a source checkout:

    powershell -ExecutionPolicy Bypass -File install.ps1              install or reinstall
    powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall   remove it again

  Layout (default %LOCALAPPDATA%\dbdoc, change with -Dir):
    versions\<version>\   the dbdoc files and killer.exe of one version
    current               the active version (`dbdoc update` switches it, with a backup in `previous`)
    bin\dbdoc.cmd         the command on your user PATH

  Running it again is safe: the same version is replaced, PATH is only changed once. Your config,
  logs and snapshots in %USERPROFILE%\.dbdoc are never touched (not even by -Uninstall).
#>
[CmdletBinding()]
param(
  [string]$Dir = $(if ($env:DBDOC_INSTALL) { $env:DBDOC_INSTALL } else { Join-Path $env:LOCALAPPDATA 'dbdoc' }),
  [string]$Source = '',
  [switch]$Uninstall,
  [switch]$NoPath
)
$ErrorActionPreference = 'Stop'
if (-not $Source) { $Source = Split-Path -Parent $MyInvocation.MyCommand.Path }
$bin = Join-Path $Dir 'bin'

function Get-UserPath { [Environment]::GetEnvironmentVariable('Path', 'User') }

function Remove-FromUserPath([string]$entry) {
  $p = Get-UserPath
  if (-not $p) { return $false }
  $parts = $p.Split(';') | Where-Object { $_ -and ($_.TrimEnd('\') -ne $entry.TrimEnd('\')) }
  $new = ($parts -join ';')
  if ($new -ne $p) { [Environment]::SetEnvironmentVariable('Path', $new, 'User'); return $true }
  return $false
}

if ($Uninstall) {
  if (-not (Test-Path (Join-Path $Dir 'versions')) -or -not (Test-Path (Join-Path $Dir 'current'))) {
    Write-Host "dbdoc is not installed in $Dir (nothing to do)"
  } else {
    Remove-Item -Recurse -Force $Dir
    Write-Host "removed $Dir"
  }
  if (Remove-FromUserPath $bin) { Write-Host "removed $bin from your user PATH" }
  Write-Host "your config and logs in $(Join-Path $env:USERPROFILE '.dbdoc') were left alone"
  exit 0
}

if (-not (Test-Path (Join-Path $Source 'dbdoc.killer'))) { throw "no dbdoc.killer in $Source; run install.ps1 from the dbdoc folder" }
$m = Select-String -Path (Join-Path $Source 'lib\util.killer') -Pattern 'DBDOC_VERSION\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $m) { throw "cannot read DBDOC_VERSION from lib\util.killer" }
$version = $m.Matches[0].Groups[1].Value

$versions = Join-Path $Dir 'versions'
$target = Join-Path $versions $version
New-Item -ItemType Directory -Force $versions, $bin | Out-Null
$stage = "$target.installing"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($f in 'dbdoc.killer', 'dbdoc.cmd', 'README.md', 'LICENSE', 'killer.exe', 'KILLER-RUNTIME.txt') {
  $p = Join-Path $Source $f
  if (Test-Path $p) { Copy-Item $p $stage }
}
foreach ($d in 'lib', 'ui_app', 'examples') {
  $p = Join-Path $Source $d
  if (Test-Path $p) { Copy-Item -Recurse $p (Join-Path $stage $d) }
}
if (-not (Test-Path (Join-Path $stage 'killer.exe'))) {
  $k = $null
  if ($env:KILLER -and (Test-Path $env:KILLER)) { $k = $env:KILLER }
  if ($k) { Copy-Item $k (Join-Path $stage 'killer.exe'); Remove-Item (Join-Path $stage 'KILLER-RUNTIME.txt') -ErrorAction SilentlyContinue; Write-Host "bundled the Killer runtime from `$env:KILLER ($k)" }
  elseif (-not (Get-Command killer -ErrorAction SilentlyContinue)) {
    Write-Warning "no killer.exe found: put it in $target, on PATH, or set KILLER before running dbdoc"
  }
}
if (Test-Path $target) { Remove-Item -Recurse -Force $target }
Rename-Item $stage $target

$curFile = Join-Path $Dir 'current'
$old = $null
if (Test-Path $curFile) { $old = (Get-Content $curFile -TotalCount 1).Trim() }
if ($old -and $old -ne $version -and (Test-Path (Join-Path $versions $old))) {
  [IO.File]::WriteAllText((Join-Path $Dir 'previous'), "$old`n")
}
$tmp = "$curFile.tmp"
[IO.File]::WriteAllText($tmp, "$version`n")
Move-Item -Force $tmp $curFile

$shim = @'
@echo off
rem dbdoc shim (written by install.ps1): runs the version named in ..\current.
setlocal
for %%I in ("%~dp0..") do set "DBDOC_INSTALL=%%~fI"
set /p DBDOC_CUR=<"%~dp0..\current"
call "%~dp0..\versions\%DBDOC_CUR%\dbdoc.cmd" %*
exit /b %ERRORLEVEL%
'@
[IO.File]::WriteAllText((Join-Path $bin 'dbdoc.cmd'), $shim.Replace("`r`n", "`n").Replace("`n", "`r`n") + "`r`n")

if (-not $NoPath) {
  $p = Get-UserPath
  $has = $false
  if ($p) { foreach ($x in $p.Split(';')) { if ($x.TrimEnd('\') -eq $bin.TrimEnd('\')) { $has = $true } } }
  if (-not $has) {
    $new = if ($p) { "$p;$bin" } else { $bin }
    [Environment]::SetEnvironmentVariable('Path', $new, 'User')
    Write-Host "added $bin to your user PATH (open a new terminal to use it)"
  }
  if (-not (($env:Path.Split(';') | ForEach-Object { $_.TrimEnd('\') }) -contains $bin.TrimEnd('\'))) { $env:Path = "$env:Path;$bin" }
}
Write-Host "dbdoc $version installed in $target"
if ($old -and $old -ne $version) { Write-Host "  (was $old; it stays in versions\ as the backup)" }
Write-Host "  run: dbdoc version    uninstall: install.ps1 -Uninstall"
