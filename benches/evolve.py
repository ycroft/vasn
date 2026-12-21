#!/usr/bin/env python3
"""Automated Performance Self-Evolution Orchestrator & Tiered Pareto Judge for `vasn`.

Pure Python 3 standard library (zero external dependencies). Implements `AGENTS.md §8.3`:
  - `baseline`: Isolated multi-ISA build (SWAR, AVX2+BMI2, aarch64 NEON, optional aarch64 SVE
    & x86_64 AVX-512), 11-round microbenchmarks with 1x automatic noisy-benchmark retry,
    and deep ASM/footprint profiling -> structured JSON snapshot.
  - `run`: Measures a candidate working tree against a baseline snapshot, evaluates the
    Tiered Pareto Judge (Primary Gain + Noise-Aware Guardrails + Full Conformance Gate),
    and emits a crisp `KEEP` / `REVERT` verdict.
  - `compare`: Side-by-side latency, throughput, footprint, and ASM comparison between any
    two snapshots.
  - `append-ledger`: Formats and appends an optimization iteration entry to `docs/perf-ledger.md`.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import asm_profile  # noqa: E402

SCHEMA_VERSION = 1
DEFAULT_BUILD_DIR = Path(os.environ.get("VASN_EVOLVE_DIR", "/tmp/vasn_evolve_build"))
DEFAULT_BASELINE_PATH = SCRIPT_DIR / "snapshots" / "baseline.json"
DEFAULT_LEDGER_PATH = REPO_ROOT / "docs" / "perf-ledger.md"

# Tiered Pareto Judge thresholds
PRIMARY_LATENCY_GAIN_PCT = 3.0
PRIMARY_SIZE_SHRINK_PCT = 15.0
PRIMARY_SIZE_MAX_LATENCY_REGRESSION_PCT = 1.0
GUARDRAIL_MIN_REGRESSION_FLOOR_PCT = 2.0
GUARDRAIL_IQR_MULTIPLIER = 1.5
GUARDRAIL_HYBRID_FOOTPRINT_MAX_GROWTH_PCT = 5.0


def _log(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def _run(
    cmd: list[str],
    *,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    capture: bool = True,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    proc = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=merged_env,
        capture_output=capture,
        text=True,
        check=False,
    )
    if check and proc.returncode != 0:
        _log(f"[error] Command failed (exit {proc.returncode}): {' '.join(cmd)}")
        if proc.stderr:
            _log(proc.stderr.rstrip())
        if proc.stdout:
            _log(proc.stdout.rstrip())
        raise subprocess.CalledProcessError(proc.returncode, cmd, proc.stdout, proc.stderr)
    return proc


def collect_metadata() -> dict[str, Any]:
    """Collect reproducible host, git, and toolchain metadata."""
    git_commit = "unknown"
    git_dirty = False
    try:
        git_commit = _run(["git", "-C", str(REPO_ROOT), "rev-parse", "--short", "HEAD"]).stdout.strip()
        status = _run(["git", "-C", str(REPO_ROOT), "status", "--porcelain"]).stdout.strip()
        git_dirty = bool(status)
    except subprocess.CalledProcessError:
        pass

    rustc_ver = _run(["rustc", "--version"], check=False).stdout.strip()
    cargo_ver = _run(["cargo", "--version"], check=False).stdout.strip()

    cpu_model = "unknown"
    caches: dict[str, str] = {}
    lscpu_out = _run(["lscpu"], check=False).stdout
    for line in lscpu_out.splitlines():
        if ":" not in line:
            continue
        k, v = line.split(":", 1)
        k = k.strip()
        v = v.strip()
        if k == "Model name" and cpu_model == "unknown":
            cpu_model = v
        elif k in ("L1d cache", "L1i cache", "L2 cache", "L3 cache"):
            caches[k] = v

    return {
        "schema_version": SCHEMA_VERSION,
        "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "git_commit": git_commit,
        "git_dirty": git_dirty,
        "rustc_version": rustc_ver,
        "cargo_version": cargo_ver,
        "cpu_model": cpu_model,
        "cpu_cores": os.cpu_count() or 1,
        "caches": caches,
    }


def _has_rust_target(target_triple: str) -> bool:
    proc = _run(["rustup", "target", "list", "--installed"], check=False)
    return any(line.strip() == target_triple for line in proc.stdout.splitlines())


def _build_isolated_workspace(
    build_dir: Path,
    *,
    include_optional_isa: bool = True,
    resume_build: bool = False,
) -> dict[str, Any]:
    """Compile runtimes, generate all 19 codecs, compile crates, and link bench binaries."""
    if build_dir.exists() and not resume_build:
        shutil.rmtree(build_dir)
    for sub in ("gen", "swar_mods", "avx2_mods"):
        (build_dir / sub).mkdir(parents=True, exist_ok=True)

    isa_build_status: dict[str, str] = {}
    manifest = str(REPO_ROOT / "Cargo.toml")

    _log("[1/6] Building release runtime rlibs (x86_64 SWAR) + vasn-compiler-cli...")
    _run(
        [
            "cargo",
            "build",
            "--manifest-path",
            manifest,
            "--release",
            "--quiet",
            "--target-dir",
            str(build_dir / "target_swar"),
            "-p",
            "vasn-ir",
            "-p",
            "vasn-simd",
            "-p",
            "vasn-codec-aper",
            "-p",
            "vasn-codec-uper",
            "-p",
            "vasn-compiler-cli",
        ]
    )
    isa_build_status["x86_64_swar"] = "ok"

    _log("[2/6] Building release runtime rlibs (x86_64 AVX2+BMI2)...")
    _run(
        [
            "cargo",
            "build",
            "--manifest-path",
            manifest,
            "--release",
            "--quiet",
            "--target-dir",
            str(build_dir / "target_avx2"),
            "-p",
            "vasn-ir",
            "-p",
            "vasn-simd",
            "-p",
            "vasn-codec-aper",
            "-p",
            "vasn-codec-uper",
        ],
        env={"RUSTFLAGS": "-C target-feature=+avx2,+bmi2"},
    )
    isa_build_status["x86_64_avx2_bmi2"] = "ok"

    has_aarch64 = _has_rust_target("aarch64-unknown-linux-gnu")
    if has_aarch64:
        _log("      Building release libvasn_simd.rlib (aarch64 NEON)...")
        proc = _run(
            [
                "cargo",
                "build",
                "--manifest-path",
                manifest,
                "--release",
                "--quiet",
                "--target",
                "aarch64-unknown-linux-gnu",
                "--target-dir",
                str(build_dir / "target_aarch64"),
                "-p",
                "vasn-simd",
            ],
            check=False,
        )
        isa_build_status["aarch64_neon"] = "ok" if proc.returncode == 0 else "failed"
    else:
        isa_build_status["aarch64_neon"] = "target_not_installed"

    if include_optional_isa:
        if has_aarch64:
            _log("      Building release libvasn_simd.rlib (aarch64 SVE +sve audit)...")
            proc = _run(
                [
                    "cargo",
                    "build",
                    "--manifest-path",
                    manifest,
                    "--release",
                    "--quiet",
                    "--target",
                    "aarch64-unknown-linux-gnu",
                    "--target-dir",
                    str(build_dir / "target_aarch64_sve"),
                    "-p",
                    "vasn-simd",
                ],
                env={"RUSTFLAGS": "-C target-feature=+sve"},
                check=False,
            )
            isa_build_status["aarch64_sve"] = "ok" if proc.returncode == 0 else "failed"
        else:
            isa_build_status["aarch64_sve"] = "target_not_installed"

        _log("      Building release libvasn_simd.rlib (x86_64 AVX-512 audit)...")
        proc = _run(
            [
                "cargo",
                "build",
                "--manifest-path",
                manifest,
                "--release",
                "--quiet",
                "--target-dir",
                str(build_dir / "target_avx512"),
                "-p",
                "vasn-simd",
            ],
            env={"RUSTFLAGS": "-C target-feature=+avx512f,+avx512bw,+avx512vl,+bmi2"},
            check=False,
        )
        isa_build_status["x86_64_avx512"] = "ok" if proc.returncode == 0 else "failed"

    cli = str(build_dir / "target_swar" / "release" / "vasn-compiler-cli")
    swar_deps = build_dir / "target_swar" / "release"
    avx2_deps = build_dir / "target_avx2" / "release"

    s1ap_asn = sorted(str(p) for p in (REPO_ROOT / ".specs/3gpp/s1ap").glob("*.asn"))
    lte_asn = sorted(str(p) for p in (REPO_ROOT / ".specs/3gpp/lte-rrc").glob("*.asn"))
    nr_asn = sorted(str(p) for p in (REPO_ROOT / ".specs/3gpp/nr-rrc").glob("*.asn"))
    mini_asn = [str(REPO_ROOT / "tests/fixtures/rrc_mini.asn")]

    if not s1ap_asn or not lte_asn or not nr_asn:
        raise RuntimeError(
            "Missing 3GPP ASN.1 specs under .specs/3gpp/{s1ap,lte-rrc,nr-rrc}/. "
            "Ensure local specs are fetched before running evolve.py."
        )

    lte_biz_roots = [
        "--root", "BCCH-DL-SCH-Message",
        "--root", "UL-DCCH-Message",
        "--root", "DL-DCCH-Message",
        "--root", "UE-EUTRA-Capability",
    ]
    lte_biz_hot = [
        "--hot", "BCCH-DL-SCH-Message",
        "--hot", "SystemInformationBlockType1",
        "--hot", "UL-DCCH-Message",
        "--hot", "MeasurementReport",
        "--hot", "MeasResults",
        "--hot", "MeasResultEUTRA",
        "--hot", "DL-DCCH-Message",
        "--hot", "RRCConnectionReconfiguration",
        "--hot", "MeasConfig",
        "--hot", "RadioResourceConfigDedicated",
        "--hot", "UE-EUTRA-Capability",
    ]
    nr_biz_roots = [
        "--root", "BCCH-DL-SCH-Message",
        "--root", "UL-DCCH-Message",
        "--root", "DL-DCCH-Message",
        "--root", "CellGroupConfig",
        "--root", "UE-NR-Capability",
    ]
    nr_biz_hot = [
        "--hot", "BCCH-DL-SCH-Message",
        "--hot", "SIB1",
        "--hot", "UL-DCCH-Message",
        "--hot", "MeasurementReport",
        "--hot", "MeasResults",
        "--hot", "MeasResultNR",
        "--hot", "ResultsPerSSB-Index",
        "--hot", "DL-DCCH-Message",
        "--hot", "RRCReconfiguration",
        "--hot", "RadioBearerConfig",
        "--hot", "MeasConfig",
        "--hot", "CellGroupConfig",
        "--hot", "RLC-BearerConfig",
        "--hot", "ServingCellConfig",
        "--hot", "UE-NR-Capability",
        "--hot", "BandNR",
        "--hot", "BandCombination",
    ]

    gen_dir = build_dir / "gen"
    gen_jobs: list[list[str]] = [
        [cli, "gen-rust", *s1ap_asn, "--rule", "aper", "--root", "S1AP-PDU", "--unroll", "none", "--out", str(gen_dir / "s1ap_table.rs")],
        [cli, "gen-rust", *s1ap_asn, "--rule", "aper", "--root", "S1AP-PDU", "--unroll", "auto", "--out", str(gen_dir / "s1ap_auto.rs")],
        [cli, "gen-rust", *s1ap_asn, "--rule", "aper", "--root", "S1AP-PDU", "--unroll", "auto",
         "--hot", "S1AP-PDU", "--hot", "S1SetupRequest", "--hot", "Global-ENB-ID", "--hot", "SupportedTAs-Item",
         "--hot", "InitialUEMessage", "--hot", "InitialContextSetupRequest", "--hot", "HandoverRequest",
         "--hot", "E-RABToBeSetupItemCtxtSUReq", "--hot", "E-RABToBeSetupItemHOReq", "--hot", "E-RABLevelQoSParameters",
         "--out", str(gen_dir / "s1ap_guided.rs")],
        [cli, "gen-rust", *s1ap_asn, "--rule", "aper", "--root", "S1AP-PDU", "--unroll", "all", "--out", str(gen_dir / "s1ap_full.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "none", "--out", str(gen_dir / "lte_table.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "auto", "--out", str(gen_dir / "lte_auto.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "all", "--out", str(gen_dir / "lte_full.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", *lte_biz_roots, "--unroll", "none", "--out", str(gen_dir / "lte_biz_table.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", *lte_biz_roots, "--unroll", "auto", "--out", str(gen_dir / "lte_biz_auto.rs")],
        [cli, "gen-rust", *lte_asn, "--rule", "uper", *lte_biz_roots, "--unroll", "auto", *lte_biz_hot, "--out", str(gen_dir / "lte_biz_guided.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "none", "--out", str(gen_dir / "nr_table.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "auto", "--out", str(gen_dir / "nr_auto.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", "--root", "UL-CCCH-Message", "--unroll", "all", "--out", str(gen_dir / "nr_full.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", *nr_biz_roots, "--unroll", "none", "--out", str(gen_dir / "nr_biz_table.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", *nr_biz_roots, "--unroll", "auto", "--out", str(gen_dir / "nr_biz_auto.rs")],
        [cli, "gen-rust", *nr_asn, "--rule", "uper", *nr_biz_roots, "--unroll", "auto", *nr_biz_hot, "--out", str(gen_dir / "nr_biz_guided.rs")],
        [cli, "gen-rust", *mini_asn, "--rule", "uper", "--root", "MiniMeasurementBatch", "--root", "MiniFastControlBlock", "--root", "MiniCrossLayerHeader", "--root", "MiniMeasCellList", "--root", "MiniSparseConfig", "--unroll", "none", "--out", str(gen_dir / "mini_table.rs")],
        [cli, "gen-rust", *mini_asn, "--rule", "uper", "--root", "MiniMeasurementBatch", "--root", "MiniFastControlBlock", "--root", "MiniCrossLayerHeader", "--root", "MiniMeasCellList", "--root", "MiniSparseConfig", "--unroll", "auto", "--out", str(gen_dir / "mini_auto.rs")],
        [cli, "gen-rust", *mini_asn, "--rule", "uper", "--root", "MiniMeasurementBatch", "--root", "MiniFastControlBlock", "--root", "MiniCrossLayerHeader", "--root", "MiniMeasCellList", "--root", "MiniSparseConfig", "--unroll", "all", "--out", str(gen_dir / "mini_full.rs")],
    ]

    max_workers = min(4, os.cpu_count() or 2)
    gen_todo = [
        cmd for cmd in gen_jobs
        if not (resume_build and Path(cmd[-1]).exists() and Path(cmd[-1]).stat().st_size > 0)
    ]
    if gen_todo:
        _log(f"[3/6] Generating {len(gen_todo)}/{len(gen_jobs)} Rust codec modules via vasn-compiler-cli (workers={max_workers})...")
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futs = [pool.submit(_run, cmd) for cmd in gen_todo]
            for f in as_completed(futs):
                f.result()
    else:
        _log(f"[3/6] Reusing {len(gen_jobs)} generated Rust codec modules (--resume-build)...")

    # Schedule largest generated crates first across up to 4 workers with bounded CGUs per rustc
    # so single-threaded rustc frontends overlap across cores without RAM swap pressure.
    compile_workers = min(4, os.cpu_count() or 2)

    def compile_mod_cmd(profile: str, name: str, rule: str) -> list[str]:
        deps = swar_deps if profile == "swar" else avx2_deps
        out_dir = build_dir / ("swar_mods" if profile == "swar" else "avx2_mods")
        cmd = [
            "rustc",
            "--edition",
            "2024",
            "--crate-type",
            "lib",
            "--crate-name",
            name,
            "-C",
            "opt-level=3",
            "-C",
            "codegen-units=8",
            "-D",
            "warnings",
        ]
        if profile == "avx2":
            cmd.extend(["-C", "target-feature=+avx2,+bmi2"])
        codec_lib = "vasn_codec_aper" if rule == "aper" else "vasn_codec_uper"
        cmd.extend(
            [
                "--out-dir",
                str(out_dir),
                "-L",
                f"dependency={deps}",
                "--extern",
                f"vasn_ir={deps / 'libvasn_ir.rlib'}",
                "--extern",
                f"vasn_simd={deps / 'libvasn_simd.rlib'}",
                "--extern",
                f"{codec_lib}={deps / f'lib{codec_lib}.rlib'}",
                str(gen_dir / f"{name}.rs"),
            ]
        )
        return cmd

    def _is_rlib_fresh(profile: str, name: str) -> bool:
        if not resume_build:
            return False
        out_dir = build_dir / ("swar_mods" if profile == "swar" else "avx2_mods")
        rlib = out_dir / f"lib{name}.rlib"
        rs = gen_dir / f"{name}.rs"
        return rlib.exists() and rlib.stat().st_size > 0 and rlib.stat().st_mtime >= rs.stat().st_mtime

    sized_mods = sorted(
        asm_profile.GENERATED_MODS,
        key=lambda item: (gen_dir / f"{item[0]}.rs").stat().st_size,
        reverse=True,
    )
    compile_jobs = [
        compile_mod_cmd(profile, name, rule)
        for name, rule in sized_mods
        for profile in ("swar", "avx2")
        if not _is_rlib_fresh(profile, name)
    ]
    total_crates = len(asm_profile.GENERATED_MODS) * 2
    _log(f"[4/6] Compiling {len(compile_jobs)}/{total_crates} generated codec crates (-C opt-level=3 -D warnings, workers={compile_workers})...")
    with ThreadPoolExecutor(max_workers=compile_workers) as pool:
        futs = [pool.submit(_run, cmd) for cmd in compile_jobs]
        for f in as_completed(futs):
            f.result()

    _log("[5/6] Linking bench_swar & bench_avx2 (benches/bench_driver.rs)...")

    def link_driver_cmd(profile: str) -> list[str]:
        deps = swar_deps if profile == "swar" else avx2_deps
        mods_dir = build_dir / ("swar_mods" if profile == "swar" else "avx2_mods")
        bin_name = "bench_swar" if profile == "swar" else "bench_avx2"
        cmd = [
            "rustc",
            "--edition",
            "2024",
            "-C",
            "opt-level=3",
            "-D",
            "warnings",
            "--crate-name",
            bin_name,
            "--out-dir",
            str(build_dir),
        ]
        if profile == "avx2":
            cmd.extend(["-C", "target-feature=+avx2,+bmi2"])
        cmd.extend(
            [
                "-L",
                f"dependency={deps}",
                "-L",
                f"dependency={mods_dir}",
                "--extern",
                f"vasn_ir={deps / 'libvasn_ir.rlib'}",
                "--extern",
                f"vasn_simd={deps / 'libvasn_simd.rlib'}",
                "--extern",
                f"vasn_codec_aper={deps / 'libvasn_codec_aper.rlib'}",
                "--extern",
                f"vasn_codec_uper={deps / 'libvasn_codec_uper.rlib'}",
            ]
        )
        for name, _ in asm_profile.GENERATED_MODS:
            cmd.extend(["--extern", f"{name}={mods_dir / f'lib{name}.rlib'}"])
        cmd.append(str(SCRIPT_DIR / "bench_driver.rs"))
        return cmd

    with ThreadPoolExecutor(max_workers=2) as pool:
        futs = [pool.submit(_run, link_driver_cmd(p)) for p in ("swar", "avx2")]
        for f in as_completed(futs):
            f.result()

    return isa_build_status


def _max_entry_iqr(entry: dict[str, Any]) -> float:
    iqr = float(entry.get("dec", {}).get("iqr_pct", 0.0))
    enc = entry.get("enc")
    if isinstance(enc, dict):
        iqr = max(iqr, float(enc.get("iqr_pct", 0.0)))
    return iqr


def _is_entry_noisy(entry: dict[str, Any]) -> bool:
    dec_noisy = bool(entry.get("dec", {}).get("noisy", False))
    enc = entry.get("enc")
    enc_noisy = bool(enc.get("noisy", False)) if isinstance(enc, dict) else False
    return dec_noisy or enc_noisy


def _run_bench_binary(bin_path: Path, label: str) -> dict[str, Any]:
    """Run bench binary in `--json` mode and automatically retry noisy benchmarks once."""
    _log(f"      Running {label} (11 timed rounds per benchmark)...")
    proc = _run([str(bin_path), "--json"])
    data = json.loads(proc.stdout)
    benches: dict[str, Any] = data["benchmarks"]

    noisy_keys = [k for k, entry in benches.items() if _is_entry_noisy(entry)]
    if noisy_keys:
        _log(f"      [{label}] Retrying {len(noisy_keys)} noisy benchmark(s) (IQR > 5%): {', '.join(noisy_keys)}")
        retry_proc = _run([str(bin_path), "--json", "--only", ",".join(noisy_keys)])
        retry_data = json.loads(retry_proc.stdout)["benchmarks"]
        for k in noisy_keys:
            if k not in retry_data:
                continue
            orig = benches[k]
            cand = retry_data[k]
            if _max_entry_iqr(cand) < _max_entry_iqr(orig):
                cand["retried"] = True
                cand["retry_improved"] = True
                benches[k] = cand
            else:
                orig["retried"] = True
                orig["retry_improved"] = False

    return data


def collect_snapshot(
    *,
    build_dir: Path,
    keep_tmp: bool = False,
    include_optional_isa: bool = True,
    resume_build: bool = False,
) -> dict[str, Any]:
    """Execute full isolated build, benchmark run, and ASM profile -> snapshot dict."""
    t0 = time.monotonic()
    meta = collect_metadata()
    try:
        isa_status = _build_isolated_workspace(
            build_dir,
            include_optional_isa=include_optional_isa,
            resume_build=resume_build,
        )
        _log("[6/6] Executing SWAR & AVX2+BMI2 benchmarks + Deep ASM Profiler...")
        swar_res = _run_bench_binary(build_dir / "bench_swar", "bench_swar")
        avx2_res = _run_bench_binary(build_dir / "bench_avx2", "bench_avx2")
        asm_data = asm_profile.profile_build_dir(build_dir)
    finally:
        if keep_tmp:
            _log(f"[info] Kept isolated build artifacts in {build_dir} (--keep-tmp)")
        else:
            shutil.rmtree(build_dir, ignore_errors=True)

    meta["isa_build_status"] = isa_status
    meta["wall_seconds"] = round(time.monotonic() - t0, 2)
    return {
        "schema_version": SCHEMA_VERSION,
        "metadata": meta,
        "benchmarks": {
            "swar": swar_res,
            "avx2": avx2_res,
        },
        "asm_profile": asm_data,
    }


def _pct_change(base: float, cand: float) -> float:
    if base == 0.0:
        return 0.0 if cand == 0.0 else 100.0
    return ((cand - base) / base) * 100.0


LEGACY_SUFFIX_MAP: dict[str, str] = {
    "_t0": "_table",
    "_t1": "_auto",
    "_t2": "_full",
    "_simd": "_auto",
    "_hybrid": "_guided",
    "_unrolled": "_full",
}


def _normalize_legacy_key(key: str) -> str:
    for old_sfx, new_sfx in LEGACY_SUFFIX_MAP.items():
        if key.endswith(old_sfx):
            return key[: -len(old_sfx)] + new_sfx
    return key


def _alias_legacy_map(src_map: dict[str, Any], target_map: dict[str, Any]) -> dict[str, Any]:
    """Alias legacy `_t0/_t1/_t2` and `_simd/_hybrid/_unrolled` keys to Plan 1
    `_table/_auto/_guided/_full` when comparing against older snapshots."""
    out = dict(src_map)
    for k, v in src_map.items():
        nk = _normalize_legacy_key(k)
        if nk != k and nk not in out and nk in target_map:
            out[nk] = v
    return out


def _resolve_target_bench_keys(all_keys: list[str], target: str, goal: str) -> list[str]:
    """Resolve `--target` (exact key, prefix, or module name) to matching benchmark keys."""
    if target in all_keys:
        return [target]
    norm_target = _normalize_legacy_key(target)
    if norm_target in all_keys:
        return [norm_target]
    prefixed = [k for k in all_keys if k.startswith(target) or k.startswith(norm_target)]
    if prefixed:
        return prefixed
    # Map module names like `s1ap_table`, `s1ap_auto`, `s1ap_guided`, `nr_full`
    # (plus legacy `simd`/`hybrid`/`unrolled`/`t0`/`t1`/`t2` names) to their benchmark keys.
    mod_match = re.match(
        r"^(s1ap|lte|nr|mini)_(table|auto|guided|full|simd|hybrid|unrolled|t0|t1|t2)$",
        target,
    )
    if mod_match:
        fam, mode = mod_match.group(1), mod_match.group(2)
        mode = _normalize_legacy_key(f"_{mode}")[1:]
        matched = [k for k in all_keys if k.startswith(f"{fam}_") and k.endswith(f"_{mode}")]
        if matched:
            return matched
    substr = [k for k in all_keys if target in k or norm_target in k]
    if substr:
        return substr
    if goal == "size":
        return []
    raise ValueError(f"Target {target!r} did not match any benchmark key in snapshot.")


def _resolve_target_modules(all_mods: list[str], target: str) -> list[str]:
    """Resolve `--target` to linked module names (for `--goal size`)."""
    if target in all_mods:
        return [target]
    norm_target = _normalize_legacy_key(target)
    if norm_target in all_mods:
        return [norm_target]
    prefixed = [m for m in all_mods if m.startswith(target) or m.startswith(norm_target)]
    if prefixed:
        return prefixed
    # Map bench key like `s1ap_35b_table` -> `s1ap_table` (plus legacy suffixes).
    m = re.match(
        r"^(s1ap|lte|nr|mini)_.*_(table|auto|guided|full|simd|hybrid|unrolled|t0|t1|t2)$",
        target,
    )
    if m:
        mode = _normalize_legacy_key(f"_{m.group(2)}")[1:]
        candidate_mod = f"{m.group(1)}_{mode}"
        if candidate_mod in all_mods:
            return [candidate_mod]
    return [m for m in all_mods if target in m or norm_target in m]


def run_conformance_gate() -> dict[str, Any]:
    """Execute the full 5-command conformance & cross-arch verification gate."""
    checks: list[tuple[str, list[str], dict[str, str] | None]] = [
        ("cargo_test_workspace", ["cargo", "test", "--workspace"], None),
        (
            "cargo_clippy_workspace",
            ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
            None,
        ),
        (
            "qemu_aarch64_neon",
            [
                "cargo",
                "test",
                "-p",
                "vasn-simd",
                "-p",
                "vasn-codec-aper",
                "-p",
                "vasn-codec-uper",
                "--target",
                "aarch64-unknown-linux-gnu",
            ],
            None,
        ),
        (
            "qemu_aarch64_sve",
            [
                "cargo",
                "test",
                "-p",
                "vasn-simd",
                "--target",
                "aarch64-unknown-linux-gnu",
            ],
            {"RUSTFLAGS": "-C target-feature=+sve", "QEMU_CPU": "max"},
        ),
        (
            "tshark_differential",
            [sys.executable, str(REPO_ROOT / "tests/tshark_harness/verify_tshark.py")],
            None,
        ),
    ]

    results: list[dict[str, Any]] = []
    all_passed = True
    for name, cmd, env in checks:
        _log(f"[conformance] Running {name}: {' '.join(cmd)}")
        t0 = time.monotonic()
        proc = _run(cmd, cwd=REPO_ROOT, env=env, check=False)
        elapsed = round(time.monotonic() - t0, 2)
        ok = proc.returncode == 0
        if not ok:
            all_passed = False
        tail = ""
        if not ok:
            combined = (proc.stderr or "") + "\n" + (proc.stdout or "")
            tail = "\n".join(combined.strip().splitlines()[-25:])
        results.append(
            {
                "name": name,
                "cmd": " ".join(cmd),
                "passed": ok,
                "returncode": proc.returncode,
                "elapsed_s": elapsed,
                "error_tail": tail,
            }
        )

    return {"skipped": False, "passed": all_passed, "checks": results}


def judge_candidate(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    *,
    target: str,
    goal: str,
    hypothesis: str,
    profile: str = "avx2",
    op: str = "both",
    conformance_result: dict[str, Any],
) -> dict[str, Any]:
    """Evaluate Tiered Pareto Judge (Primary Gain + Guardrails + Conformance)."""
    base_benches = {
        prof: _alias_legacy_map(
            baseline["benchmarks"][prof]["benchmarks"],
            candidate["benchmarks"][prof]["benchmarks"],
        )
        for prof in ("avx2", "swar")
    }
    cand_benches = {
        prof: candidate["benchmarks"][prof]["benchmarks"]
        for prof in ("avx2", "swar")
    }
    all_keys = sorted(set(base_benches["avx2"].keys()) & set(cand_benches["avx2"].keys()))
    target_keys = _resolve_target_bench_keys(all_keys, target, goal)
    target_key_set = set(target_keys)

    profiles_to_check = ["avx2", "swar"] if profile == "both" else [profile]
    ops_to_check = ["dec", "enc"] if op == "both" else [op]

    # ------------------------------------------------------------------
    # Gate 1: Primary Gain
    # ------------------------------------------------------------------
    primary_details: list[dict[str, Any]] = []
    primary_passed = False
    primary_reasons: list[str] = []

    if goal == "latency":
        any_met = False
        any_regressed = False
        for prof in profiles_to_check:
            b_map = base_benches[prof]
            c_map = cand_benches[prof]
            for k in target_keys:
                for cur_op in ops_to_check:
                    bs = b_map[k].get(cur_op)
                    cs = c_map[k].get(cur_op)
                    if not isinstance(bs, dict) or not isinstance(cs, dict):
                        continue
                    b_ns = float(bs["median_ns"])
                    c_ns = float(cs["median_ns"])
                    improvement_pct = ((b_ns - c_ns) / b_ns) * 100.0 if b_ns > 0 else 0.0
                    max_iqr = max(float(bs.get("iqr_pct", 0.0)), float(cs.get("iqr_pct", 0.0)))
                    limit_pct = max(GUARDRAIL_MIN_REGRESSION_FLOOR_PCT, GUARDRAIL_IQR_MULTIPLIER * max_iqr)
                    met = improvement_pct >= PRIMARY_LATENCY_GAIN_PCT
                    regressed = (-improvement_pct) > limit_pct
                    if met:
                        any_met = True
                    if regressed:
                        any_regressed = True
                    primary_details.append(
                        {
                            "profile": prof,
                            "key": k,
                            "op": cur_op,
                            "base_ns": b_ns,
                            "cand_ns": c_ns,
                            "improvement_pct": round(improvement_pct, 2),
                            "met_threshold": met,
                            "regressed": regressed,
                        }
                    )
        primary_passed = any_met and not any_regressed
        if not any_met:
            primary_reasons.append(
                f"No targeted ({target}) op improved median latency by >= {PRIMARY_LATENCY_GAIN_PCT:.1f}%."
            )
        if any_regressed:
            primary_reasons.append(
                f"At least one targeted ({target}) op regressed beyond noise-aware guardrail."
            )
    elif goal == "size":
        c_mods = candidate["asm_profile"]["linked_avx2"]["modules"]
        b_mods = _alias_legacy_map(baseline["asm_profile"]["linked_avx2"]["modules"], c_mods)
        target_mods = _resolve_target_modules(list(c_mods.keys()), target)
        if not target_mods:
            primary_reasons.append(f"Target {target!r} did not match any linked module for --goal size.")
        else:
            size_met = False
            for m in target_mods:
                bt = int(b_mods[m]["text"])
                ct = int(c_mods[m]["text"])
                shrink_pct = ((bt - ct) / bt) * 100.0 if bt > 0 else 0.0
                met = shrink_pct >= PRIMARY_SIZE_SHRINK_PCT
                if met:
                    size_met = True
                primary_details.append(
                    {
                        "module": m,
                        "base_text_bytes": bt,
                        "cand_text_bytes": ct,
                        "shrink_pct": round(shrink_pct, 2),
                        "met_threshold": met,
                    }
                )
            lat_ok = True
            for k in target_keys:
                for cur_op in ("dec", "enc"):
                    bs = base_benches["avx2"][k].get(cur_op)
                    cs = cand_benches["avx2"][k].get(cur_op)
                    if not isinstance(bs, dict) or not isinstance(cs, dict):
                        continue
                    delta_pct = _pct_change(float(bs["median_ns"]), float(cs["median_ns"]))
                    if delta_pct > PRIMARY_SIZE_MAX_LATENCY_REGRESSION_PCT:
                        lat_ok = False
                        primary_reasons.append(
                            f"Target latency {k}.{cur_op} regressed {delta_pct:+.2f}% (> +{PRIMARY_SIZE_MAX_LATENCY_REGRESSION_PCT:.1f}%)."
                        )
            if not size_met:
                primary_reasons.append(
                    f"Target module(s) {target_mods} linked .text shrink < {PRIMARY_SIZE_SHRINK_PCT:.1f}%."
                )
            primary_passed = size_met and lat_ok
    else:
        raise ValueError(f"Unsupported goal: {goal!r}")

    # ------------------------------------------------------------------
    # Gate 2: Guardrail Check (Non-Target Regressions + s1ap_hybrid Footprint)
    # ------------------------------------------------------------------
    regressions: list[dict[str, Any]] = []
    for prof in ("avx2", "swar"):
        b_map = base_benches[prof]
        c_map = cand_benches[prof]
        for k in all_keys:
            if k in target_key_set:
                continue
            for cur_op in ("dec", "enc"):
                bs = b_map[k].get(cur_op)
                cs = c_map[k].get(cur_op)
                if not isinstance(bs, dict) or not isinstance(cs, dict):
                    continue
                b_ns = float(bs["median_ns"])
                c_ns = float(cs["median_ns"])
                reg_pct = _pct_change(b_ns, c_ns)
                max_iqr = max(float(bs.get("iqr_pct", 0.0)), float(cs.get("iqr_pct", 0.0)))
                limit_pct = max(GUARDRAIL_MIN_REGRESSION_FLOOR_PCT, GUARDRAIL_IQR_MULTIPLIER * max_iqr)
                if reg_pct > limit_pct:
                    regressions.append(
                        {
                            "profile": prof,
                            "key": k,
                            "op": cur_op,
                            "base_ns": b_ns,
                            "cand_ns": c_ns,
                            "regression_pct": round(reg_pct, 2),
                            "allowed_pct": round(limit_pct, 2),
                            "max_iqr_pct": round(max_iqr, 2),
                        }
                    )

    c_mods_g = candidate["asm_profile"]["linked_avx2"]["modules"]
    b_mods_g = _alias_legacy_map(baseline["asm_profile"]["linked_avx2"]["modules"], c_mods_g)
    guided_key = "s1ap_guided" if "s1ap_guided" in c_mods_g else "s1ap_hybrid"
    b_hyb = int(b_mods_g[guided_key]["total"])
    c_hyb = int(c_mods_g[guided_key]["total"])
    hyb_growth_pct = _pct_change(b_hyb, c_hyb)
    hyb_ok = hyb_growth_pct <= GUARDRAIL_HYBRID_FOOTPRINT_MAX_GROWTH_PCT

    guardrail_reasons: list[str] = []
    if regressions:
        guardrail_reasons.append(f"{len(regressions)} non-target benchmark regression(s) exceeded noise-aware floor.")
    if not hyb_ok:
        guardrail_reasons.append(
            f"{guided_key} linked .text+.rodata grew {hyb_growth_pct:+.2f}% (> +{GUARDRAIL_HYBRID_FOOTPRINT_MAX_GROWTH_PCT:.1f}%)."
        )
    guardrail_passed = (len(regressions) == 0) and hyb_ok

    # ------------------------------------------------------------------
    # Final Verdict
    # ------------------------------------------------------------------
    conformance_passed = bool(conformance_result.get("passed", False))
    keep = primary_passed and guardrail_passed and conformance_passed
    reasons: list[str] = []
    if keep:
        reasons.append("Primary goal met, all noise-aware guardrails passed, and conformance gate green.")
    else:
        reasons.extend(primary_reasons)
        reasons.extend(guardrail_reasons)
        if not conformance_passed:
            failed_checks = [c["name"] for c in conformance_result.get("checks", []) if not c["passed"]]
            reasons.append(f"Conformance gate failed: {', '.join(failed_checks)}.")

    return {
        "decision": "KEEP" if keep else "REVERT",
        "target": target,
        "goal": goal,
        "profile": profile,
        "op": op,
        "hypothesis": hypothesis,
        "target_keys": target_keys,
        "primary_gain": {
            "passed": primary_passed,
            "details": primary_details,
            "reasons": primary_reasons,
        },
        "guardrails": {
            "passed": guardrail_passed,
            "non_target_regressions": regressions,
            "s1ap_guided_footprint": {
                "base_total_bytes": b_hyb,
                "cand_total_bytes": c_hyb,
                "growth_pct": round(hyb_growth_pct, 2),
                "max_allowed_pct": GUARDRAIL_HYBRID_FOOTPRINT_MAX_GROWTH_PCT,
                "passed": hyb_ok,
            },
            "reasons": guardrail_reasons,
        },
        "conformance": conformance_result,
        "reasons": reasons,
    }


def format_comparison(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    *,
    markdown: bool = False,
) -> str:
    """Render side-by-side latency, throughput, noise, footprint, and ASM diff report."""
    lines: list[str] = []
    b_meta = baseline.get("metadata", {})
    c_meta = candidate.get("metadata", {})
    lines.append(
        f"Baseline: {b_meta.get('git_commit', '?')} ({b_meta.get('timestamp_utc', '?')})  vs  "
        f"Candidate: {c_meta.get('git_commit', '?')} ({c_meta.get('timestamp_utc', '?')})"
    )

    for prof, title in (("avx2", "AVX2+BMI2"), ("swar", "SWAR")):
        lines.append("")
        lines.append(f"### Benchmark Latency & Throughput Delta (`{title}`)")
        c_map = candidate["benchmarks"][prof]["benchmarks"]
        b_map = _alias_legacy_map(baseline["benchmarks"][prof]["benchmarks"], c_map)
        keys = [k for k in c_map.keys() if k in b_map]
        if markdown:
            lines.append(
                "| Benchmark | Bytes | Base Dec (ns) | Cand Dec (ns) | Dec Delta | Base Enc (ns) | Cand Enc (ns) | Enc Delta | Cand IQR% |"
            )
            lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
        else:
            lines.append(
                f"{'Benchmark':<30} {'B':>5} | {'BaseDec':>8} {'CandDec':>8} {'Delta':>8} | "
                f"{'BaseEnc':>8} {'CandEnc':>8} {'Delta':>8} | {'IQR%':>6}"
            )
            lines.append("-" * 104)

        for k in keys:
            be, ce = b_map[k], c_map[k]
            wb = float(ce.get("wire_bytes", 0.0))
            b_dec = float(be["dec"]["median_ns"])
            c_dec = float(ce["dec"]["median_ns"])
            d_dec = _pct_change(b_dec, c_dec)
            iqr = _max_entry_iqr(ce)
            noisy_mark = "*" if _is_entry_noisy(ce) else ""

            if isinstance(be.get("enc"), dict) and isinstance(ce.get("enc"), dict):
                b_enc = float(be["enc"]["median_ns"])
                c_enc = float(ce["enc"]["median_ns"])
                d_enc = _pct_change(b_enc, c_enc)
                b_enc_s, c_enc_s, d_enc_s = f"{b_enc:.2f}", f"{c_enc:.2f}", f"{d_enc:+.1f}%"
            else:
                b_enc_s, c_enc_s, d_enc_s = "-", "-", "-"

            wb_s = f"{wb:.0f}" if abs(wb - round(wb)) < 1e-6 else f"{wb:.2f}"
            if markdown:
                lines.append(
                    f"| `{k}` | {wb_s} | {b_dec:.2f} | {c_dec:.2f} | {d_dec:+.1f}% | "
                    f"{b_enc_s} | {c_enc_s} | {d_enc_s} | {iqr:.1f}%{noisy_mark} |"
                )
            else:
                lines.append(
                    f"{k:<30} {wb_s:>5} | {b_dec:>8.2f} {c_dec:>8.2f} {d_dec:>+7.1f}% | "
                    f"{b_enc_s:>8} {c_enc_s:>8} {d_enc_s:>8} | {iqr:>5.1f}{noisy_mark}"
                )

    lines.append("")
    lines.append(asm_profile.format_asm_diff(baseline, candidate, markdown=markdown))
    return "\n".join(lines)


def _format_baseline_summary(snap: dict[str, Any]) -> str:
    """Render concise baseline executive summary."""
    lines: list[str] = []
    meta = snap["metadata"]
    lines.append(
        f"=== vasn Snapshot Summary (commit={meta['git_commit']}, "
        f"wall={meta['wall_seconds']}s, cpu={meta['cpu_model']}) ==="
    )
    avx2_b = snap["benchmarks"]["avx2"]["benchmarks"]
    noisy = [k for k, v in avx2_b.items() if _is_entry_noisy(v)]
    lines.append(f"Benchmarks collected: {len(avx2_b)} (AVX2 noisy after retry: {len(noisy)})")

    key_highlights = [
        "s1ap_35b_guided",
        "s1ap_117b_init_ue_guided",
        "s1ap_186b_guided",
        "s1ap_546b_init_ctx_guided",
        "s1ap_1148b_ho_req_guided",
        "s1ap_mix_guided",
        "lte_ulccch_6b_full",
        "lte_sib1_31b_guided",
        "lte_meas_rpt_77b_guided",
        "lte_ue_cap_250b_guided",
        "lte_reconfig_452b_guided",
        "lte_biz_mix_guided",
        "nr_ulccch_6b_full",
        "nr_sib1_75b_guided",
        "nr_meas_rpt_321b_guided",
        "nr_cell_group_611b_guided",
        "nr_reconfig_908b_guided",
        "nr_ue_cap_1323b_guided",
        "nr_biz_mix_guided",
        "mini_batch_32x10b_full",
        "mini_batch_struct_32x24b_auto",
        "mini_sparse_opt16_auto",
        "simd_batch_int_32x10b_off5",
        "simd_bit_copy_64b_unaligned",
        "simd_preamble_64b",
    ]
    lines.append("")
    lines.append(f"{'Key (AVX2+BMI2)':<32} {'Dec ns':>9} {'Dec Gbps':>9} {'Enc ns':>9} {'Enc Gbps':>9} {'IQR%':>6}")
    lines.append("-" * 80)
    for k in key_highlights:
        e = avx2_b.get(k)
        if not e:
            continue
        dec = e["dec"]
        enc = e.get("enc")
        enc_ns = f"{enc['median_ns']:.2f}" if isinstance(enc, dict) else "-"
        enc_gbps = f"{enc['gbps']:.2f}" if isinstance(enc, dict) else "-"
        lines.append(
            f"{k:<32} {dec['median_ns']:>9.2f} {dec['gbps']:>9.2f} {enc_ns:>9} {enc_gbps:>9} {_max_entry_iqr(e):>5.1f}%"
        )

    mods = snap["asm_profile"]["linked_avx2"]["modules"]
    lines.append("")
    lines.append(
        "Linked AVX2 .T (bytes): "
        + ", ".join(
            f"{m}={mods[m]['text']:,}"
            for m in (
                "s1ap_table", "s1ap_guided", "s1ap_full",
                "lte_biz_table", "lte_biz_auto", "lte_biz_guided",
                "nr_biz_table", "nr_biz_auto", "nr_biz_guided",
            )
            if m in mods
        )
    )
    isa = snap["asm_profile"]["simd_isa_audit"]
    lines.append(
        "libvasn_simd.rlib ISA ops: "
        f"AVX2+BMI2={isa['x86_64_avx2_bmi2']['total']}, "
        f"NEON={isa['aarch64_neon']['total']}, "
        f"SVE={isa['aarch64_sve']['total']}, "
        f"AVX-512={isa['x86_64_avx512'].get('avx512_specific_total', 0)} (total vec={isa['x86_64_avx512']['total']})"
    )
    return "\n".join(lines)


def append_to_ledger(
    *,
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    entry_id: int,
    title: str,
    target_pdu: str,
    hypothesis: str,
    decision: str,
    notes: str,
    ledger_path: Path,
) -> None:
    """Append a formatted ledger row and detailed iteration section to `docs/perf-ledger.md`."""
    content = ledger_path.read_text(encoding="utf-8")
    c_meta = candidate.get("metadata", {})
    date_str = str(c_meta.get("timestamp_utc", ""))[:10] or datetime.now(timezone.utc).strftime("%Y-%m-%d")
    commit = c_meta.get("git_commit", "unknown")

    # Summarize primary latency & footprint deltas from verdict (if present) or s1ap_guided.
    verdict = candidate.get("verdict")
    lat_summary = "See detailed section"
    tp_summary = "See detailed section"
    if isinstance(verdict, dict) and verdict.get("primary_gain", {}).get("details"):
        details = [d for d in verdict["primary_gain"]["details"] if "base_ns" in d]
        if details:
            met = [d for d in details if d.get("met_threshold")]
            pool = met if met else details
            d0 = max(pool, key=lambda d: float(d.get("improvement_pct", 0.0)))
            lat_summary = (
                f"`{d0['key']}.{d0['op']}`: `{d0['base_ns']:.2f}` -> `{d0['cand_ns']:.2f}` "
                f"(`{-d0['improvement_pct']:+.1f}%`)"
            )
            cand_entry = candidate["benchmarks"][d0["profile"]]["benchmarks"][d0["key"]][d0["op"]]
            tp_summary = f"`{cand_entry['mpps']:.2f} Mpps / {cand_entry['gbps']:.2f} Gbps`"

    c_mods = candidate["asm_profile"]["linked_avx2"]["modules"]
    b_mods = _alias_legacy_map(baseline["asm_profile"]["linked_avx2"]["modules"], c_mods)
    guided_mod = "s1ap_guided" if "s1ap_guided" in c_mods else "s1ap_hybrid"
    b_hyb = b_mods[guided_mod]["total"]
    c_hyb = c_mods[guided_mod]["total"]
    table_mod = "s1ap_table" if "s1ap_table" in c_mods else "s1ap_t0"
    b_tbl = b_mods.get(table_mod, b_mods.get("s1ap_t0", {"text": 0}))["text"]
    c_tbl = c_mods[table_mod]["text"]
    fp_summary = (
        f"`{table_mod}` `.T` `{b_tbl:,}`->`{c_tbl:,}`; `{guided_mod}` tot `{b_hyb:,}`->`{c_hyb:,}` "
        f"(`{_pct_change(b_hyb, c_hyb):+.1f}%`)"
    )

    isa = candidate["asm_profile"]["simd_isa_audit"]
    asm_note = (
        f"AVX2={isa['x86_64_avx2_bmi2']['total']}, NEON={isa['aarch64_neon']['total']}, "
        f"SVE={isa['aarch64_sve']['total']}, AVX512={isa['x86_64_avx512'].get('avx512_specific_total', 0)}"
    )
    conf_note = "PASS"
    if isinstance(verdict, dict):
        conf = verdict.get("conformance", {})
        if conf.get("skipped"):
            conf_note = "Skipped (`--skip-conformance`)"
        elif conf.get("passed"):
            conf_note = "PASS (`test` + `clippy` + `qemu-aarch64` NEON/SVE + `tshark`)"
        else:
            conf_note = "FAIL"

    table_row = (
        f"| {date_str} | `{commit}` | {target_pdu} | **Entry #{entry_id}**: {hypothesis} | "
        f"{lat_summary} | {tp_summary} | {fp_summary} | {asm_note} | {conf_note} | **{decision}** |"
    )

    # Insert table row immediately after the last table line (no stray blank lines breaking GFM).
    marker = "\n---\n\n## Detailed Iteration Notes"
    marker_idx = content.find(marker)
    if marker_idx < 0:
        raise RuntimeError(f"Could not find ledger table separator in {ledger_path}")
    prefix = content[:marker_idx].rstrip("\n")
    suffix = content[marker_idx:]
    content = f"{prefix}\n{table_row}\n{suffix}"

    diff_md = format_comparison(baseline, candidate, markdown=True)
    detail_block = (
        f"\n### Entry #{entry_id} — {date_str} — {title} (`{commit}`)\n\n"
        f"- **Target PDU / Corpus**: {target_pdu}\n"
        f"- **Hypothesis**: {hypothesis}\n"
        f"- **Conformance Gate**: {conf_note}\n"
        f"- **Decision**: **{decision}**\n"
        + (f"- **Notes**: {notes}\n" if notes else "")
        + f"\n{diff_md}\n"
    )

    template_marker = "\n<!--\n### YYYY-MM-DD"
    if template_marker in content:
        content = content.replace(template_marker, f"{detail_block}\n{template_marker.lstrip()}", 1)
    else:
        content = content.rstrip() + "\n" + detail_block

    ledger_path.write_text(content, encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="vasn Performance Self-Evolution Orchestrator & Tiered Pareto Judge."
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    # 1. baseline
    p_base = sub.add_parser("baseline", help="Build & measure full canonical baseline snapshot.")
    p_base.add_argument("--out", type=Path, default=DEFAULT_BASELINE_PATH, help="Output JSON snapshot path.")
    p_base.add_argument("--build-dir", type=Path, default=DEFAULT_BUILD_DIR, help="Isolated build dir.")
    p_base.add_argument("--keep-tmp", action="store_true", help="Keep isolated build directory after run.")
    p_base.add_argument("--resume-build", action="store_true", help="Reuse up-to-date generated .rs/.rlib artifacts in --build-dir.")
    p_base.add_argument("--skip-optional-isa", action="store_true", help="Skip SVE & AVX-512 ISA audits.")

    # 2. run
    p_run = sub.add_parser("run", help="Evaluate candidate against baseline via Tiered Pareto Judge.")
    p_run.add_argument("--target", required=True, help="Target benchmark key/prefix or module name.")
    p_run.add_argument("--goal", choices=("latency", "size"), required=True, help="Optimization goal.")
    p_run.add_argument("--hypothesis", required=True, help="Optimization hypothesis string.")
    p_run.add_argument("--profile", choices=("avx2", "swar", "both"), default="avx2", help="Primary profile for latency gate.")
    p_run.add_argument("--op", choices=("dec", "enc", "both"), default="both", help="Primary op for latency gate.")
    p_run.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE_PATH, help="Baseline snapshot JSON.")
    p_run.add_argument("--out", type=Path, help="Optional candidate snapshot JSON output path.")
    p_run.add_argument("--build-dir", type=Path, default=DEFAULT_BUILD_DIR, help="Isolated build dir.")
    p_run.add_argument("--keep-tmp", action="store_true", help="Keep isolated build directory after run.")
    p_run.add_argument("--resume-build", action="store_true", help="Reuse up-to-date generated .rs/.rlib artifacts in --build-dir.")
    p_run.add_argument("--skip-optional-isa", action="store_true", help="Skip SVE & AVX-512 ISA audits.")
    conf_grp = p_run.add_mutually_exclusive_group()
    conf_grp.add_argument("--conformance", dest="conformance", action="store_true", default=True, help="Run full conformance gate (default).")
    conf_grp.add_argument("--skip-conformance", dest="conformance", action="store_false", help="Skip conformance gate (fast local iteration only).")

    # 3. compare
    p_cmp = sub.add_parser("compare", help="Compare two snapshot JSON files side-by-side.")
    p_cmp.add_argument("baseline", type=Path, help="Baseline snapshot JSON.")
    p_cmp.add_argument("candidate", type=Path, help="Candidate snapshot JSON.")
    p_cmp.add_argument("--markdown", action="store_true", help="Format tables as GitHub-flavored Markdown.")
    p_cmp.add_argument("--json", action="store_true", help="Output compact comparison summary JSON.")

    # 4. append-ledger
    p_led = sub.add_parser("append-ledger", help="Append formatted optimization entry to docs/perf-ledger.md.")
    p_led.add_argument("--baseline", type=Path, required=True, help="Baseline snapshot JSON.")
    p_led.add_argument("--candidate", type=Path, required=True, help="Candidate snapshot JSON.")
    p_led.add_argument("--id", type=int, required=True, help="Ledger entry number (e.g. 1, 2, ...).")
    p_led.add_argument("--title", required=True, help="Short entry title.")
    p_led.add_argument("--target-pdu", required=True, help="Target PDU / corpus label.")
    p_led.add_argument("--hypothesis", required=True, help="Optimization hypothesis.")
    p_led.add_argument("--decision", choices=("Keep", "Revert", "Baseline"), required=True, help="Decision.")
    p_led.add_argument("--notes", default="", help="Optional rationale notes.")
    p_led.add_argument("--ledger", type=Path, default=DEFAULT_LEDGER_PATH, help="Ledger markdown path.")

    args = parser.parse_args(argv)

    if args.cmd == "baseline":
        snap = collect_snapshot(
            build_dir=args.build_dir,
            keep_tmp=args.keep_tmp,
            include_optional_isa=not args.skip_optional_isa,
            resume_build=args.resume_build,
        )
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(snap, indent=2) + "\n", encoding="utf-8")
        print(_format_baseline_summary(snap))
        print(f"\nSaved canonical baseline snapshot to: {args.out}")
        return 0

    if args.cmd == "run":
        if not args.baseline.exists():
            raise SystemExit(f"Baseline snapshot not found: {args.baseline}")
        baseline_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        candidate_doc = collect_snapshot(
            build_dir=args.build_dir,
            keep_tmp=args.keep_tmp,
            include_optional_isa=not args.skip_optional_isa,
            resume_build=args.resume_build,
        )
        if args.conformance:
            conformance_res = run_conformance_gate()
        else:
            conformance_res = {"skipped": True, "passed": True, "checks": []}

        verdict = judge_candidate(
            baseline_doc,
            candidate_doc,
            target=args.target,
            goal=args.goal,
            hypothesis=args.hypothesis,
            profile=args.profile,
            op=args.op,
            conformance_result=conformance_res,
        )
        candidate_doc["verdict"] = verdict
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(candidate_doc, indent=2) + "\n", encoding="utf-8")

        print("=== Tiered Pareto Judge Verdict (JSON) ===")
        print(json.dumps(verdict, indent=2))
        print("\n=== Side-by-Side Comparison ===")
        print(format_comparison(baseline_doc, candidate_doc, markdown=True))
        return 0 if verdict["decision"] == "KEEP" else 2

    if args.cmd == "compare":
        base_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        cand_doc = json.loads(args.candidate.read_text(encoding="utf-8"))
        if args.json:
            c_avx2 = cand_doc["benchmarks"]["avx2"]["benchmarks"]
            b_avx2 = _alias_legacy_map(base_doc["benchmarks"]["avx2"]["benchmarks"], c_avx2)
            c_mods = cand_doc["asm_profile"]["linked_avx2"]["modules"]
            b_mods = _alias_legacy_map(base_doc["asm_profile"]["linked_avx2"]["modules"], c_mods)
            summary = {
                "baseline_commit": base_doc.get("metadata", {}).get("git_commit"),
                "candidate_commit": cand_doc.get("metadata", {}).get("git_commit"),
                "avx2_deltas_pct": {
                    k: {
                        "dec_pct": round(
                            _pct_change(
                                float(b_avx2[k]["dec"]["median_ns"]),
                                float(c_avx2[k]["dec"]["median_ns"]),
                            ),
                            2,
                        ),
                        "enc_pct": (
                            round(
                                _pct_change(
                                    float(b_avx2[k]["enc"]["median_ns"]),
                                    float(c_avx2[k]["enc"]["median_ns"]),
                                ),
                                2,
                            )
                            if isinstance(b_avx2[k].get("enc"), dict)
                            and isinstance(c_avx2[k].get("enc"), dict)
                            else None
                        ),
                    }
                    for k in c_avx2
                    if k in b_avx2
                },
                "linked_avx2_text_deltas_pct": {
                    m: round(
                        _pct_change(
                            float(b_mods[m]["text"]),
                            float(c_mods[m]["text"]),
                        ),
                        2,
                    )
                    for m in c_mods
                    if m in b_mods
                },
            }
            print(json.dumps(summary, indent=2))
        else:
            print(format_comparison(base_doc, cand_doc, markdown=args.markdown))
        return 0

    if args.cmd == "append-ledger":
        base_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        cand_doc = json.loads(args.candidate.read_text(encoding="utf-8"))
        append_to_ledger(
            baseline=base_doc,
            candidate=cand_doc,
            entry_id=args.id,
            title=args.title,
            target_pdu=args.target_pdu,
            hypothesis=args.hypothesis,
            decision=args.decision,
            notes=args.notes,
            ledger_path=args.ledger,
        )
        print(f"Appended Entry #{args.id} ({args.decision}) to {args.ledger}")
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
