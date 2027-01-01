@echo off
rem dbdoc launcher: runs dbdoc.killer with the Killer runtime (set KILLER to a killer.exe path, or put killer on PATH).
setlocal
if defined KILLER (set "K=%KILLER%") else (set "K=killer")
set "DBDOC_ROOT=%~dp0"
"%K%" run "%~dp0dbdoc.killer" %*
exit /b %ERRORLEVEL%
