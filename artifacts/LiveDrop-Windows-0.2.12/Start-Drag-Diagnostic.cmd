@echo off
setlocal
if not exist "%~dp0LiveDrop.exe" (
  echo Put this file beside LiveDrop.exe first.
  pause
  exit /b 1
)
start "" "%~dp0LiveDrop.exe" --drag-trace "%~dp0LiveDrop-drag-%RANDOM%-%RANDOM%.log"
