@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem The old selector is accepted for existing shortcuts. Runtime presets,
rem title selection, F1 settings and the default Series S profile belong to play.
if not "%~2"=="" goto :usage
if not "%~1"=="" if /i not "%~1"=="pareto-residency" goto :usage
set "runner=%~dp0victory.exe"
if not exist "%runner%" set "runner=%~dp0target\release\victory.exe"
if not exist "%runner%" set "runner=%~dp0target\x86_64-pc-windows-msvc\release\victory.exe"
if not exist "%runner%" (
  echo No victory.exe beside this launcher or in the release build directory. 1>&2
  exit /b 2
)
"%runner%" play
exit /b %errorlevel%
:usage
echo Usage: Play-VIctory.cmd [pareto-residency] 1>&2
exit /b 2
