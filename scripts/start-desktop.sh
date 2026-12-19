#!/usr/bin/env bash
set -euo pipefail

# One-click local launcher for VASN Studio (Linux / macOS).
# Usage:
#   ./scripts/start-desktop.sh           # Build frontend & launch standalone Tauri desktop app
#   ./scripts/start-desktop.sh fast      # Launch existing release binary immediately (builds if missing)
#   ./scripts/start-desktop.sh web       # Build frontend & launch local HTTP bridge on http://127.0.0.1:1421
#   ./scripts/start-desktop.sh dev       # Start Vite dev server (1420) + Tauri dev window (hot reload)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DESKTOP_DIR="$ROOT_DIR/vasn-desktop"
TAURI_DIR="$DESKTOP_DIR/src-tauri"
RELEASE_BIN="$TAURI_DIR/target/release/vasn-desktop"

MODE="${1:-native}"
case "$MODE" in
  native|--native) MODE="native" ;;
  fast|--fast)     MODE="fast" ;;
  web|--web)       MODE="web" ;;
  dev|--dev)       MODE="dev" ;;
  -h|--help|help)
    cat <<'EOF'
Usage: ./scripts/start-desktop.sh [native|fast|web|dev]

Modes:
  native (default)  Build frontend (dist/) and launch standalone Tauri v2 desktop app.
  fast              Launch existing release binary without rebuilding (builds once if missing).
  web               Build frontend (dist/) and launch loopback web bridge at http://127.0.0.1:1421.
  dev               Start Vite dev server (http://127.0.0.1:1420) + Tauri dev window for hot reload.
EOF
    exit 0
    ;;
  *)
    echo "[vasn] Unknown mode: $MODE (expected: native | fast | web | dev)" >&2
    exit 1
    ;;
esac

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "[vasn] Missing required command: $1" >&2
    exit 1
  fi
}

ensure_frontend_deps() {
  require_cmd npm
  if [ ! -d "$DESKTOP_DIR/node_modules" ]; then
    echo "[vasn] Installing frontend dependencies..."
    (cd "$DESKTOP_DIR" && npm install)
  fi
}

build_frontend() {
  ensure_frontend_deps
  echo "[vasn] Building frontend bundle -> vasn-desktop/dist ..."
  (cd "$DESKTOP_DIR" && npm run build)
}

if [ "$MODE" = "fast" ] && [ -x "$RELEASE_BIN" ]; then
  echo "[vasn] Launching cached release binary: $RELEASE_BIN"
  exec "$RELEASE_BIN"
fi

require_cmd cargo

case "$MODE" in
  native|fast)
    build_frontend
    echo "[vasn] Launching VASN Studio (standalone custom-protocol release build)..."
    cd "$TAURI_DIR"
    exec cargo run --release --features custom-protocol --bin vasn-desktop
    ;;
  web)
    build_frontend
    PORT="${VASN_WEB_PORT:-1421}"
    echo "[vasn] Starting VASN Studio loopback web bridge on http://127.0.0.1:${PORT}/"
    echo "[vasn] Pass VASN_BRIDGE_ARGS='--allow-local-fs' if you need local .asn file browsing."
    cd "$TAURI_DIR"
    # shellcheck disable=SC2086
    exec cargo run --release --bin vasn_web_bridge -- --port "$PORT" --dist ../dist ${VASN_BRIDGE_ARGS:-}
    ;;
  dev)
    ensure_frontend_deps
    echo "[vasn] Starting Vite dev server on http://127.0.0.1:1420 ..."
    (cd "$DESKTOP_DIR" && npm run dev) &
    VITE_PID=$!
    cleanup() {
      kill "$VITE_PID" >/dev/null 2>&1 || true
    }
    trap cleanup EXIT INT TERM

    echo "[vasn] Waiting for Vite dev server..."
    for _ in $(seq 1 30); do
      if curl -fsS http://127.0.0.1:1420/ >/dev/null 2>&1; then
        break
      fi
      sleep 0.5
    done

    echo "[vasn] Launching VASN Studio in Tauri dev mode..."
    cd "$TAURI_DIR"
    cargo run --bin vasn-desktop
    ;;
esac
