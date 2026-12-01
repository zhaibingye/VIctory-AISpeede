@echo off
setlocal
rem The PowerShell script owns path selection, localized output and offline checks.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\get-nvidia-sdks.ps1" %*
set "result=%errorlevel%"
if "%~1"=="" pause
exit /b %result%
