@echo off
cd /d "%~dp0"
cargo build --release -p signal-route-analyzer || exit /b 1
start "" "%~dp0target\release\signal-route-analyzer.exe" %*
