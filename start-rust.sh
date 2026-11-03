#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
if ! command -v cargo >/dev/null 2>&1; then
  echo '需要 Rust 1.99 或更新版本，请先通过 https://rustup.rs 安装。' >&2
  exit 1
fi
exec cargo run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer -- "$@"
