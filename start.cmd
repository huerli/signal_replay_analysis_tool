@echo off
cd /d "%~dp0"
cargo build --profile release-fast -p signal-route-analyzer || exit /b 1
start "" "%~dp0target\release-fast\signal-route-analyzer.exe" %*
