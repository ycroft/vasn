#!/usr/bin/env bash
# Unified entry point to fetch all official ITU-T ASN.1 specifications (02/2021 editions)
# into local gitignored `.specs/` directories.
#
# Usage:
#   ./scripts/fetch_specs.sh [--force]
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

echo "==> [1/2] Fetching ITU-T X.680~X.683 (ASN.1 Syntax, IOC, Constraints, Parameterization)"
"${SCRIPT_DIR}/fetch_specs_syntax.sh" "$@"

echo "==> [2/2] Fetching ITU-T X.691~X.693 & X.697 (PER/APER/UPER, ECN, XER, JER)"
"${SCRIPT_DIR}/fetch_specs_encoding.sh" "$@"

echo "==> All ITU-T ASN.1 specifications are cached and extracted under .specs/ (gitignored)."
