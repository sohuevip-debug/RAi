@echo off
setlocal
set "LOG=%TEMP%\Navifuse-startup.log"
del "%LOG%" >nul 2>nul
echo Starting Navifuse...
echo Startup log: "%LOG%"
start "" /wait "%~dp0navifuse.exe"
set "EXIT_CODE=%ERRORLEVEL%"
echo.
echo Navifuse exit code: %EXIT_CODE%
if exist "%LOG%" (
  echo.
  echo ===== Navifuse startup log =====
  type "%LOG%"
  echo ===== End of log =====
) else (
  echo No startup log was created.
)
echo.
pause
