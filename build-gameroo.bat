@echo off
rem Builds and installs a GameRoo test release: double-click, or run with
rem options, e.g.  build-gameroo -Server "C:\path\to\server\resources"
rem (remembered after the first time) or  build-gameroo -SkipBuild
rem See tools\gameroo_test_release.ps1 for all of them.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\gameroo_test_release.ps1" -Install %*
set CODE=%ERRORLEVEL%
rem Keep the window open when started by double-click.
echo %CMDCMDLINE% | find /i "%~0" >nul && pause
exit /b %CODE%
