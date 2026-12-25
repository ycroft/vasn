#!/usr/bin/env python3
"""
VASN Unified Build, Test & Conformance Gate (`scripts/gate.py`)

Single source of truth for mandatory compile, lint, desktop (Tauri v2 Rust + Web),
cross-architecture (`qemu-aarch64` NEON/SVE), and Wireshark `tshark` differential
checks across local development, `.githooks/pre-push`, `benches/evolve.py`, and
`scripts/release.py`.

Fail-closed by design: missing desktop system libraries or `node_modules` causes an
immediate hard failure with exact remediation instructions (never silently skipped).

Subcommands:
  fast   Quick pre-flight / pre-push gate (manifest check + workspace clippy +
         desktop frontend build + desktop Rust clippy + `custom-protocol` check).
  full   Complete acceptance / release gate (`fast` + workspace tests + desktop
         Vitest + desktop Rust tests + aarch64 NEON/SVE + tshark differential).
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
DESKTOP_DIR = ROOT / "vasn-desktop"
DESKTOP_MANIFEST = DESKTOP_DIR / "src-tauri" / "Cargo.toml"
AARCH64_TARGET = "aarch64-unknown-linux-gnu"


@dataclass(frozen=True)
class GateCheck:
    name: str
    cmd: list[str]
    cwd: Path = ROOT
    env_extra: dict[str, str] | None = None
    is_aarch64: bool = False
    needs_desktop_frontend: bool = False
    needs_desktop_linux_libs: bool = False


def _has_rust_target(target: str) -> bool:
    proc = subprocess.run(
        ["rustup", "target", "list", "--installed"],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        return False
    return any(line.strip() == target for line in proc.stdout.splitlines())


def _check_desktop_linux_libs() -> tuple[bool, str]:
    if platform.system() != "Linux":
        return True, ""
    if not shutil.which("pkg-config"):
        return (
            False,
            "pkg-config is missing; Linux Tauri v2 desktop builds require GTK/WebKit2GTK dev packages. "
            "Run: bash scripts/setup-dev-env.sh --with-desktop",
        )
    missing_pkgs: list[str] = []
    for pkg in ("glib-2.0", "gtk+-3.0", "webkit2gtk-4.1"):
        res = subprocess.run(
            ["pkg-config", "--exists", pkg],
            cwd=ROOT,
            capture_output=True,
            check=False,
        )
        if res.returncode != 0:
            missing_pkgs.append(pkg)
    if missing_pkgs:
        return (
            False,
            f"Missing Linux Tauri v2 pkg-config packages ({', '.join(missing_pkgs)}). "
            "Run: bash scripts/setup-dev-env.sh --with-desktop",
        )
    return True, ""


def _check_desktop_frontend_deps() -> tuple[bool, str]:
    if not shutil.which("npm"):
        return False, "npm is not installed or not on PATH (required for vasn-desktop frontend gate)."
    node_modules = DESKTOP_DIR / "node_modules"
    tsc_bin = node_modules / ".bin" / ("tsc.cmd" if platform.system() == "Windows" else "tsc")
    if not node_modules.is_dir() or not tsc_bin.exists():
        return (
            False,
            f"vasn-desktop frontend dependencies are not installed ({node_modules}). "
            "Run: npm --prefix vasn-desktop ci",
        )
    return True, ""


def build_checks(mode: str) -> list[GateCheck]:
    """Return the ordered list of checks for `fast` or `full` gate mode."""
    desktop_manifest_str = str(DESKTOP_MANIFEST.relative_to(ROOT))
    npm_cmd = "npm.cmd" if platform.system() == "Windows" else "npm"
    npx_cmd = "npx.cmd" if platform.system() == "Windows" else "npx"

    # NOTE: `desktop_frontend_build` MUST run BEFORE `desktop_backend_custom_protocol`
    # because `tauri::generate_context!()` embeds `../dist` when `--features custom-protocol`
    # is enabled (matching `scripts/start-desktop.sh` and `scripts/package-desktop.sh`).
    fast_checks = [
        GateCheck(
            name="release_manifest_check",
            cmd=[sys.executable, str(ROOT / "scripts" / "release.py"), "check"],
        ),
        GateCheck(
            name="workspace_clippy",
            cmd=["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
        ),
        GateCheck(
            name="desktop_frontend_build",
            cmd=[npm_cmd, "run", "build"],
            cwd=DESKTOP_DIR,
            needs_desktop_frontend=True,
        ),
        GateCheck(
            name="desktop_backend_clippy",
            cmd=[
                "cargo",
                "clippy",
                "--manifest-path",
                desktop_manifest_str,
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
            needs_desktop_linux_libs=True,
        ),
        GateCheck(
            name="desktop_backend_custom_protocol",
            cmd=[
                "cargo",
                "check",
                "--manifest-path",
                desktop_manifest_str,
                "--features",
                "custom-protocol",
                "--bin",
                "vasn-desktop",
            ],
            needs_desktop_linux_libs=True,
        ),
    ]

    if mode == "fast":
        return fast_checks

    return [
        fast_checks[0],  # release_manifest_check
        fast_checks[1],  # workspace_clippy
        GateCheck(
            name="workspace_test",
            cmd=["cargo", "test", "--workspace"],
        ),
        fast_checks[2],  # desktop_frontend_build
        GateCheck(
            name="desktop_frontend_vitest",
            cmd=[npx_cmd, "vitest", "run", "--no-file-parallelism"],
            cwd=DESKTOP_DIR,
            needs_desktop_frontend=True,
        ),
        fast_checks[3],  # desktop_backend_clippy
        fast_checks[4],  # desktop_backend_custom_protocol
        GateCheck(
            name="desktop_backend_test",
            cmd=["cargo", "test", "--manifest-path", desktop_manifest_str],
            needs_desktop_linux_libs=True,
        ),
        GateCheck(
            name="qemu_aarch64_neon",
            cmd=[
                "cargo",
                "test",
                "-p",
                "vasn-simd",
                "-p",
                "vasn-codec-aper",
                "-p",
                "vasn-codec-uper",
                "--target",
                AARCH64_TARGET,
            ],
            is_aarch64=True,
        ),
        GateCheck(
            name="qemu_aarch64_sve",
            cmd=[
                "cargo",
                "test",
                "-p",
                "vasn-simd",
                "--target",
                AARCH64_TARGET,
            ],
            env_extra={"RUSTFLAGS": "-C target-feature=+sve", "QEMU_CPU": "max"},
            is_aarch64=True,
        ),
        GateCheck(
            name="tshark_differential",
            cmd=[sys.executable, str(ROOT / "tests" / "tshark_harness" / "verify_tshark.py")],
        ),
    ]


def run_gate(
    mode: str,
    *,
    fail_fast: bool,
    allow_missing_aarch64: bool = False,
    quiet: bool = False,
) -> dict[str, Any]:
    checks = build_checks(mode)

    has_aarch64_target = _has_rust_target(AARCH64_TARGET)
    has_qemu = bool(shutil.which("qemu-aarch64") or shutil.which("qemu-aarch64-static"))
    aarch64_available = has_aarch64_target and has_qemu

    # Fail-closed prerequisite checks before executing commands so missing
    # desktop system libraries or node_modules surface immediately with clear fixes.
    desktop_linux_ok, desktop_linux_err = _check_desktop_linux_libs()
    desktop_fe_ok, desktop_fe_err = _check_desktop_frontend_deps()

    results: list[dict[str, Any]] = []
    all_passed = True
    aarch64_skipped = False
    t_all = time.monotonic()

    def log(msg: str) -> None:
        if not quiet:
            print(msg, file=sys.stderr, flush=True)

    log(f"[gate] Running `{mode}` gate ({len(checks)} checks)...")

    for idx, chk in enumerate(checks, start=1):
        prefix = f"[gate {idx}/{len(checks)}] {chk.name}"

        if chk.needs_desktop_frontend and not desktop_fe_ok:
            all_passed = False
            log(f"{prefix}: FAIL (prerequisite) — {desktop_fe_err}")
            results.append(
                {
                    "name": chk.name,
                    "cmd": " ".join(chk.cmd),
                    "passed": False,
                    "returncode": 2,
                    "elapsed_s": 0.0,
                    "error_tail": desktop_fe_err,
                }
            )
            if fail_fast:
                break
            continue

        if chk.needs_desktop_linux_libs and not desktop_linux_ok:
            all_passed = False
            log(f"{prefix}: FAIL (prerequisite) — {desktop_linux_err}")
            results.append(
                {
                    "name": chk.name,
                    "cmd": " ".join(chk.cmd),
                    "passed": False,
                    "returncode": 2,
                    "elapsed_s": 0.0,
                    "error_tail": desktop_linux_err,
                }
            )
            if fail_fast:
                break
            continue

        if chk.is_aarch64 and not aarch64_available:
            if allow_missing_aarch64:
                aarch64_skipped = True
                log(
                    f"{prefix}: SKIP (--allow-missing-aarch64: target={has_aarch64_target}, qemu={has_qemu})"
                )
                results.append(
                    {
                        "name": chk.name,
                        "cmd": " ".join(chk.cmd),
                        "passed": True,
                        "skipped_missing_toolchain": True,
                        "returncode": 0,
                        "elapsed_s": 0.0,
                        "error_tail": "",
                    }
                )
                continue
            err = (
                f"aarch64 cross-test toolchain missing (rustup target={has_aarch64_target}, qemu-aarch64={has_qemu}). "
                "Run: bash scripts/setup-dev-env.sh --with-desktop"
            )
            all_passed = False
            log(f"{prefix}: FAIL (prerequisite) — {err}")
            results.append(
                {
                    "name": chk.name,
                    "cmd": " ".join(chk.cmd),
                    "passed": False,
                    "returncode": 2,
                    "elapsed_s": 0.0,
                    "error_tail": err,
                }
            )
            if fail_fast:
                break
            continue

        log(f"{prefix}: {' '.join(chk.cmd)}")
        env = os.environ.copy()
        if chk.env_extra:
            env.update(chk.env_extra)
        t0 = time.monotonic()
        proc = subprocess.run(
            chk.cmd,
            cwd=chk.cwd,
            env=env,
            text=True,
            capture_output=True,
            check=False,
        )
        elapsed = round(time.monotonic() - t0, 2)
        ok = proc.returncode == 0
        tail = ""
        if not ok:
            all_passed = False
            combined = ((proc.stdout or "") + "\n" + (proc.stderr or "")).strip()
            tail = "\n".join(combined.splitlines()[-35:])
            log(f"{prefix}: FAIL (rc={proc.returncode}, {elapsed:.2f}s)\n{tail}")
        else:
            log(f"{prefix}: PASS ({elapsed:.2f}s)")

        results.append(
            {
                "name": chk.name,
                "cmd": " ".join(chk.cmd),
                "passed": ok,
                "returncode": proc.returncode,
                "elapsed_s": elapsed,
                "error_tail": tail,
            }
        )
        if not ok and fail_fast:
            break

    total_s = round(time.monotonic() - t_all, 2)
    passed_cnt = sum(1 for r in results if r["passed"])
    summary = {
        "mode": mode,
        "passed": all_passed,
        "skipped": False,
        "aarch64_available": aarch64_available,
        "aarch64_skipped": aarch64_skipped,
        "passed_count": passed_cnt,
        "total_count": len(checks),
        "executed_count": len(results),
        "elapsed_s": total_s,
        "checks": results,
    }
    status_str = "PASS" if all_passed else "FAIL"
    log(f"[gate] {mode.upper()} GATE {status_str} ({passed_cnt}/{len(checks)} passed, {total_s:.2f}s)")
    return summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="VASN unified build, desktop, cross-arch, and conformance gate",
    )
    parser.add_argument(
        "mode",
        choices=("fast", "full"),
        help="`fast` (pre-push / pre-bench compile+lint) or `full` (complete tests + desktop + aarch64 + tshark).",
    )
    ff_grp = parser.add_mutually_exclusive_group()
    ff_grp.add_argument(
        "--fail-fast",
        dest="fail_fast",
        action="store_true",
        default=None,
        help="Stop immediately on the first failed check (default for `fast`).",
    )
    ff_grp.add_argument(
        "--keep-going",
        dest="fail_fast",
        action="store_false",
        help="Run all checks and report every failure (default for `full`).",
    )
    parser.add_argument(
        "--allow-missing-aarch64",
        action="store_true",
        help="Only for non-Linux hosts without qemu-aarch64: skip aarch64 NEON/SVE checks.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Print structured JSON summary to stdout.",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="Suppress per-check progress logs on stderr.",
    )

    args = parser.parse_args(argv)
    fail_fast = (args.mode == "fast") if args.fail_fast is None else bool(args.fail_fast)

    res = run_gate(
        args.mode,
        fail_fast=fail_fast,
        allow_missing_aarch64=args.allow_missing_aarch64,
        quiet=args.quiet,
    )
    if args.json:
        print(json.dumps(res, indent=2))
    return 0 if res["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
