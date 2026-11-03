#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

# Keep this version aligned with the release workflow.
RUST_VERSION=1.99.0
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"

as_root() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    echo "需要管理员权限安装依赖，请以 root 运行，或先安装 sudo。" >&2
    exit 1
  fi
}

case "$(uname -s)" in
  Darwin)
    if ! xcode-select -p >/dev/null 2>&1; then
      echo '正在打开 Xcode Command Line Tools 安装窗口，完成后请重新运行本脚本。' >&2
      xcode-select --install
      exit 1
    fi
    ;;
  Linux)
    if command -v apt-get >/dev/null 2>&1 && command -v dpkg-query >/dev/null 2>&1; then
      packages=(build-essential pkg-config curl ca-certificates fonts-noto-cjk libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev)
      missing=()
      for package in "${packages[@]}"; do
        if [ "$(dpkg-query -W -f='${Status}' "$package" 2>/dev/null || true)" != 'install ok installed' ]; then
          missing+=("$package")
        fi
      done
      if [ "${#missing[@]}" -gt 0 ]; then
        echo "正在安装系统依赖：${missing[*]}"
        as_root apt-get update
        as_root apt-get install -y "${missing[@]}"
      fi
    else
      echo '当前 Linux 发行版不支持自动安装系统库，请先安装 C/C++ 编译器、pkg-config、curl 和 X11/Wayland/OpenGL 开发库。' >&2
    fi
    ;;
  *) echo '此脚本支持 Linux/macOS；Windows 请运行 start-rust.cmd。' >&2; exit 1 ;;
esac

if ! command -v rustup >/dev/null 2>&1; then
  if ! command -v curl >/dev/null 2>&1; then
    echo '缺少 curl，无法下载 Rust 安装程序，请先安装 curl。' >&2
    exit 1
  fi
  echo '正在安装 rustup 和 Rust 工具链……'
  installer=$(mktemp)
  trap 'rm -f "$installer"' EXIT
  curl --proto '=https' --tlsv1.2 --fail --show-error --location https://sh.rustup.rs -o "$installer"
  sh "$installer" -y --profile minimal --default-toolchain "$RUST_VERSION"
  rm -f "$installer"
  trap - EXIT
fi
# Idempotent: rustup reuses an installed toolchain without changing the user's default.
rustup toolchain install "$RUST_VERSION" --profile minimal
exec cargo "+$RUST_VERSION" run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer -- "$@"
