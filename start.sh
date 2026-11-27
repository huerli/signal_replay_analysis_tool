#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
echo "Building signal-route-analyzer (Rust + Tauri v2, release)..."
cargo build --release -p signal-route-analyzer
exec ./target/release/signal-route-analyzer "$@"
