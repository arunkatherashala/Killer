@echo off
rem dbdoc launcher: runs dbdoc.killer with the Killer runtime: %KILLER% if set, else killer.exe next to this file, else killer on PATH.
setlocal
if defined KILLER (set "K=%KILLER%") else if exist "%~dp0killer.exe" (set "K=%~dp0killer.exe") else (set "K=killer")
set "DBDOC_ROOT=%~dp0"
"%K%" run "%~dp0dbdoc.killer" %*
exit /b %ERRORLEVEL%
