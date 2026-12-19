#!/usr/bin/env bash
set -euo pipefail

# Package VASN Studio desktop installers on Linux / macOS.
# Usage:
#   ./scripts/package-desktop.sh                 # Default: deb (Linux) or dmg (macOS)
#   ./scripts/package-desktop.sh deb,appimage    # Custom comma-separated Tauri v2 bundle targets
#   ./scripts/package-desktop.sh appimage        # Build Linux AppImage only
#
# Note: Windows .msi installers require Windows + WiX Toolset; run scripts\package-desktop.bat on Windows.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DESKTOP_DIR="$ROOT_DIR/vasn-desktop"
BUNDLE_DIR="$DESKTOP_DIR/src-tauri/target/release/bundle"

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ] || [ "${1:-}" = "help" ]; then
  cat <<'EOF'
Usage: ./scripts/package-desktop.sh [BUNDLES]

Arguments:
  BUNDLES   Comma-separated Tauri v2 bundle targets.
            Defaults to "deb" on Linux and "dmg" on macOS.
            Linux examples: deb, rpm, appimage, deb,appimage
            macOS examples: dmg, app

Note:
  Windows .msi installers must be built on Windows via scripts\package-desktop.bat.
EOF
  exit 0
fi

OS_NAME="$(uname -s)"
if [ -n "${1:-}" ]; then
  BUNDLES="$1"
elif [ "$OS_NAME" = "Darwin" ]; then
  BUNDLES="dmg"
else
  BUNDLES="deb"
fi

if echo ",$BUNDLES," | grep -Eqi ',(msi|nsis),'; then
  echo "[vasn] ERROR: Windows installers ($BUNDLES) require Windows + WiX/NSIS." >&2
  echo "[vasn] Please run scripts\\package-desktop.bat on Windows." >&2
  exit 1
fi

for cmd in cargo npm; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "[vasn] Missing required command: $cmd" >&2
    exit 1
  fi
done

if [ ! -d "$DESKTOP_DIR/node_modules" ]; then
  echo "[vasn] Installing frontend dependencies..."
  (cd "$DESKTOP_DIR" && npm install)
fi

echo "[vasn] Building frontend bundle -> vasn-desktop/dist ..."
(cd "$DESKTOP_DIR" && npm run build)

echo "[vasn] Packaging VASN Studio (bundles: $BUNDLES)..."
cd "$DESKTOP_DIR"
if command -v cargo-tauri >/dev/null 2>&1; then
  cargo tauri build --bundles "$BUNDLES" --features custom-protocol --ci
else
  npx --yes @tauri-apps/cli@^2 build --bundles "$BUNDLES" --features custom-protocol --ci
fi

echo ""
echo "[vasn] Packaging complete. Generated installers:"
find "$BUNDLE_DIR" -maxdepth 2 -type f \( -name "*.deb" -o -name "*.rpm" -o -name "*.AppImage" -o -name "*.dmg" \) 2>/dev/null | sort || true
