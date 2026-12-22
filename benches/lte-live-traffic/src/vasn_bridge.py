"""Thin wrapper around `vasn-tracer-cli encode` for APER/UPER bitstream synthesis.

Automatically discovers `vasn-tracer-cli` under `<repo_root>/target/{release,debug}/` (or `PATH` /
`VASN_TRACER_CLI`) and reads bundled 3GPP Rel-17 ASN.1 schemas from
`<repo_root>/vasn-desktop/src-tauri/resources/protocols`.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Any

TOOL_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = TOOL_ROOT.parent.parent
DEFAULT_SCHEMAS_ROOT = REPO_ROOT / "vasn-desktop" / "src-tauri" / "resources" / "protocols"


def _discover_vasn_bin() -> Path | None:
    env_bin = os.environ.get("VASN_TRACER_CLI")
    if env_bin:
        return Path(env_bin)
    exe = ".exe" if os.name == "nt" else ""
    for profile in ("release", "debug"):
        cand = REPO_ROOT / "target" / profile / f"vasn-tracer-cli{exe}"
        if cand.exists():
            return cand
    found = shutil.which("vasn-tracer-cli")
    return Path(found) if found else None


class VasnCodecError(RuntimeError):
    """Raised when `vasn-tracer-cli encode` fails."""


class VasnBridge:
    """Invokes `vasn-tracer-cli encode` to synthesize canonical APER/UPER bitstreams."""

    def __init__(
        self,
        vasn_bin: Path | None = None,
        schemas_root: Path | None = None,
    ) -> None:
        resolved_bin = Path(vasn_bin) if vasn_bin else _discover_vasn_bin()
        if resolved_bin is None or not resolved_bin.exists():
            expected = REPO_ROOT / "target" / "release" / "vasn-tracer-cli"
            raise FileNotFoundError(
                f"vasn-tracer-cli binary not found (expected {resolved_bin or expected}). "
                "Build it from the vasn repository root via: cargo build --release -p vasn-tracer-cli"
            )
        self.vasn_bin = resolved_bin
        self.schemas_root = Path(
            schemas_root or os.environ.get("VASN_SCHEMAS_ROOT") or DEFAULT_SCHEMAS_ROOT
        )
        if not self.schemas_root.is_dir():
            raise FileNotFoundError(f"3GPP ASN.1 schemas root not found at {self.schemas_root}")

    def schema_dir(self, protocol: str) -> Path:
        p = self.schemas_root / protocol
        if not p.is_dir():
            raise FileNotFoundError(f"Schema directory missing for protocol '{protocol}': {p}")
        return p

    def encode(self, protocol: str, rule: str, root_type: str, value: Any) -> str:
        """Encode a VASN-JSON value into canonical uppercase hex bytes."""
        sdir = self.schema_dir(protocol)
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as tf:
            json.dump(value, tf)
            in_path = tf.name
        try:
            proc = subprocess.run(
                [
                    str(self.vasn_bin),
                    "encode",
                    "--rule",
                    rule,
                    "--schema",
                    str(sdir),
                    "--type",
                    root_type,
                    "--input",
                    in_path,
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            if proc.returncode != 0:
                raise VasnCodecError(
                    f"vasn encode failed [{protocol}/{rule}/{root_type}]:\n"
                    f"STDERR: {proc.stderr.strip()}\nSTDOUT: {proc.stdout.strip()[:400]}"
                )
            hex_out = "".join(proc.stdout.split()).upper()
            if not hex_out:
                raise VasnCodecError(f"vasn encode returned empty hex for {protocol}/{root_type}")
            return hex_out
        finally:
            try:
                os.unlink(in_path)
            except OSError:
                pass
