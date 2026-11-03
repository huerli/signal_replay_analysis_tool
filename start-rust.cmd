@echo off
cd /d "%~dp0"
where cargo >nul 2>nul
if errorlevel 1 (
  echo Rust 1.99 or newer is required. Install from https://rustup.rs
  exit /b 1
)
cargo run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer -- %*
