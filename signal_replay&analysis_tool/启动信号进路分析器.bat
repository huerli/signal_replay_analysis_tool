@echo off
setlocal
cd /d "%~dp0"
python signal_route_gui.py
if errorlevel 1 pause
