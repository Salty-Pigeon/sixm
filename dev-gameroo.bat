@echo off
rem The GameRoo dev loop in one go: close the old build, build and install,
rem copy the resources, restart the local server, start the game and join it.
rem   dev-gameroo          everything
rem   dev-gameroo -Lua     resources only: no build, the game stays up
rem   dev-gameroo -NoGame  build and restart the server, no game
rem See tools\gameroo_dev.ps1 for all of them.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\gameroo_dev.ps1" %*
set CODE=%ERRORLEVEL%
rem Keep the window open when started by double-click.
echo %CMDCMDLINE% | find /i "%~0" >nul && pause
exit /b %CODE%
