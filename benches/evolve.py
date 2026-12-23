#!/usr/bin/env python3
"""Automated Performance Self-Evolution Orchestrator & Tiered Pareto Judge for `vasn` (v2).

Pure Python 3 standard library (zero external dependencies). Implements `AGENTS.md §8.3`
on the LTE Live-Traffic Baseline (`benches/lte-live-traffic/`, 3 scenes × 4 replays × 3 tiers = 36
benchmarks across full-channel LTE-RRC + flattened S1AP + flattened X2AP) plus the 11 `vasn-simd`
operator microkernels (47 canonical benchmarks total):

  - `baseline`: Isolated multi-ISA build (SWAR, AVX2+BMI2, optional aarch64 NEON/SVE & AVX-512),
    hash-cached live-traffic corpus generation, per-tier binary execution (`bench_{table,auto,guided}`
    + `bench_simd`), 11-round stats with 1x noisy retry, and deep ASM/footprint profiling -> JSON.
  - `run`: Measures a candidate working tree against a baseline snapshot, evaluates the Tiered
    Pareto Judge (Primary Gain + Noise-Aware Guardrails across all 47 keys + 3-stack `guided`
    footprint guardrails + Full Conformance Gate), and emits `KEEP` (exit 0) / `REVERT` (exit 2).
  - `compare`: Side-by-side latency, throughput, `AVX2/SWAR` speedup, `BumpArena` telemetry,
    footprint, and deep ASM comparison between two snapshots.
  - `drilldown`: Message-level latency, weighted CPU share, size-bucket, and `BumpArena` drilldown
    (with optional `--compare` regression ranking and `--outer-only` outer-vs-deep attribution).
  - `append-ledger`: Appends formatted v2 optimization entries into `docs/perf-ledger.md`.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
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

SCHEMA_VERSION = 2
DEFAULT_BUILD_DIR = Path(os.environ.get("VASN_EVOLVE_DIR", "/tmp/vasn_evolve_build"))
DEFAULT_TRAFFIC_CACHE_DIR = Path(os.environ.get("VASN_TRAFFIC_CACHE", "/tmp/vasn_evolve_traffic_cache"))
DEFAULT_BASELINE_PATH = SCRIPT_DIR / "snapshots" / "baseline.json"
DEFAULT_LEDGER_PATH = REPO_ROOT / "docs" / "perf-ledger.md"
PROFILES_DIR = SCRIPT_DIR / "profiles"
LIVE_TRAFFIC_DIR = SCRIPT_DIR / "lte-live-traffic"

TIERS: tuple[str, ...] = asm_profile.TIERS
SCENES: tuple[str, ...] = ("urban_macro", "high_mobility", "endc_anchor")
IFACES: tuple[str, ...] = ("lte_rrc", "s1ap", "x2ap", "all")
GUARDED_FOOTPRINT_MODS: tuple[str, ...] = ("lte_rrc_guided", "s1ap_guided", "x2ap_guided")

# Tiered Pareto Judge thresholds
PRIMARY_LATENCY_GAIN_PCT = 3.0
PRIMARY_SIZE_SHRINK_PCT = 15.0
PRIMARY_SIZE_MAX_LATENCY_REGRESSION_PCT = 1.0
GUARDRAIL_MIN_REGRESSION_FLOOR_PCT = 2.0
GUARDRAIL_IQR_MULTIPLIER = 1.5
GUARDRAIL_GUIDED_FOOTPRINT_MAX_GROWTH_PCT = 5.0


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


def _resolve_schema_dir(protocol: str) -> Path:
    """Prefer repo-bundled 3GPP Rel-17 schemas with fallback to gitignored `.specs/3gpp/`."""
    bundled = REPO_ROOT / "vasn-desktop" / "src-tauri" / "resources" / "protocols" / protocol
    if bundled.is_dir() and any(bundled.glob("*.asn")):
        return bundled
    specs = REPO_ROOT / ".specs" / "3gpp" / protocol
    if specs.is_dir() and any(specs.glob("*.asn")):
        return specs
    raise FileNotFoundError(
        f"3GPP ASN.1 schemas for '{protocol}' not found in {bundled} or {specs}."
    )


def _compute_traffic_fingerprint() -> str:
    """Hash all generator sources & configs so cached TSVs auto-invalidate on any edit."""
    h = hashlib.sha256()
    paths: list[Path] = [LIVE_TRAFFIC_DIR / "lte_corpus_gen.py"]
    for sub in ("config", "src"):
        paths.extend(sorted((LIVE_TRAFFIC_DIR / sub).rglob("*")))
    for p in paths:
        if p.is_file() and "__pycache__" not in p.parts:
            h.update(str(p.relative_to(LIVE_TRAFFIC_DIR)).encode())
            h.update(p.read_bytes())
    return h.hexdigest()[:20]


def ensure_live_traffic_tsv(
    cache_dir: Path,
    tracer_cli: Path,
    *,
    force_regen: bool = False,
) -> Path:
    """Ensure `corpus.tsv` & `schedules.tsv` exist in `cache_dir` (auto-cached by config hash)."""
    fp = _compute_traffic_fingerprint()
    fp_file = cache_dir / "manifest.sha256"
    corpus_tsv = cache_dir / "corpus.tsv"
    sched_tsv = cache_dir / "schedules.tsv"

    if (
        not force_regen
        and fp_file.exists()
        and corpus_tsv.exists()
        and sched_tsv.exists()
        and fp_file.read_text(encoding="utf-8").strip() == fp
    ):
        _log(f"[traffic] Reusing cached LTE live-traffic TSVs ({cache_dir}, hash={fp})")
        return cache_dir

    _log(f"[traffic] Generating LTE live-traffic corpus & weighted schedules -> {cache_dir}...")
    cache_dir.mkdir(parents=True, exist_ok=True)
    _run(
        [
            sys.executable,
            str(LIVE_TRAFFIC_DIR / "lte_corpus_gen.py"),
            "--vasn-bin",
            str(tracer_cli),
            "generate",
            "--no-hex",
            "--out-dir",
            str(cache_dir),
        ],
        cwd=REPO_ROOT,
    )

    corpus = json.loads((cache_dir / "corpus_lte_v2.json").read_text(encoding="utf-8"))
    key_to_idx = {e["key"]: i for i, e in enumerate(corpus)}
    corpus_tsv.write_text(
        "\n".join(
            f"{i}\t{e['key']}\t{e['protocol']}\t{e['root_type']}\t{e['size_bucket']}\t"
            f"{e.get('ue_profile') or '-'}\t{e['hex']}"
            for i, e in enumerate(corpus)
        )
        + "\n",
        encoding="utf-8",
    )

    sched_lines: list[str] = []
    # Deterministic scene & interface order
    scene_order = ("lte_urban_macro", "lte_high_mobility", "lte_endc_anchor")
    iface_order = ("lte-rrc", "s1ap", "x2ap", "all_interfaces")
    for scene in scene_order:
        sp = cache_dir / "schedules" / f"{scene}_schedule.json"
        if not sp.exists():
            continue
        sd = json.loads(sp.read_text(encoding="utf-8"))
        for iface in iface_order:
            keys = sd["schedules"].get(iface)
            if not keys:
                continue
            idxs = ",".join(str(key_to_idx[k]) for k in keys)
            avg_b = (
                sd["interfaces"][iface]["weighted_avg_bytes"]
                if iface in sd.get("interfaces", {})
                else sd["summary"]["weighted_avg_bytes_per_msg"]
            )
            sched_lines.append(f"{scene}\t{iface}\t{avg_b:.2f}\t{idxs}")
    sched_tsv.write_text("\n".join(sched_lines) + "\n", encoding="utf-8")
    fp_file.write_text(fp + "\n", encoding="utf-8")
    return cache_dir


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
        k, v = k.strip(), v.strip()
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
    tiers: tuple[str, ...] = TIERS,
    include_optional_isa: bool = True,
    resume_build: bool = False,
    build_simd: bool = True,
    traffic_cache_dir: Path = DEFAULT_TRAFFIC_CACHE_DIR,
    force_regen_traffic: bool = False,
) -> dict[str, Any]:
    """Compile runtimes, prepare live-traffic TSVs, generate 9 crates, and link per-tier binaries."""
    if build_dir.exists() and not resume_build:
        shutil.rmtree(build_dir)
    for sub in ("gen", "swar_mods", "avx2_mods"):
        (build_dir / sub).mkdir(parents=True, exist_ok=True)

    isa_build_status: dict[str, str] = {}
    manifest = str(REPO_ROOT / "Cargo.toml")

    _log("[1/6] Building release runtime rlibs (x86_64 SWAR) + vasn-compiler-cli + vasn-tracer-cli...")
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
            "-p",
            "vasn-tracer-cli",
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
    tracer_cli = build_dir / "target_swar" / "release" / "vasn-tracer-cli"
    swar_deps = build_dir / "target_swar" / "release"
    avx2_deps = build_dir / "target_avx2" / "release"
    gen_dir = build_dir / "gen"

    # Prepare cached LTE live-traffic corpus & schedules
    traffic_dir = ensure_live_traffic_tsv(
        traffic_cache_dir, tracer_cli, force_regen=force_regen_traffic
    )

    proto_asn: dict[str, list[str]] = {
        "lte_rrc": sorted(str(p) for p in _resolve_schema_dir("lte-rrc").glob("*.asn")),
        "s1ap": sorted(str(p) for p in _resolve_schema_dir("s1ap").glob("*.asn")),
        "x2ap": sorted(str(p) for p in _resolve_schema_dir("x2ap").glob("*.asn")),
    }

    selected_mods = [m for m in asm_profile.GENERATED_MODS if m[2] in tiers]
    gen_jobs: list[list[str]] = []
    for mod_name, rule, _tier in selected_mods:
        proto = mod_name.rsplit("_", 1)[0]
        prof_path = PROFILES_DIR / f"{mod_name}.vasn-profile"
        if not prof_path.exists():
            raise FileNotFoundError(f"Missing declarative profile: {prof_path}")
        gen_jobs.append(
            [
                cli,
                "gen-rust",
                *proto_asn[proto],
                "--rule",
                rule,
                "--profile",
                str(prof_path),
                "--out",
                str(gen_dir / f"{mod_name}.rs"),
            ]
        )

    max_workers = min(4, os.cpu_count() or 2)
    gen_todo = [
        cmd
        for cmd in gen_jobs
        if not (resume_build and Path(cmd[-1]).exists() and Path(cmd[-1]).stat().st_size > 0)
    ]
    if gen_todo:
        _log(f"[3/6] Generating {len(gen_todo)}/{len(gen_jobs)} Rust codec modules via .vasn-profile (workers={max_workers})...")
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futs = [pool.submit(_run, cmd) for cmd in gen_todo]
            for f in as_completed(futs):
                f.result()
    else:
        _log(f"[3/6] Reusing {len(gen_jobs)} generated Rust codec modules (--resume-build)...")

    def compile_mod_cmd(isa: str, name: str, rule: str) -> list[str]:
        deps = swar_deps if isa == "swar" else avx2_deps
        out_dir = build_dir / ("swar_mods" if isa == "swar" else "avx2_mods")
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
        if isa == "avx2":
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

    def _is_rlib_fresh(isa: str, name: str) -> bool:
        if not resume_build:
            return False
        out_dir = build_dir / ("swar_mods" if isa == "swar" else "avx2_mods")
        rlib = out_dir / f"lib{name}.rlib"
        rs = gen_dir / f"{name}.rs"
        return rlib.exists() and rlib.stat().st_size > 0 and rlib.stat().st_mtime >= rs.stat().st_mtime

    sized_mods = sorted(
        selected_mods,
        key=lambda item: (gen_dir / f"{item[0]}.rs").stat().st_size,
        reverse=True,
    )
    compile_jobs = [
        compile_mod_cmd(isa, name, rule)
        for name, rule, _tier in sized_mods
        for isa in ("swar", "avx2")
        if not _is_rlib_fresh(isa, name)
    ]
    total_rlibs = len(sized_mods) * 2
    if compile_jobs:
        _log(f"[4/6] Compiling {len(compile_jobs)}/{total_rlibs} generated codec crates with rustc -O3 (workers={max_workers})...")
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futs = [pool.submit(_run, cmd) for cmd in compile_jobs]
            for f in as_completed(futs):
                f.result()
    else:
        _log(f"[4/6] Reusing all {total_rlibs} compiled codec .rlib artifacts (--resume-build)...")

    # Link per-tier drivers (`bench_{table,auto,guided}_{swar,avx2}`) + `bench_simd_{swar,avx2}`
    link_jobs: list[list[str]] = []
    tier_driver = str(SCRIPT_DIR / "bench_tier_driver.rs")
    simd_driver = str(SCRIPT_DIR / "bench_simd_driver.rs")

    for isa in ("swar", "avx2"):
        deps = swar_deps if isa == "swar" else avx2_deps
        mods_dir = build_dir / ("swar_mods" if isa == "swar" else "avx2_mods")
        isa_flags = ["-C", "target-feature=+avx2,+bmi2"] if isa == "avx2" else []

        for tier in tiers:
            out_bin = build_dir / f"bench_{tier}_{isa}"
            link_jobs.append(
                [
                    "rustc",
                    "--edition",
                    "2024",
                    "-C",
                    "opt-level=3",
                    "-D",
                    "warnings",
                    *isa_flags,
                    "-L",
                    f"dependency={deps}",
                    "--extern",
                    f"vasn_ir={deps / 'libvasn_ir.rlib'}",
                    "--extern",
                    f"vasn_simd={deps / 'libvasn_simd.rlib'}",
                    "--extern",
                    f"vasn_codec_aper={deps / 'libvasn_codec_aper.rlib'}",
                    "--extern",
                    f"vasn_codec_uper={deps / 'libvasn_codec_uper.rlib'}",
                    "--extern",
                    f"lte_rrc={mods_dir / f'liblte_rrc_{tier}.rlib'}",
                    "--extern",
                    f"s1ap={mods_dir / f'libs1ap_{tier}.rlib'}",
                    "--extern",
                    f"x2ap={mods_dir / f'libx2ap_{tier}.rlib'}",
                    tier_driver,
                    "-o",
                    str(out_bin),
                ]
            )
        if build_simd:
            link_jobs.append(
                [
                    "rustc",
                    "--edition",
                    "2024",
                    "-C",
                    "opt-level=3",
                    "-D",
                    "warnings",
                    *isa_flags,
                    "-L",
                    f"dependency={deps}",
                    "--extern",
                    f"vasn_simd={deps / 'libvasn_simd.rlib'}",
                    simd_driver,
                    "-o",
                    str(build_dir / f"bench_simd_{isa}"),
                ]
            )

    _log(f"[5/6] Linking {len(link_jobs)} isolated benchmark binaries (per-tier + simd, SWAR & AVX2+BMI2)...")
    with ThreadPoolExecutor(max_workers=max_workers) as pool:
        futs = [pool.submit(_run, cmd) for cmd in link_jobs]
        for f in as_completed(futs):
            f.result()

    return {"isa_build_status": isa_build_status, "traffic_dir": str(traffic_dir)}


def _is_entry_noisy(entry: dict[str, Any]) -> bool:
    dec_noisy = bool(entry.get("dec", {}).get("noisy", False))
    enc = entry.get("enc")
    enc_noisy = bool(enc.get("noisy", False)) if isinstance(enc, dict) else False
    return dec_noisy or enc_noisy


def _max_entry_iqr(entry: dict[str, Any]) -> float:
    dec_iqr = float(entry.get("dec", {}).get("iqr_pct", 0.0))
    enc = entry.get("enc")
    enc_iqr = float(enc.get("iqr_pct", 0.0)) if isinstance(enc, dict) else 0.0
    return max(dec_iqr, enc_iqr)


def _run_isa_benchmarks(
    build_dir: Path,
    traffic_dir: Path,
    isa: str,
    *,
    tiers: tuple[str, ...] = TIERS,
    include_simd: bool = True,
) -> dict[str, Any]:
    """Execute per-tier binaries + SIMD binary sequentially for one ISA with 1x noisy retry."""
    merged: dict[str, Any] = {}
    backend_name = ""
    rounds = 11
    noisy_thresh = 5.0

    def run_bin_with_retry(bin_path: Path, base_args: list[str], tag: str) -> dict[str, Any]:
        nonlocal backend_name, rounds, noisy_thresh
        _log(f"      Running {tag} ({bin_path.name})...")
        raw = _run([str(bin_path), *base_args, "--json"]).stdout
        data = json.loads(raw)
        backend_name = data.get("backend", backend_name)
        rounds = data.get("rounds", rounds)
        noisy_thresh = data.get("noisy_iqr_threshold_pct", noisy_thresh)
        benches = data.get("benchmarks", {})

        noisy_keys = [k for k, v in benches.items() if _is_entry_noisy(v)]
        if noisy_keys:
            _log(f"      Retrying {len(noisy_keys)} noisy benchmark(s) in {bin_path.name}: {', '.join(noisy_keys)}")
            retry_raw = _run([str(bin_path), *base_args, "--json", "--only", ",".join(noisy_keys)]).stdout
            retry_benches = json.loads(retry_raw).get("benchmarks", {})
            for k, cand in retry_benches.items():
                if k in benches and _max_entry_iqr(cand) < _max_entry_iqr(benches[k]):
                    benches[k] = cand
        return benches

    # Run per-tier LTE live-traffic binaries
    tier_results: dict[str, dict[str, Any]] = {}
    for tier in tiers:
        bin_path = build_dir / f"bench_{tier}_{isa}"
        tier_results[tier] = run_bin_with_retry(
            bin_path, ["--traffic-dir", str(traffic_dir), "--tier", tier], f"{isa}/{tier}"
        )

    # Canonical output order: scene -> iface -> tier
    for scene in SCENES:
        for iface in IFACES:
            for tier in tiers:
                k = f"{scene}_{iface}_{tier}"
                if k in tier_results.get(tier, {}):
                    merged[k] = tier_results[tier][k]

    # Run isolated SIMD microkernels
    if include_simd:
        simd_benches = run_bin_with_retry(build_dir / f"bench_simd_{isa}", [], f"{isa}/simd")
        merged.update(simd_benches)

    return {
        "backend": backend_name,
        "rounds": rounds,
        "noisy_iqr_threshold_pct": noisy_thresh,
        "benchmarks": merged,
    }


def collect_snapshot(
    *,
    build_dir: Path,
    tiers: tuple[str, ...] = TIERS,
    keep_tmp: bool = False,
    include_optional_isa: bool = True,
    resume_build: bool = False,
    traffic_cache_dir: Path = DEFAULT_TRAFFIC_CACHE_DIR,
    force_regen_traffic: bool = False,
) -> dict[str, Any]:
    """Build isolated workspace, run all SWAR + AVX2 benchmarks, and collect ASM profiles."""
    t_start = time.monotonic()
    try:
        meta = collect_metadata()
        build_info = _build_isolated_workspace(
            build_dir,
            tiers=tiers,
            include_optional_isa=include_optional_isa,
            resume_build=resume_build,
            build_simd=True,
            traffic_cache_dir=traffic_cache_dir,
            force_regen_traffic=force_regen_traffic,
        )
        traffic_dir = Path(build_info["traffic_dir"])
        meta["isa_build_status"] = build_info["isa_build_status"]
        meta["tiers"] = list(tiers)

        _log("[6/6] Executing 11-round SWAR & AVX2+BMI2 benchmarks + deep ASM profiling...")
        swar_data = _run_isa_benchmarks(build_dir, traffic_dir, "swar", tiers=tiers, include_simd=True)
        avx2_data = _run_isa_benchmarks(build_dir, traffic_dir, "avx2", tiers=tiers, include_simd=True)
        asm_data = asm_profile.profile_build_dir(build_dir, tiers=tiers)

        meta["wall_seconds"] = round(time.monotonic() - t_start, 2)
        return {
            "schema_version": SCHEMA_VERSION,
            "metadata": meta,
            "benchmarks": {
                "swar": swar_data,
                "avx2": avx2_data,
            },
            "asm_profile": asm_data,
        }
    finally:
        if not keep_tmp and build_dir.exists():
            shutil.rmtree(build_dir, ignore_errors=True)


def _pct_change(base: float, cand: float) -> float:
    if base == 0.0:
        return 0.0
    return ((cand - base) / base) * 100.0


def _resolve_target_bench_keys(all_keys: list[str], target: str, goal: str) -> list[str]:
    """Match `--target` against benchmark keys (exact, prefix, substring, or crate module)."""
    if target in all_keys:
        return [target]
    pref = [k for k in all_keys if k.startswith(target)]
    if pref:
        return pref
    # Support module-style targets like `s1ap_guided`, `lte_rrc_table`, `x2ap_auto`
    parts = target.rsplit("_", 1)
    if len(parts) == 2 and parts[1] in TIERS:
        proto, tier = parts
        matched = [k for k in all_keys if k.endswith(f"_{proto}_{tier}") or k.endswith(f"_all_{tier}")]
        if matched:
            return matched
    sub = [k for k in all_keys if target in k]
    if sub:
        return sub
    if goal == "size":
        return []
    raise ValueError(f"Target {target!r} did not match any benchmark key in: {all_keys[:10]}...")


def _resolve_target_modules(mod_names: list[str], target: str) -> list[str]:
    if target in mod_names:
        return [target]
    pref = [m for m in mod_names if m.startswith(target)]
    if pref:
        return pref
    return [m for m in mod_names if target in m]


def run_conformance_gate(*, allow_missing_aarch64: bool = False) -> dict[str, Any]:
    """Execute the 5-command conformance & cross-arch verification gate."""
    has_aarch64_target = _has_rust_target("aarch64-unknown-linux-gnu")
    has_qemu = bool(shutil.which("qemu-aarch64") or shutil.which("qemu-aarch64-static"))
    aarch64_available = has_aarch64_target and has_qemu

    checks: list[tuple[str, list[str], dict[str, str] | None, bool]] = [
        ("cargo_test_workspace", ["cargo", "test", "--workspace"], None, False),
        (
            "cargo_clippy_workspace",
            ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
            None,
            False,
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
            True,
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
            True,
        ),
        (
            "tshark_differential",
            [sys.executable, str(REPO_ROOT / "tests/tshark_harness/verify_tshark.py")],
            None,
            False,
        ),
    ]

    results: list[dict[str, Any]] = []
    all_passed = True
    aarch64_skipped = False
    for name, cmd, env, is_aarch64 in checks:
        if is_aarch64 and not aarch64_available and allow_missing_aarch64:
            _log(f"[WARN][conformance] Skipping {name} (--allow-missing-aarch64: target={has_aarch64_target}, qemu={has_qemu})")
            aarch64_skipped = True
            results.append(
                {
                    "name": name,
                    "cmd": " ".join(cmd),
                    "passed": True,
                    "skipped_missing_toolchain": True,
                    "returncode": 0,
                    "elapsed_s": 0.0,
                    "error_tail": "",
                }
            )
            continue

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

    return {
        "skipped": False,
        "aarch64_skipped_missing_toolchain": aarch64_skipped,
        "passed": all_passed,
        "checks": results,
    }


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
    """Evaluate Tiered Pareto Judge (Primary Gain + Noise-Aware Guardrails + 3-Stack Footprint + Conformance)."""
    base_benches = {prof: baseline["benchmarks"][prof]["benchmarks"] for prof in ("avx2", "swar")}
    cand_benches = {prof: candidate["benchmarks"][prof]["benchmarks"] for prof in ("avx2", "swar")}
    all_keys = sorted(set(base_benches["avx2"].keys()) & set(cand_benches["avx2"].keys()))
    target_keys = _resolve_target_bench_keys(all_keys, target, goal)
    target_key_set = set(target_keys)

    profiles_to_check = ["avx2", "swar"] if profile == "both" else [profile]
    ops_to_check = ["dec", "enc"] if op == "both" else [op]

    # Gate 1: Primary Gain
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
        b_mods = baseline["asm_profile"]["linked_avx2"]["modules"]
        c_mods = candidate["asm_profile"]["linked_avx2"]["modules"]
        target_mods = _resolve_target_modules(list(c_mods.keys()), target)
        if not target_mods:
            primary_reasons.append(f"Target {target!r} did not match any linked module for --goal size.")
        else:
            size_met = False
            for m in target_mods:
                bt = int(b_mods.get(m, {}).get("text", 0))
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

    # Gate 2: Guardrails (Non-Target Regressions + 3-Stack Guided Footprint)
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

    b_mods_g = baseline["asm_profile"]["linked_avx2"]["modules"]
    c_mods_g = candidate["asm_profile"]["linked_avx2"]["modules"]
    footprint_checks: dict[str, dict[str, Any]] = {}
    all_fp_ok = True
    guardrail_reasons: list[str] = []

    if regressions:
        guardrail_reasons.append(
            f"{len(regressions)} non-target benchmark regression(s) exceeded noise-aware floor."
        )

    for gmod in GUARDED_FOOTPRINT_MODS:
        if gmod not in c_mods_g or gmod not in b_mods_g:
            continue
        btot = int(b_mods_g[gmod]["total"])
        ctot = int(c_mods_g[gmod]["total"])
        growth_pct = _pct_change(btot, ctot)
        ok = growth_pct <= GUARDRAIL_GUIDED_FOOTPRINT_MAX_GROWTH_PCT
        if not ok:
            all_fp_ok = False
            guardrail_reasons.append(
                f"{gmod} linked .text+.rodata grew {growth_pct:+.2f}% (> +{GUARDRAIL_GUIDED_FOOTPRINT_MAX_GROWTH_PCT:.1f}%)."
            )
        footprint_checks[gmod] = {
            "base_total_bytes": btot,
            "cand_total_bytes": ctot,
            "growth_pct": round(growth_pct, 2),
            "max_allowed_pct": GUARDRAIL_GUIDED_FOOTPRINT_MAX_GROWTH_PCT,
            "passed": ok,
        }

    guardrail_passed = (len(regressions) == 0) and all_fp_ok

    conformance_passed = bool(conformance_result.get("passed", False))
    keep = primary_passed and guardrail_passed and conformance_passed
    reasons: list[str] = []
    if keep:
        reasons.append("Primary goal met, all noise-aware & 3-stack footprint guardrails passed, and conformance green.")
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
            "guided_footprints": footprint_checks,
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
    """Render side-by-side latency, throughput, AVX2/SWAR speedup, arena, footprint, and ASM diff."""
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
        b_map = baseline["benchmarks"][prof]["benchmarks"]
        c_map = candidate["benchmarks"][prof]["benchmarks"]
        c_swar_map = candidate["benchmarks"]["swar"]["benchmarks"]
        keys = [k for k in c_map.keys() if k in b_map]
        if markdown:
            hdr = (
                "| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | IQR% | PeakArena |"
                if prof == "swar"
                else "| Benchmark | AvgB | Base Dec (ns) | Cand Dec (ns) | Dec Δ | Base Enc (ns) | Cand Enc (ns) | Enc Δ | AVX2/SWAR | IQR% | PeakArena |"
            )
            sep = (
                "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
                if prof == "swar"
                else "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |"
            )
            lines.extend([hdr, sep])
        else:
            lines.append(
                f"{'Benchmark':<32} {'AvgB':>6} | {'BaseDec':>9} {'CandDec':>9} {'Delta':>7} | "
                f"{'BaseEnc':>9} {'CandEnc':>9} {'Delta':>7} | {'IQR%':>6}"
            )
            lines.append("-" * 112)

        for k in keys:
            be, ce = b_map[k], c_map[k]
            wb = float(ce.get("wire_bytes", 0.0))
            b_dec, c_dec = float(be["dec"]["median_ns"]), float(ce["dec"]["median_ns"])
            d_dec = _pct_change(b_dec, c_dec)
            iqr = _max_entry_iqr(ce)
            noisy_mark = "*" if _is_entry_noisy(ce) else ""
            peak_a = ce.get("peak_arena_bytes")
            arena_s = f"{peak_a / 1024.0:.1f}KB" if isinstance(peak_a, (int, float)) and peak_a > 0 else "—"

            if isinstance(be.get("enc"), dict) and isinstance(ce.get("enc"), dict):
                b_enc, c_enc = float(be["enc"]["median_ns"]), float(ce["enc"]["median_ns"])
                d_enc = _pct_change(b_enc, c_enc)
                b_enc_s, c_enc_s, d_enc_s = f"{b_enc:.1f}", f"{c_enc:.1f}", f"{d_enc:+.1f}%"
            else:
                b_enc_s, c_enc_s, d_enc_s = "-", "-", "-"

            wb_s = f"{wb:.0f}" if abs(wb - round(wb)) < 1e-6 else f"{wb:.1f}"
            if markdown:
                if prof == "avx2":
                    sw_e = c_swar_map.get(k)
                    sp_dec = (
                        float(sw_e["dec"]["median_ns"]) / c_dec
                        if sw_e and c_dec > 0
                        else 1.0
                    )
                    if sw_e and isinstance(sw_e.get("enc"), dict) and isinstance(ce.get("enc"), dict):
                        c_enc_v = float(ce["enc"]["median_ns"])
                        sp_enc = float(sw_e["enc"]["median_ns"]) / c_enc_v if c_enc_v > 0 else 1.0
                        sp_s = f"{sp_dec:.2f}x / {sp_enc:.2f}x"
                    else:
                        sp_s = f"{sp_dec:.2f}x"
                    lines.append(
                        f"| `{k}` | {wb_s} | {b_dec:.1f} | {c_dec:.1f} | {d_dec:+.1f}% | "
                        f"{b_enc_s} | {c_enc_s} | {d_enc_s} | {sp_s} | {iqr:.1f}%{noisy_mark} | {arena_s} |"
                    )
                else:
                    lines.append(
                        f"| `{k}` | {wb_s} | {b_dec:.1f} | {c_dec:.1f} | {d_dec:+.1f}% | "
                        f"{b_enc_s} | {c_enc_s} | {d_enc_s} | {iqr:.1f}%{noisy_mark} | {arena_s} |"
                    )
            else:
                lines.append(
                    f"{k:<32} {wb_s:>6} | {b_dec:>9.1f} {c_dec:>9.1f} {d_dec:>+6.1f}% | "
                    f"{b_enc_s:>9} {c_enc_s:>9} {d_enc_s:>7} | {iqr:>5.1f}{noisy_mark}"
                )

    lines.append("")
    lines.append(asm_profile.format_asm_diff(baseline, candidate, markdown=markdown))
    return "\n".join(lines)


def format_baseline_summary(snap: dict[str, Any], *, markdown: bool = False) -> str:
    """Render concise v2 baseline summary showing all 3 scenes × 3 tiers + SWAR/AVX2 speedups + SIMD + footprints."""
    lines: list[str] = []
    meta = snap["metadata"]
    avx2_b = snap["benchmarks"]["avx2"]["benchmarks"]
    swar_b = snap["benchmarks"]["swar"]["benchmarks"]
    noisy = [k for k, v in avx2_b.items() if _is_entry_noisy(v)]

    lines.append(
        f"=== vasn v2 LTE Live-Traffic Snapshot (commit={meta['git_commit']}, "
        f"wall={meta['wall_seconds']}s, cpu={meta['cpu_model']}, benchmarks={len(avx2_b)}, noisy={len(noisy)}) ==="
    )

    # 3 Scenes overview
    for scene in SCENES:
        lines.append("")
        lines.append(f"### Scene: `lte_{scene}` (AVX2+BMI2 vs SWAR, Full-Depth Real-eNodeB Containers)")
        if markdown:
            lines.append(
                "| Key | AvgB | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% | PeakArena | AvgArena |"
            )
            lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: | ---: |")
        else:
            lines.append(
                f"{'Key':<30} {'AvgB':>6} | {'Dec ns':>9} {'DecGbps':>7} | {'Enc ns':>9} {'EncGbps':>7} | "
                f"{'AVX2/SWAR':>13} | {'IQR%':>5} | {'PeakAr':>8}"
            )
            lines.append("-" * 116)
        for iface in IFACES:
            for tier in TIERS:
                k = f"{scene}_{iface}_{tier}"
                ae = avx2_b.get(k)
                se = swar_b.get(k)
                if not ae:
                    continue
                ad, aenc = ae["dec"], ae["enc"]
                sp_d = (se["dec"]["median_ns"] / ad["median_ns"]) if se and ad["median_ns"] > 0 else 1.0
                sp_e = (se["enc"]["median_ns"] / aenc["median_ns"]) if se and aenc["median_ns"] > 0 else 1.0
                pk = ae.get("peak_arena_bytes", 0) / 1024.0
                av = ae.get("avg_arena_bytes", 0.0) / 1024.0
                iqr = _max_entry_iqr(ae)
                nm = "*" if _is_entry_noisy(ae) else ""
                if markdown:
                    lines.append(
                        f"| `{k}` | {ae['wire_bytes']:.1f} | {ad['median_ns']:.1f} | {ad['gbps']:.2f} | "
                        f"{aenc['median_ns']:.1f} | {aenc['gbps']:.2f} | {sp_d:.2f}x / {sp_e:.2f}x | "
                        f"{iqr:.1f}%{nm} | {pk:.1f} KB | {av:.1f} KB |"
                    )
                else:
                    lines.append(
                        f"{k:<30} {ae['wire_bytes']:>6.1f} | {ad['median_ns']:>9.1f} {ad['gbps']:>7.2f} | "
                        f"{aenc['median_ns']:>9.1f} {aenc['gbps']:>7.2f} | {sp_d:>5.2f}x/{sp_e:>5.2f}x | "
                        f"{iqr:>4.1f}{nm} | {pk:>6.1f}KB"
                    )

    # 11 SIMD microkernels
    lines.append("")
    lines.append("### Direct `vasn-simd` Microkernels (AVX2+BMI2 vs SWAR)")
    if markdown:
        lines.append("| Kernel | Bytes | Dec ns | Dec Gbps | Enc ns | Enc Gbps | AVX2/SWAR (Dec/Enc) | IQR% |")
        lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | :---: | ---: |")
    else:
        lines.append(
            f"{'Kernel':<30} {'Bytes':>5} | {'Dec ns':>8} {'DecGbps':>7} | {'Enc ns':>8} {'EncGbps':>7} | {'AVX2/SWAR':>13} | {'IQR%':>5}"
        )
        lines.append("-" * 100)
    for k, ae in avx2_b.items():
        if ae.get("category") != "simd":
            continue
        se = swar_b.get(k)
        ad = ae["dec"]
        aenc = ae.get("enc")
        sp_d = (se["dec"]["median_ns"] / ad["median_ns"]) if se and ad["median_ns"] > 0 else 1.0
        iqr = _max_entry_iqr(ae)
        if isinstance(aenc, dict):
            sp_e = (
                se["enc"]["median_ns"] / aenc["median_ns"]
                if se and isinstance(se.get("enc"), dict) and aenc["median_ns"] > 0
                else 1.0
            )
            enc_ns_s, enc_g_s, sp_s = f"{aenc['median_ns']:.2f}", f"{aenc['gbps']:.2f}", f"{sp_d:.2f}x / {sp_e:.2f}x"
        else:
            enc_ns_s, enc_g_s, sp_s = "-", "-", f"{sp_d:.2f}x"
        if markdown:
            lines.append(
                f"| `{k}` | {ae['wire_bytes']:.0f} | {ad['median_ns']:.2f} | {ad['gbps']:.2f} | "
                f"{enc_ns_s} | {enc_g_s} | {sp_s} | {iqr:.1f}% |"
            )
        else:
            lines.append(
                f"{k:<30} {ae['wire_bytes']:>5.0f} | {ad['median_ns']:>8.2f} {ad['gbps']:>7.2f} | "
                f"{enc_ns_s:>8} {enc_g_s:>7} | {sp_s:>13} | {iqr:>4.1f}%"
            )

    # Linked footprints (all 9 crates)
    mods = snap["asm_profile"]["linked_avx2"]["modules"]
    lines.append("")
    lines.append("### Linked Per-Tier Binary Footprints (`bench_{table,auto,guided}_avx2`, bytes)")
    if markdown:
        lines.append("| Crate | `.text` (B) | `.rodata` (B) | Total (B) | Symbols |")
        lines.append("| :--- | ---: | ---: | ---: | ---: |")
        for mod_name, _, _ in asm_profile.GENERATED_MODS:
            m = mods.get(mod_name)
            if m:
                lines.append(
                    f"| `{mod_name}` | {m['text']:,} | {m['rodata']:,} | **{m['total']:,}** | {m['symbol_count']:,} |"
                )
    else:
        for mod_name, _, _ in asm_profile.GENERATED_MODS:
            m = mods.get(mod_name)
            if m:
                lines.append(
                    f"  {mod_name:<16} .text={m['text']:>9,} B  .rodata={m['rodata']:>9,} B  total={m['total']:>9,} B"
                )

    isa = snap["asm_profile"]["simd_isa_audit"]
    lines.append("")
    lines.append(
        "libvasn_simd.rlib ISA ops: "
        f"AVX2+BMI2={isa['x86_64_avx2_bmi2']['total']}, "
        f"NEON={isa['aarch64_neon']['total']}, "
        f"SVE={isa['aarch64_sve']['total']}, "
        f"AVX-512={isa['x86_64_avx512'].get('avx512_specific_total', 0)} (total vec={isa['x86_64_avx512']['total']})"
    )
    return "\n".join(lines)


def run_drilldown(args: argparse.Namespace) -> int:
    """Message-level latency, weighted CPU share, and regression locator."""
    tier = args.tier
    build_dir: Path = args.build_dir
    try:
        build_info = _build_isolated_workspace(
            build_dir,
            tiers=(tier,),
            include_optional_isa=False,
            resume_build=args.resume_build,
            build_simd=False,
            traffic_cache_dir=args.traffic_cache,
            force_regen_traffic=args.regen_traffic,
        )
        traffic_dir = Path(build_info["traffic_dir"])
        isa = args.profile
        bin_path = build_dir / f"bench_{tier}_{isa}"
        cmd = [str(bin_path), "--traffic-dir", str(traffic_dir), "--tier", tier, "--drilldown", "--json"]
        if args.scene and args.scene != "all":
            cmd.extend(["--scene", args.scene])
        if args.outer_only:
            cmd.append("--outer-only")
        if args.filter:
            cmd.extend(["--filter", args.filter])

        _log(f"[drilldown] Running {bin_path.name} (scene={args.scene}, outer_only={args.outer_only})...")
        data = json.loads(_run(cmd).stdout)
        msgs = data.get("messages", [])

        # Compute weighted CPU share if scene hits are present
        tot_w_dec = sum(m["schedule_hits"] * m["dec"]["median_ns"] for m in msgs)
        tot_w_enc = sum(m["schedule_hits"] * m["enc"]["median_ns"] for m in msgs)
        for m in msgs:
            w_dec = m["schedule_hits"] * m["dec"]["median_ns"]
            w_enc = m["schedule_hits"] * m["enc"]["median_ns"]
            m["weighted_dec_share_pct"] = round((w_dec / tot_w_dec) * 100.0, 2) if tot_w_dec > 0 else 0.0
            m["weighted_enc_share_pct"] = round((w_enc / tot_w_enc) * 100.0, 2) if tot_w_enc > 0 else 0.0

        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")

        if args.compare:
            base_d = json.loads(args.compare.read_text(encoding="utf-8"))
            b_by_key = {m["key"]: m for m in base_d.get("messages", [])}
            diffs = []
            for m in msgs:
                bm = b_by_key.get(m["key"])
                if not bm:
                    continue
                d_dec = _pct_change(bm["dec"]["median_ns"], m["dec"]["median_ns"])
                d_enc = _pct_change(bm["enc"]["median_ns"], m["enc"]["median_ns"])
                # Weighted regression impact (ns per 1000-msg schedule)
                w_delta_ns = m["schedule_hits"] * (
                    (m["dec"]["median_ns"] - bm["dec"]["median_ns"])
                    + (m["enc"]["median_ns"] - bm["enc"]["median_ns"])
                )
                diffs.append((w_delta_ns, d_dec, d_enc, bm, m))
            diffs.sort(key=lambda x: (-abs(x[0]) if tot_w_dec > 0 else -max(abs(x[1]), abs(x[2]))))
            print(f"### Message-Level Regression Drilldown (`{tier}` / `{isa}` / scene=`{args.scene}`)")
            print("| Message Key | Bucket | Hits | Bytes | Base Dec | Cand Dec | Dec Δ | Base Enc | Cand Enc | Enc Δ | ArenaKB |")
            print("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
            for _, d_dec, d_enc, bm, m in diffs[: args.top]:
                print(
                    f"| `{m['key']}` | `{m['size_bucket']}` | {m['schedule_hits']} | {m['wire_bytes']:,} | "
                    f"{bm['dec']['median_ns']:.1f} | {m['dec']['median_ns']:.1f} | {d_dec:+.1f}% | "
                    f"{bm['enc']['median_ns']:.1f} | {m['enc']['median_ns']:.1f} | {d_enc:+.1f}% | "
                    f"{m['arena_bytes']/1024.0:.1f} |"
                )
        else:
            if tot_w_dec > 0:
                msgs_sorted = sorted(msgs, key=lambda m: -(m["weighted_dec_share_pct"] + m["weighted_enc_share_pct"]))
            else:
                msgs_sorted = sorted(msgs, key=lambda m: -m["dec"]["median_ns"])
            print(
                f"### Message-Level Drilldown (`{tier}` / `{isa}` / scene=`{args.scene}` / deep={not args.outer_only}, total={len(msgs)} msgs)"
            )
            print("| Message Key | Proto | Bucket | Hits | Bytes | ArenaKB | Dec ns | Dec%CPU | Enc ns | Enc%CPU |")
            print("| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
            for m in msgs_sorted[: args.top]:
                print(
                    f"| `{m['key']}` | `{m['protocol']}` | `{m['size_bucket']}` | {m['schedule_hits']} | "
                    f"{m['wire_bytes']:,} | {m['arena_bytes']/1024.0:.1f} | {m['dec']['median_ns']:.1f} | "
                    f"{m['weighted_dec_share_pct']:.2f}% | {m['enc']['median_ns']:.1f} | {m['weighted_enc_share_pct']:.2f}% |"
                )
        return 0
    finally:
        if not args.keep_tmp and build_dir.exists():
            shutil.rmtree(build_dir, ignore_errors=True)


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
    """Append a formatted v2 optimization entry under the v2 ledger section in `docs/perf-ledger.md`."""
    content = ledger_path.read_text(encoding="utf-8")
    c_meta = candidate.get("metadata", {})
    date_str = str(c_meta.get("timestamp_utc", ""))[:10] or datetime.now(timezone.utc).strftime("%Y-%m-%d")
    commit = c_meta.get("git_commit", "unknown")

    verdict = candidate.get("verdict")
    lat_summary = "See v2 section"
    tp_summary = "See v2 section"
    if isinstance(verdict, dict) and verdict.get("primary_gain", {}).get("details"):
        details = [d for d in verdict["primary_gain"]["details"] if "base_ns" in d]
        if details:
            met = [d for d in details if d.get("met_threshold")]
            pool = met if met else details
            d0 = max(pool, key=lambda d: float(d.get("improvement_pct", 0.0)))
            lat_summary = (
                f"`{d0['key']}.{d0['op']}`: `{d0['base_ns']:.1f}` -> `{d0['cand_ns']:.1f}` "
                f"(`{-d0['improvement_pct']:+.1f}%`)"
            )
            ce = candidate["benchmarks"][d0["profile"]]["benchmarks"][d0["key"]][d0["op"]]
            tp_summary = f"`{ce['mpps']:.3f} Mpps / {ce['gbps']:.2f} Gbps`"
    else:
        um = candidate["benchmarks"]["avx2"]["benchmarks"].get("urban_macro_all_guided")
        if um:
            lat_summary = f"`urban_macro_all_guided`: dec `{um['dec']['median_ns']:.1f}ns` / enc `{um['enc']['median_ns']:.1f}ns`"
            tp_summary = f"dec `{um['dec']['gbps']:.2f}` / enc `{um['enc']['gbps']:.2f}` Gbps"

    c_mods = candidate["asm_profile"]["linked_avx2"]["modules"]
    fp_parts = [f"`{m}` {c_mods[m]['total']:,}B" for m in GUARDED_FOOTPRINT_MODS if m in c_mods]
    fp_summary = "; ".join(fp_parts)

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
            conf_note = (
                "PASS (aarch64 skipped)" if conf.get("aarch64_skipped_missing_toolchain") else "PASS (full 5-check)"
            )
        else:
            conf_note = "FAIL"

    table_row = (
        f"| {date_str} | `{commit}` | {target_pdu} | **v2-#{entry_id}**: {hypothesis} | "
        f"{lat_summary} | {tp_summary} | {fp_summary} | {asm_note} | {conf_note} | **{decision}** |"
    )

    v2_marker = "<!-- V2_LEDGER_TABLE_END -->"
    if v2_marker not in content:
        v2_header = (
            "\n---\n\n## v2 Baseline — LTE Live-Traffic (Full-Channel LTE-RRC + Flattened S1AP + Flattened X2AP + `vasn-simd`)\n\n"
            "> Switched from v1 synthetic small-sample corpus (17 payloads, 6B..1.3KB) to 3GPP LTE live-network weighted traffic "
            "(126 payloads, 1B..22KB, Apple/Huawei/Xiaomi/Cat.4 profiles, full-depth recursive container decode/encode, "
            "per-tier isolated binaries `table`/`auto`/`guided`, `schema_version = 2`). Historical v1 entries `#0–#11` are preserved above.\n\n"
            "| Date | Commit | Target | Entry & Hypothesis | Latency Delta | Throughput | Guided Footprints (`.T+.R`) | SIMD ISA | Conformance | Decision |\n"
            "| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |\n"
            f"{v2_marker}\n\n"
            "### v2 Detailed Iteration Notes\n"
        )
        content = content.rstrip() + "\n" + v2_header

    content = content.replace(v2_marker, f"{table_row}\n{v2_marker}", 1)

    if decision == "Baseline":
        body_md = format_baseline_summary(candidate, markdown=True)
    else:
        body_md = format_comparison(baseline, candidate, markdown=True)

    detail_block = (
        f"\n#### Entry v2-#{entry_id} — {date_str} — {title} (`{commit}`)\n\n"
        f"- **Target**: {target_pdu}\n"
        f"- **Hypothesis**: {hypothesis}\n"
        f"- **Conformance Gate**: {conf_note}\n"
        f"- **Decision**: **{decision}**\n"
        + (f"- **Notes**: {notes}\n" if notes else "")
        + f"\n{body_md}\n"
    )
    content = content.rstrip() + "\n" + detail_block
    ledger_path.write_text(content, encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="vasn v2 LTE Live-Traffic Performance Self-Evolution Orchestrator & Tiered Pareto Judge."
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    def add_common_build_args(p: argparse.ArgumentParser) -> None:
        p.add_argument("--build-dir", type=Path, default=DEFAULT_BUILD_DIR, help="Isolated build dir.")
        p.add_argument("--traffic-cache", type=Path, default=DEFAULT_TRAFFIC_CACHE_DIR, help="Cached live-traffic TSV dir.")
        p.add_argument("--regen-traffic", action="store_true", help="Force regeneration of cached LTE traffic TSVs.")
        p.add_argument("--keep-tmp", action="store_true", help="Keep isolated build directory after run.")
        p.add_argument("--resume-build", action="store_true", help="Reuse up-to-date .rs/.rlib artifacts in --build-dir.")

    # 1. baseline
    p_base = sub.add_parser("baseline", help="Build & measure full canonical v2 baseline snapshot (47 benchmarks).")
    p_base.add_argument("--out", type=Path, default=DEFAULT_BASELINE_PATH, help="Output JSON snapshot path.")
    p_base.add_argument("--tiers", default="table,auto,guided", help="Comma-separated tiers to measure.")
    p_base.add_argument("--skip-optional-isa", action="store_true", help="Skip SVE & AVX-512 ISA audits.")
    add_common_build_args(p_base)

    # 2. run
    p_run = sub.add_parser("run", help="Evaluate candidate against baseline via Tiered Pareto Judge.")
    p_run.add_argument("--target", required=True, help="Target benchmark key/prefix or module name.")
    p_run.add_argument("--goal", choices=("latency", "size"), required=True, help="Optimization goal.")
    p_run.add_argument("--hypothesis", required=True, help="Optimization hypothesis string.")
    p_run.add_argument("--profile", choices=("avx2", "swar", "both"), default="avx2", help="Primary profile for latency gate.")
    p_run.add_argument("--op", choices=("dec", "enc", "both"), default="both", help="Primary op for latency gate.")
    p_run.add_argument("--baseline", type=Path, default=DEFAULT_BASELINE_PATH, help="Baseline snapshot JSON.")
    p_run.add_argument("--out", type=Path, help="Optional candidate snapshot JSON output path.")
    p_run.add_argument("--tiers", default="table,auto,guided", help="Comma-separated tiers to measure.")
    p_run.add_argument("--skip-optional-isa", action="store_true", help="Skip SVE & AVX-512 ISA audits.")
    p_run.add_argument(
        "--allow-missing-aarch64",
        action="store_true",
        help="Allow skipping qemu-aarch64 checks when aarch64 toolchain/QEMU is not installed on host.",
    )
    conf_grp = p_run.add_mutually_exclusive_group()
    conf_grp.add_argument("--conformance", dest="conformance", action="store_true", default=True, help="Run full conformance gate (default).")
    conf_grp.add_argument("--skip-conformance", dest="conformance", action="store_false", help="Skip conformance gate (fast local iteration only).")
    add_common_build_args(p_run)

    # 3. compare
    p_cmp = sub.add_parser("compare", help="Compare two v2 snapshot JSON files side-by-side.")
    p_cmp.add_argument("baseline", type=Path, help="Baseline snapshot JSON.")
    p_cmp.add_argument("candidate", type=Path, help="Candidate snapshot JSON.")
    p_cmp.add_argument("--markdown", action="store_true", help="Format tables as GitHub-flavored Markdown.")
    p_cmp.add_argument("--json", action="store_true", help="Output compact comparison summary JSON.")

    # 4. drilldown
    p_dr = sub.add_parser("drilldown", help="Message-level latency, weighted CPU share & regression locator.")
    p_dr.add_argument("--tier", choices=TIERS, default="guided", help="Tier binary to drill down.")
    p_dr.add_argument("--profile", choices=("avx2", "swar"), default="avx2", help="ISA profile to drill down.")
    p_dr.add_argument(
        "--scene",
        default="lte_urban_macro",
        help="Traffic scene (`lte_urban_macro`, `lte_high_mobility`, `lte_endc_anchor`, or `all`).",
    )
    p_dr.add_argument("--outer-only", action="store_true", help="Decode/encode outer PDU only (for outer-vs-deep attribution).")
    p_dr.add_argument("--filter", default=None, help="Filter message keys containing substring.")
    p_dr.add_argument("--top", type=int, default=30, help="Max message rows to print.")
    p_dr.add_argument("--out", type=Path, help="Save drilldown JSON for future --compare diffs.")
    p_dr.add_argument("--compare", type=Path, help="Compare against a baseline drilldown JSON and rank regressions.")
    add_common_build_args(p_dr)

    # 5. append-ledger
    p_led = sub.add_parser("append-ledger", help="Append formatted v2 entry to docs/perf-ledger.md.")
    p_led.add_argument("--baseline", type=Path, required=True, help="Baseline snapshot JSON.")
    p_led.add_argument("--candidate", type=Path, required=True, help="Candidate snapshot JSON.")
    p_led.add_argument("--id", type=int, required=True, help="v2 ledger entry number (0, 1, 2, ...).")
    p_led.add_argument("--title", required=True, help="Short entry title.")
    p_led.add_argument("--target-pdu", required=True, help="Target PDU / scene label.")
    p_led.add_argument("--hypothesis", required=True, help="Optimization hypothesis.")
    p_led.add_argument("--decision", choices=("Keep", "Revert", "Baseline"), required=True, help="Decision.")
    p_led.add_argument("--notes", default="", help="Optional rationale notes.")
    p_led.add_argument("--ledger", type=Path, default=DEFAULT_LEDGER_PATH, help="Ledger markdown path.")

    args = parser.parse_args(argv)

    if args.cmd == "baseline":
        tiers = tuple(t.strip() for t in args.tiers.split(",") if t.strip())
        snap = collect_snapshot(
            build_dir=args.build_dir,
            tiers=tiers,
            keep_tmp=args.keep_tmp,
            include_optional_isa=not args.skip_optional_isa,
            resume_build=args.resume_build,
            traffic_cache_dir=args.traffic_cache,
            force_regen_traffic=args.regen_traffic,
        )
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(snap, indent=2) + "\n", encoding="utf-8")
        print(format_baseline_summary(snap, markdown=False))
        print(f"\nSaved canonical v2 baseline snapshot to: {args.out}")
        return 0

    if args.cmd == "run":
        if not args.baseline.exists():
            raise SystemExit(f"Baseline snapshot not found: {args.baseline}")
        baseline_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        tiers = tuple(t.strip() for t in args.tiers.split(",") if t.strip())
        candidate_doc = collect_snapshot(
            build_dir=args.build_dir,
            tiers=tiers,
            keep_tmp=args.keep_tmp,
            include_optional_isa=not args.skip_optional_isa,
            resume_build=args.resume_build,
            traffic_cache_dir=args.traffic_cache,
            force_regen_traffic=args.regen_traffic,
        )
        if args.conformance:
            conformance_res = run_conformance_gate(allow_missing_aarch64=args.allow_missing_aarch64)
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
            b_avx2 = base_doc["benchmarks"]["avx2"]["benchmarks"]
            c_avx2 = cand_doc["benchmarks"]["avx2"]["benchmarks"]
            b_mods = base_doc["asm_profile"]["linked_avx2"]["modules"]
            c_mods = cand_doc["asm_profile"]["linked_avx2"]["modules"]
            summary = {
                "baseline_commit": base_doc.get("metadata", {}).get("git_commit"),
                "candidate_commit": cand_doc.get("metadata", {}).get("git_commit"),
                "avx2_deltas_pct": {
                    k: {
                        "dec_pct": round(_pct_change(float(b_avx2[k]["dec"]["median_ns"]), float(c_avx2[k]["dec"]["median_ns"])), 2),
                        "enc_pct": (
                            round(_pct_change(float(b_avx2[k]["enc"]["median_ns"]), float(c_avx2[k]["enc"]["median_ns"])), 2)
                            if isinstance(b_avx2[k].get("enc"), dict) and isinstance(c_avx2[k].get("enc"), dict)
                            else None
                        ),
                    }
                    for k in c_avx2
                    if k in b_avx2
                },
                "linked_avx2_text_deltas_pct": {
                    m: round(_pct_change(float(b_mods[m]["text"]), float(c_mods[m]["text"])), 2)
                    for m in c_mods
                    if m in b_mods
                },
            }
            print(json.dumps(summary, indent=2))
        else:
            print(format_comparison(base_doc, cand_doc, markdown=args.markdown))
        return 0

    if args.cmd == "drilldown":
        return run_drilldown(args)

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
        print(f"Appended Entry v2-#{args.id} ({args.decision}) to {args.ledger}")
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
