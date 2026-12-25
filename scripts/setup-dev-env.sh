#!/usr/bin/env bash
# Standard idempotent development, cross-arch (aarch64 NEON/SVE), conformance (tshark),
# and performance-analysis environment setup for `vasn`.
#
# Used automatically by `.agents/environment.json` in cloud Linux sandboxes and
# runnable directly on local Ubuntu/Debian Linux or Windows WSL2 (Ubuntu/Debian).
#
# Usage:
#   bash scripts/setup-dev-env.sh                 # Core + aarch64 QEMU + tshark + LLVM + valgrind
#   bash scripts/setup-dev-env.sh --with-desktop  # Also install Linux Tauri v2 desktop dependencies
set -euo pipefail

WITH_DESKTOP=0

usage() {
  cat <<'EOF'
Usage: bash scripts/setup-dev-env.sh [OPTIONS]

Options:
  --with-desktop   Also install Linux Tauri v2 system libraries (for vasn-desktop)
  -h, --help       Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --with-desktop)
      WITH_DESKTOP=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "[setup-dev-env] ERROR: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

OS="$(uname -s)"
IS_WSL=0
if [[ "$OS" == "Linux" ]] && grep -qiE 'microsoft|wsl' /proc/version 2>/dev/null; then
  IS_WSL=1
fi

log() {
  echo "[setup-dev-env] $*"
}

is_dpkg_installed() {
  local pkg="$1"
  dpkg-query -W -f='${Status}\n' "$pkg" 2>/dev/null | grep -qx 'install ok installed'
}

install_linux_apt_packages() {
  local -a pkgs=(
    qemu-user
    gcc-aarch64-linux-gnu
    binutils-aarch64-linux-gnu
    libc6-arm64-cross
    libc6-dev-arm64-cross
    tshark
    llvm
    valgrind
  )

  if [[ "$WITH_DESKTOP" -eq 1 ]]; then
    pkgs+=(
      libwebkit2gtk-4.1-dev
      libappindicator3-dev
      librsvg2-dev
      patchelf
      libssl-dev
      libgtk-3-dev
    )
  fi

  local -a missing=()
  local pkg
  for pkg in "${pkgs[@]}"; do
    if ! is_dpkg_installed "$pkg"; then
      missing+=("$pkg")
    fi
  done

  if [[ "${#missing[@]}" -eq 0 ]]; then
    log "All required apt packages are already installed."
    return 0
  fi

  local -a sudo_cmd=()
  if [[ "$(id -u)" -ne 0 ]]; then
    if command -v sudo >/dev/null 2>&1; then
      sudo_cmd=(sudo)
    else
      echo "[setup-dev-env] ERROR: root privileges or sudo required to install: ${missing[*]}" >&2
      exit 1
    fi
  fi

  log "Installing missing apt packages (${#missing[@]}): ${missing[*]}"
  "${sudo_cmd[@]}" apt-get update
  "${sudo_cmd[@]}" env DEBIAN_FRONTEND=noninteractive apt-get install -y "${missing[@]}"
}

case "$OS" in
  Linux)
    if [[ "$IS_WSL" -eq 1 ]]; then
      log "Detected Linux (WSL)."
    else
      log "Detected Linux."
    fi

    if command -v apt-get >/dev/null 2>&1; then
      install_linux_apt_packages
    else
      log "WARNING: apt-get not found; install qemu-user (qemu-aarch64), aarch64 cross gcc/binutils/glibc, tshark, llvm, and valgrind via your distro package manager."
    fi
    ;;
  MINGW*|MSYS*|CYGWIN*)
    log "Detected native Windows shell ($OS)."
    log "NOTE: Native Windows builds do not use qemu-aarch64; run cross-arch aarch64 NEON/SVE tests and benches/evolve.py inside WSL2 (Ubuntu/Debian) or Linux."
    ;;
  Darwin)
    log "Detected macOS ($OS)."
    log "NOTE: Linux qemu-aarch64 user-mode emulation is Linux-only; skipping apt-get setup."
    ;;
  *)
    log "Detected unsupported/other OS ($OS); skipping system package installation."
    ;;
esac

if command -v rustup >/dev/null 2>&1; then
  log "Ensuring Rust components (clippy, rustfmt, llvm-tools)..."
  rustup component add clippy rustfmt llvm-tools

  if [[ "$OS" == "Linux" ]]; then
    log "Ensuring Rust target (aarch64-unknown-linux-gnu)..."
    rustup target add aarch64-unknown-linux-gnu
  fi
else
  log "WARNING: rustup not found on PATH; install Rust via https://rustup.rs/ first."
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ "$WITH_DESKTOP" -eq 1 && -f "$ROOT_DIR/vasn-desktop/package-lock.json" ]]; then
  if command -v npm >/dev/null 2>&1; then
    log "Installing vasn-desktop frontend dependencies (npm ci)..."
    npm --prefix "$ROOT_DIR/vasn-desktop" ci
  else
    log "WARNING: npm not found on PATH; install Node.js 22+ and run 'npm --prefix vasn-desktop ci'."
  fi
fi

if [[ -d "$ROOT_DIR/.githooks" ]] && command -v git >/dev/null 2>&1 && git -C "$ROOT_DIR" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  log "Configuring repository git hooksPath -> .githooks (mandatory pre-push gate)..."
  git -C "$ROOT_DIR" config core.hooksPath .githooks
fi

log "Toolchain summary:"
command -v rustc >/dev/null 2>&1 && echo "  rustc:                     $(rustc --version)"
command -v qemu-aarch64 >/dev/null 2>&1 && echo "  qemu-aarch64:              $(qemu-aarch64 --version | head -n 1)"
command -v aarch64-linux-gnu-gcc >/dev/null 2>&1 && echo "  aarch64-linux-gnu-gcc:     $(aarch64-linux-gnu-gcc --version | head -n 1)"
command -v aarch64-linux-gnu-objdump >/dev/null 2>&1 && echo "  aarch64-linux-gnu-objdump: $(aarch64-linux-gnu-objdump --version | head -n 1)"
command -v tshark >/dev/null 2>&1 && echo "  tshark:                    $(tshark --version | head -n 1)"
command -v llvm-mca >/dev/null 2>&1 && echo "  llvm-mca:                  $(llvm-mca --version | head -n 1)"
command -v valgrind >/dev/null 2>&1 && echo "  valgrind:                  $(valgrind --version)"
command -v npm >/dev/null 2>&1 && echo "  npm:                       $(npm --version)"
log "Environment setup complete."
