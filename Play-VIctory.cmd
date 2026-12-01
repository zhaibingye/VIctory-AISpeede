@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem Keep this ASCII preamble; switch to UTF-8 before cmd reads an error message.
rem The optional legacy selector is accepted for existing shortcuts.
if not "%~2"=="" goto :usage
if not "%~1"=="" if /i not "%~1"=="pareto-residency" goto :usage
set "runner=%~dp0victory.exe"
if not exist "%runner%" set "runner=%~dp0target\release\victory.exe"
if not exist "%runner%" set "runner=%~dp0target\x86_64-pc-windows-msvc\release\victory.exe"
if not exist "%runner%" goto :missing
"%runner%" play
set "rc=%errorlevel%"
if "%rc%"=="0" exit /b 0
call :utf8
echo VIctory 未能正常运行。启动器："%runner%"，退出码：%rc%。请查看上方错误和本次启动日志。 1>&2
goto :done

:missing
set "rc=2"
call :utf8
echo 找不到 victory.exe。请完整解压发布包，并将此脚本放在 victory.exe 旁。 1>&2
echo 已检查："%~dp0victory.exe"、"%~dp0target\release\victory.exe"、"%runner%"。 1>&2
goto :done

:usage
set "rc=2"
call :utf8
echo 用法：Play-VIctory.cmd [pareto-residency]。如需指定游戏路径，请使用 victory.exe play "游戏入口路径"。 1>&2
goto :done

:utf8
set "oldcp="
for /f "tokens=2 delims=:" %%P in ('chcp') do set "oldcp=%%P"
chcp 65001 >nul
exit /b

:done
rem Keep a failed double-click visible, without waiting on redirected input.
set "hold="
"%SystemRoot%\System32\timeout.exe" /t 0 /nobreak >nul 2>&1 && set "hold=1"
if defined hold echo 按任意键关闭此窗口。 1>&2
if defined oldcp chcp %oldcp% >nul
if defined hold pause >nul
exit /b %rc%
