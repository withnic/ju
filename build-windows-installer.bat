@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build-windows.ps1" -Target installer %*
set "EXIT_CODE=%ERRORLEVEL%"
echo.
if "%EXIT_CODE%"=="0" (
    echo Done. Installer output is in "%~dp0dist\".
) else (
    echo Build failed with exit code %EXIT_CODE%.
)
if not "%JU_NO_PAUSE%"=="1" pause
exit /b %EXIT_CODE%
