@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0run-probe.ps1"
if errorlevel 1 pause
