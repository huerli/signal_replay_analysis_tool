#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
echo "Building signal-route-analyzer (Rust + Tauri v2, release-fast)..."
cargo build --profile release-fast -p signal-route-analyzer
exec ./target/release-fast/signal-route-analyzer "$@"
