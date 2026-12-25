#!/usr/bin/env python3
"""Automated Performance Self-Evolution Orchestrator for `vasn` (v2).

Pure Python 3 standard library (zero external dependencies). Implements `AGENTS.md §8.3`
on the LTE Live-Traffic Baseline (`benches/lte-live-traffic/`, 3 scenes × 4 replays × 2 out-of-the-box
tiers `table`/`auto` = 24 replays across full-channel LTE-RRC + flattened S1AP + flattened X2AP)
plus the 11 `vasn-simd` operator microkernels (35 canonical benchmarks total):

  - `ab` (alias `ab-gate`): The SINGLE authoritative evaluation & acceptance command comparing a
    previous accepted build dir against a candidate build dir via same-core alternating interleaved
    A/B (`taskset` + `setarch -R` + 64B alignment + preemption/steal discard) across 100% of all
    35 benchmarks (24 LTE live-traffic streams + 11 `vasn-simd` microkernels) on both `AVX2+BMI2`
    and `SWAR`, emitting STRICTLY TWO tables:
      1. Performance table (every scene, stream & SIMD kernel, zero omissions);
      2. BIN footprint table (all 6 generated modules + 4 linked binaries).
  - `baseline`: Isolated multi-ISA build & pure single-version snapshot archive (`baseline.json`,
    recording host CPU model for archival reference — never diffed across different hosts).
  - `top`: Step-1 Top-Down ranking separated into pure **APER** (`--outer-only` S1AP/X2AP) and
    **UPER** (LTE-RRC Uu + inner UPER containers `full - outer`).
  - `inspect`: Step-2 single-message diagnostic profiler (`vasn-tracer-cli` spans + Valgrind
    `callgrind` / `cachegrind` — diagnostic tool only, never reported as a separate baseline table).
  - `drilldown`: Raw per-message latency & weighted CPU share (with `--compare` & `--outer-only`).
  - `append-ledger`: Appends formatted 2-table v2 entries into `docs/perf-ledger.md`.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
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

# Host measurement hardening defaults
IS_X86_64 = platform.machine().lower() in ("x86_64", "amd64")
CODE_ALIGNMENT_BYTES = 64 if IS_X86_64 else 0
X86_BENCH_ALIGN_FLAGS: tuple[str, ...] = (
    ("-C", "llvm-args=-align-all-functions=6") if IS_X86_64 else ()
)
DEFAULT_INTERLEAVED_PASSES = 3
DEFAULT_ROUNDS_PER_PASS = 7
_ASLR_PREFIX_CACHE: list[str] | None = None

# Tiered Pareto Judge thresholds
PRIMARY_LATENCY_GAIN_PCT = 3.0
PRIMARY_SIZE_SHRINK_PCT = 15.0
PRIMARY_SIZE_MAX_LATENCY_REGRESSION_PCT = 1.0
GUARDRAIL_MIN_REGRESSION_FLOOR_PCT = 2.0
GUARDRAIL_IQR_MULTIPLIER = 1.5

# Unified Same-Core Full-Coverage A/B Gate (`ab` / `ab-gate`):
# Evaluates 100% of all 35 benchmarks (24 LTE live-traffic streams + 11 vasn-simd kernels) across
# both AVX2+BMI2 and SWAR on the same pinned core (alternating [base, cand] / [cand, base]),
# emitting strictly 2 tables (Table 1: Performance, Table 2: BIN Footprint).
AB_GATE_MAX_WALLCLOCK_REGRESSION_PCT = 2.0
AB_GATE_MAX_IR_REGRESSION_PCT = 0.5
AB_GATE_MAX_MEM_REGRESSION_PCT = 0.5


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


def _select_quiet_cpu(spec: str = "auto") -> int | None:
    """Select the quietest available CPU core for `taskset -c` (minimum hardware device IRQs + steal/softirq)."""
    spec_norm = (spec or "auto").strip().lower()
    if spec_norm in ("none", "off", "false", "-1"):
        return None
    if not sys.platform.startswith("linux") or not shutil.which("taskset"):
        return None

    try:
        allowed = sorted(os.sched_getaffinity(0))
    except (AttributeError, OSError):
        allowed = list(range(os.cpu_count() or 1))
    if not allowed:
        return None

    if spec_norm != "auto":
        try:
            chosen = int(spec_norm)
        except ValueError as exc:
            raise ValueError(f"Invalid --pin-cpu value {spec!r}; expected 'auto', 'none', or CPU index") from exc
        if chosen not in allowed:
            raise ValueError(f"Requested --pin-cpu {chosen} not in allowed affinity set {allowed}")
        return chosen

    if len(allowed) == 1:
        return allowed[0]

    dev_irqs: dict[int, int] = {c: 0 for c in allowed}
    sys_irqs: dict[int, int] = {c: 0 for c in allowed}
    steal_softirq: dict[int, int] = {c: 0 for c in allowed}

    proc_irqs = Path("/proc/interrupts")
    if proc_irqs.exists():
        try:
            lines = proc_irqs.read_text(encoding="utf-8", errors="ignore").splitlines()
            if lines:
                hdr = lines[0].split()
                col_to_cpu: list[int | None] = []
                for tok in hdr:
                    if tok.startswith("CPU") and tok[3:].isdigit():
                        col_to_cpu.append(int(tok[3:]))
                    else:
                        col_to_cpu.append(None)
                for line in lines[1:]:
                    if ":" not in line:
                        continue
                    label, rest = line.split(":", 1)
                    label_s = label.strip()
                    toks = rest.split()
                    is_hw = label_s.isdigit()
                    is_sys = label_s in ("LOC", "RES", "CAL", "TLB")
                    if not (is_hw or is_sys):
                        continue
                    for idx, cpu_id in enumerate(col_to_cpu):
                        if cpu_id is None or cpu_id not in dev_irqs or idx >= len(toks):
                            continue
                        if toks[idx].isdigit():
                            val = int(toks[idx])
                            if is_hw:
                                dev_irqs[cpu_id] += val
                            else:
                                sys_irqs[cpu_id] += val
        except OSError:
            pass

    proc_stat = Path("/proc/stat")
    if proc_stat.exists():
        try:
            for line in proc_stat.read_text(encoding="utf-8", errors="ignore").splitlines():
                parts = line.split()
                if len(parts) >= 9 and parts[0].startswith("cpu") and parts[0][3:].isdigit():
                    cid = int(parts[0][3:])
                    if cid in steal_softirq:
                        # cols after cpuN: 1=user 2=nice 3=sys 4=idle 5=iowait 6=irq 7=softirq 8=steal
                        steal_softirq[cid] = int(parts[7]) + int(parts[8])
        except OSError:
            pass

    # Prefer non-CPU0 cores when available (CPU0 handles legacy Linux housekeeping/timers)
    candidates = [c for c in allowed if c != 0] or allowed
    return min(candidates, key=lambda c: (dev_irqs[c], steal_softirq[c], sys_irqs[c], -c))


def _aslr_disable_prefix() -> list[str]:
    """Return `['setarch', <arch>, '-R']` when supported on Linux to prevent PIE ASLR layout drift."""
    global _ASLR_PREFIX_CACHE
    if _ASLR_PREFIX_CACHE is not None:
        return list(_ASLR_PREFIX_CACHE)
    if not sys.platform.startswith("linux") or not shutil.which("setarch"):
        _ASLR_PREFIX_CACHE = []
        return []
    arch = platform.machine()
    probe = subprocess.run(
        ["setarch", arch, "-R", "true"],
        capture_output=True,
        check=False,
    )
    _ASLR_PREFIX_CACHE = ["setarch", arch, "-R"] if probe.returncode == 0 else []
    return list(_ASLR_PREFIX_CACHE)


def _bench_exec_prefix(pin_cpu: int | None) -> list[str]:
    """Build low-perturbation command prefix (`setarch -R` + `taskset -c <cpu>`)."""
    prefix = _aslr_disable_prefix()
    if pin_cpu is not None and shutil.which("taskset"):
        prefix.extend(["taskset", "-c", str(pin_cpu)])
    return prefix


def _describe_isolation(pin_cpu: int | None, passes: int, rounds_per_pass: int) -> dict[str, Any]:
    return {
        "pin_cpu": pin_cpu,
        "aslr_disabled": bool(_aslr_disable_prefix()),
        "code_alignment_bytes": CODE_ALIGNMENT_BYTES,
        "interleaved_passes": passes,
        "rounds_per_pass": rounds_per_pass,
        "preempt_discard_enabled": sys.platform.startswith("linux"),
    }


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
    """Compile runtimes, prepare live-traffic TSVs, generate 6 crates, and link per-tier binaries."""
    flags_marker = f"align={CODE_ALIGNMENT_BYTES}\n"
    flags_file = build_dir / "build_flags.txt"
    if resume_build and (not flags_file.exists() or flags_file.read_text(encoding="utf-8") != flags_marker):
        _log("[build] Build/alignment flags changed; invalidating --resume-build for clean rebuild.")
        resume_build = False

    if build_dir.exists() and not resume_build:
        shutil.rmtree(build_dir)
    for sub in ("gen", "swar_mods", "avx2_mods"):
        (build_dir / sub).mkdir(parents=True, exist_ok=True)
    flags_file.write_text(flags_marker, encoding="utf-8")

    isa_build_status: dict[str, str] = {}
    manifest = str(REPO_ROOT / "Cargo.toml")
    align_str = " ".join(X86_BENCH_ALIGN_FLAGS)
    swar_rustflags = align_str if align_str else None
    avx2_rustflags = (
        f"-C target-feature=+avx2,+bmi2 {align_str}" if align_str else "-C target-feature=+avx2,+bmi2"
    )

    align_note = f", align={CODE_ALIGNMENT_BYTES}B" if CODE_ALIGNMENT_BYTES else ""
    _log(f"[1/6] Building release runtime rlibs (x86_64 SWAR{align_note}) + vasn-compiler-cli + vasn-tracer-cli...")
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
        ],
        env={"RUSTFLAGS": swar_rustflags} if swar_rustflags else None,
    )
    isa_build_status["x86_64_swar"] = "ok"

    _log(f"[2/6] Building release runtime rlibs (x86_64 AVX2+BMI2{align_note})...")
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
        env={"RUSTFLAGS": avx2_rustflags},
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
        (mod_name, cmd)
        for (mod_name, _, _), cmd in zip(selected_mods, gen_jobs)
        if not (resume_build and Path(cmd[-1]).exists() and Path(cmd[-1]).stat().st_size > 0)
    ]
    codegen_stats: dict[str, str] = {}
    if gen_todo:
        _log(f"[3/6] Generating {len(gen_todo)}/{len(gen_jobs)} Rust codec modules via .vasn-profile (workers={max_workers})...")
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futs = {pool.submit(_run, cmd): mod_name for mod_name, cmd in gen_todo}
            for f in as_completed(futs):
                mod_name = futs[f]
                proc = f.result()
                line = (proc.stdout or "").strip().splitlines()
                if line:
                    codegen_stats[mod_name] = line[-1].strip()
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
            *X86_BENCH_ALIGN_FLAGS,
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
        _log(f"[4/6] Compiling {len(compile_jobs)}/{total_rlibs} generated codec crates with rustc -O3{align_note} (workers={max_workers})...")
        with ThreadPoolExecutor(max_workers=max_workers) as pool:
            futs = [pool.submit(_run, cmd) for cmd in compile_jobs]
            for f in as_completed(futs):
                f.result()
    else:
        _log(f"[4/6] Reusing all {total_rlibs} compiled codec .rlib artifacts (--resume-build)...")

    # Link per-tier drivers (`bench_{table,auto}_{swar,avx2}`) + `bench_simd_{swar,avx2}`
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
                    *X86_BENCH_ALIGN_FLAGS,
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
                    *X86_BENCH_ALIGN_FLAGS,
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

    _log(f"[5/6] Linking {len(link_jobs)} isolated benchmark binaries (per-tier + simd, SWAR & AVX2+BMI2{align_note})...")
    with ThreadPoolExecutor(max_workers=max_workers) as pool:
        futs = [pool.submit(_run, cmd) for cmd in link_jobs]
        for f in as_completed(futs):
            f.result()

    return {
        "isa_build_status": isa_build_status,
        "traffic_dir": str(traffic_dir),
        "codegen_stats": codegen_stats,
    }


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


def _percentile_sorted(sorted_vals: list[float], p: float) -> float:
    pos = p * (len(sorted_vals) - 1)
    lo = int(math.floor(pos))
    hi = int(math.ceil(pos))
    if lo == hi:
        return sorted_vals[lo]
    frac = pos - lo
    return sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac


def _pool_timing_passes(
    pass_stats: list[dict[str, Any]],
    wire_bytes: float,
    noisy_thresh: float,
) -> dict[str, Any]:
    """Pool raw round samples across interleaved passes into exact timing & drift statistics."""
    all_samples: list[float] = []
    pass_medians: list[float] = []
    preempted_total = 0
    for ps in pass_stats:
        raw_s = ps.get("samples_ns")
        if isinstance(raw_s, list) and raw_s:
            all_samples.extend(float(x) for x in raw_s)
        else:
            all_samples.append(float(ps["median_ns"]))
        pass_medians.append(round(float(ps["median_ns"]), 4))
        preempted_total += int(ps.get("preempted_rounds", 0))

    all_samples.sort()
    n = len(all_samples)
    min_ns = all_samples[0]
    max_ns = all_samples[-1]
    median_ns = all_samples[n // 2]
    p5_ns = _percentile_sorted(all_samples, 0.05)
    p25_ns = _percentile_sorted(all_samples, 0.25)
    p75_ns = _percentile_sorted(all_samples, 0.75)
    p95_ns = _percentile_sorted(all_samples, 0.95)
    iqr_pct = ((p75_ns - p25_ns) / median_ns) * 100.0 if median_ns > 0.0 else 0.0
    mpps = 1000.0 / median_ns if median_ns > 0.0 else 0.0
    gbps = (wire_bytes * 8.0) / median_ns if median_ns > 0.0 else 0.0
    pass_spread_pct = (
        ((max(pass_medians) - min(pass_medians)) / median_ns) * 100.0
        if median_ns > 0.0 and len(pass_medians) >= 2
        else 0.0
    )
    return {
        "median_ns": round(median_ns, 4),
        "min_ns": round(min_ns, 4),
        "max_ns": round(max_ns, 4),
        "p5_ns": round(p5_ns, 4),
        "p95_ns": round(p95_ns, 4),
        "iqr_pct": round(iqr_pct, 4),
        "mpps": round(mpps, 4),
        "gbps": round(gbps, 4),
        "noisy": iqr_pct > noisy_thresh,
        "samples_count": n,
        "preempted_rounds": preempted_total,
        "pass_medians_ns": pass_medians,
        "pass_spread_pct": round(pass_spread_pct, 4),
    }


def _finalize_pooled_entry(
    meta_entry: dict[str, Any],
    dec_passes: list[dict[str, Any]],
    enc_passes: list[dict[str, Any]],
    noisy_thresh: float,
) -> dict[str, Any]:
    wb = float(meta_entry.get("wire_bytes", 0.0))
    out = {k: v for k, v in meta_entry.items() if k not in ("dec", "enc")}
    out["dec"] = _pool_timing_passes(dec_passes, wb, noisy_thresh)
    out["enc"] = _pool_timing_passes(enc_passes, wb, noisy_thresh) if enc_passes else None
    return out


def _run_interleaved_benchmarks(
    build_dir: Path,
    traffic_dir: Path,
    *,
    tiers: tuple[str, ...] = TIERS,
    include_simd: bool = True,
    pin_cpu: int | None = None,
    passes: int = DEFAULT_INTERLEAVED_PASSES,
    rounds_per_pass: int = DEFAULT_ROUNDS_PER_PASS,
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Run SWAR + AVX2 benchmarks in alternating interleaved passes pinned to a quiet core."""
    passes = max(1, passes)
    rounds_per_pass = max(1, rounds_per_pass)
    exec_prefix = _bench_exec_prefix(pin_cpu)
    _log(
        f"      Isolation: pin_cpu={pin_cpu}, aslr_off={bool(_aslr_disable_prefix())}, "
        f"align={CODE_ALIGNMENT_BYTES}B, interleaved={passes}x{rounds_per_pass} rounds"
    )

    backends: dict[str, str] = {"swar": "", "avx2": ""}
    noisy_thresh = 5.0
    meta_by_isa: dict[str, dict[str, dict[str, Any]]] = {"swar": {}, "avx2": {}}
    dec_acc: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
    enc_acc: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
    simd_key_order: list[str] = []

    def record_pass_output(isa: str, raw_json: str, *, track_simd_order: bool = False) -> None:
        nonlocal noisy_thresh
        data = json.loads(raw_json)
        if data.get("backend"):
            backends[isa] = data["backend"]
        noisy_thresh = float(data.get("noisy_iqr_threshold_pct", noisy_thresh))
        for k, entry in data.get("benchmarks", {}).items():
            if track_simd_order and k not in simd_key_order:
                simd_key_order.append(k)
            meta_by_isa[isa].setdefault(k, entry)
            dec_acc[isa].setdefault(k, []).append(entry["dec"])
            if isinstance(entry.get("enc"), dict):
                enc_acc[isa].setdefault(k, []).append(entry["enc"])

    # 1. Per-scene interleaved replay passes (alternating forward/reverse across (isa, tier))
    slots: list[tuple[str, str]] = [(isa, tier) for isa in ("swar", "avx2") for tier in tiers]
    for scene in SCENES:
        _log(f"      Scene `{scene}` ({passes} interleaved passes x {rounds_per_pass} rounds)...")
        for p in range(passes):
            order = slots if (p % 2 == 0) else list(reversed(slots))
            for isa, tier in order:
                bin_path = build_dir / f"bench_{tier}_{isa}"
                scene_keys = [f"{scene}_{iface}_{tier}" for iface in IFACES]
                cmd = [
                    *exec_prefix,
                    str(bin_path),
                    "--traffic-dir",
                    str(traffic_dir),
                    "--tier",
                    tier,
                    "--rounds",
                    str(rounds_per_pass),
                    "--only",
                    ",".join(scene_keys),
                    "--json",
                ]
                record_pass_output(isa, _run(cmd).stdout)

    # 2. Interleaved SIMD microkernel passes
    if include_simd:
        _log(f"      SIMD microkernels ({passes} interleaved passes x {rounds_per_pass} rounds)...")
        simd_slots = ["swar", "avx2"]
        for p in range(passes):
            order = simd_slots if (p % 2 == 0) else list(reversed(simd_slots))
            for isa in order:
                cmd = [
                    *exec_prefix,
                    str(build_dir / f"bench_simd_{isa}"),
                    "--rounds",
                    str(rounds_per_pass),
                    "--json",
                ]
                record_pass_output(isa, _run(cmd).stdout, track_simd_order=True)

    # 3. Assemble pooled canonical results
    merged: dict[str, dict[str, Any]] = {"swar": {}, "avx2": {}}
    for isa in ("swar", "avx2"):
        for scene in SCENES:
            for iface in IFACES:
                for tier in tiers:
                    k = f"{scene}_{iface}_{tier}"
                    if k in meta_by_isa[isa]:
                        merged[isa][k] = _finalize_pooled_entry(
                            meta_by_isa[isa][k], dec_acc[isa][k], enc_acc[isa].get(k, []), noisy_thresh
                        )
        for k in simd_key_order:
            if k in meta_by_isa[isa]:
                merged[isa][k] = _finalize_pooled_entry(
                    meta_by_isa[isa][k], dec_acc[isa][k], enc_acc[isa].get(k, []), noisy_thresh
                )

    # 4. Fair interleaved confirmation retry for any remaining noisy replay or SIMD keys
    noisy_replay_pairs: list[tuple[str, str]] = []
    for scene in SCENES:
        for iface in IFACES:
            if any(
                _is_entry_noisy(merged[isa][f"{scene}_{iface}_{tier}"])
                for isa in ("swar", "avx2")
                for tier in tiers
                if f"{scene}_{iface}_{tier}" in merged[isa]
            ):
                noisy_replay_pairs.append((scene, iface))

    if noisy_replay_pairs:
        _log(
            f"      Interleaved retry for {len(noisy_replay_pairs)} noisy replay group(s): "
            + ", ".join(f"{s}_{i}" for s, i in noisy_replay_pairs)
        )
        r_meta: dict[str, dict[str, dict[str, Any]]] = {"swar": {}, "avx2": {}}
        r_dec: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
        r_enc: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
        for p in range(passes):
            order = slots if (p % 2 == 0) else list(reversed(slots))
            for isa, tier in order:
                keys = [f"{s}_{i}_{tier}" for s, i in noisy_replay_pairs]
                cmd = [
                    *exec_prefix,
                    str(build_dir / f"bench_{tier}_{isa}"),
                    "--traffic-dir",
                    str(traffic_dir),
                    "--tier",
                    tier,
                    "--rounds",
                    str(rounds_per_pass),
                    "--only",
                    ",".join(keys),
                    "--json",
                ]
                for k, entry in json.loads(_run(cmd).stdout).get("benchmarks", {}).items():
                    r_meta[isa].setdefault(k, entry)
                    r_dec[isa].setdefault(k, []).append(entry["dec"])
                    if isinstance(entry.get("enc"), dict):
                        r_enc[isa].setdefault(k, []).append(entry["enc"])
        for scene, iface in noisy_replay_pairs:
            # Replace the entire (scene, iface) across all (isa, tier) if worst IQR improved, keeping pairings intact
            old_worst = max(
                _max_entry_iqr(merged[isa][f"{scene}_{iface}_{tier}"])
                for isa in ("swar", "avx2")
                for tier in tiers
                if f"{scene}_{iface}_{tier}" in merged[isa]
            )
            cands = {
                (isa, f"{scene}_{iface}_{tier}"): _finalize_pooled_entry(
                    r_meta[isa][f"{scene}_{iface}_{tier}"],
                    r_dec[isa][f"{scene}_{iface}_{tier}"],
                    r_enc[isa].get(f"{scene}_{iface}_{tier}", []),
                    noisy_thresh,
                )
                for isa in ("swar", "avx2")
                for tier in tiers
                if f"{scene}_{iface}_{tier}" in r_meta[isa]
            }
            if cands and max(_max_entry_iqr(v) for v in cands.values()) < old_worst:
                for (isa, k), val in cands.items():
                    merged[isa][k] = val

    noisy_simd_keys = [
        k
        for k in simd_key_order
        if any(k in merged[isa] and _is_entry_noisy(merged[isa][k]) for isa in ("swar", "avx2"))
    ]
    if noisy_simd_keys:
        _log(f"      Interleaved retry for {len(noisy_simd_keys)} noisy SIMD kernel(s): {', '.join(noisy_simd_keys)}")
        r_meta_s: dict[str, dict[str, dict[str, Any]]] = {"swar": {}, "avx2": {}}
        r_dec_s: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
        r_enc_s: dict[str, dict[str, list[dict[str, Any]]]] = {"swar": {}, "avx2": {}}
        for p in range(passes):
            order = ["swar", "avx2"] if (p % 2 == 0) else ["avx2", "swar"]
            for isa in order:
                cmd = [
                    *exec_prefix,
                    str(build_dir / f"bench_simd_{isa}"),
                    "--rounds",
                    str(rounds_per_pass),
                    "--only",
                    ",".join(noisy_simd_keys),
                    "--json",
                ]
                for k, entry in json.loads(_run(cmd).stdout).get("benchmarks", {}).items():
                    r_meta_s[isa].setdefault(k, entry)
                    r_dec_s[isa].setdefault(k, []).append(entry["dec"])
                    if isinstance(entry.get("enc"), dict):
                        r_enc_s[isa].setdefault(k, []).append(entry["enc"])
        for k in noisy_simd_keys:
            old_worst = max(_max_entry_iqr(merged[isa][k]) for isa in ("swar", "avx2") if k in merged[isa])
            cands = {
                isa: _finalize_pooled_entry(r_meta_s[isa][k], r_dec_s[isa][k], r_enc_s[isa].get(k, []), noisy_thresh)
                for isa in ("swar", "avx2")
                if k in r_meta_s[isa]
            }
            if cands and max(_max_entry_iqr(v) for v in cands.values()) < old_worst:
                for isa, val in cands.items():
                    merged[isa][k] = val

    total_rounds = passes * rounds_per_pass
    return (
        {
            "backend": backends["swar"],
            "rounds": total_rounds,
            "passes": passes,
            "rounds_per_pass": rounds_per_pass,
            "noisy_iqr_threshold_pct": noisy_thresh,
            "benchmarks": merged["swar"],
        },
        {
            "backend": backends["avx2"],
            "rounds": total_rounds,
            "passes": passes,
            "rounds_per_pass": rounds_per_pass,
            "noisy_iqr_threshold_pct": noisy_thresh,
            "benchmarks": merged["avx2"],
        },
    )


def collect_snapshot(
    *,
    build_dir: Path,
    tiers: tuple[str, ...] = TIERS,
    keep_tmp: bool = False,
    include_optional_isa: bool = True,
    resume_build: bool = False,
    traffic_cache_dir: Path = DEFAULT_TRAFFIC_CACHE_DIR,
    force_regen_traffic: bool = False,
    pin_cpu_spec: str = "auto",
    passes: int = DEFAULT_INTERLEAVED_PASSES,
    rounds_per_pass: int = DEFAULT_ROUNDS_PER_PASS,
) -> dict[str, Any]:
    """Build isolated workspace, run interleaved SWAR + AVX2 benchmarks, and collect ASM profiles."""
    t_start = time.monotonic()
    pin_cpu = _select_quiet_cpu(pin_cpu_spec)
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
        meta["codegen_stats"] = build_info.get("codegen_stats", {})
        meta["tiers"] = list(tiers)
        meta["isolation"] = _describe_isolation(pin_cpu, passes, rounds_per_pass)

        _log(
            f"[6/6] Executing {passes}x{rounds_per_pass}-round interleaved SWAR & AVX2+BMI2 benchmarks "
            f"(pin_cpu={pin_cpu}) + deep ASM profiling..."
        )
        swar_data, avx2_data = _run_interleaved_benchmarks(
            build_dir,
            traffic_dir,
            tiers=tiers,
            include_simd=True,
            pin_cpu=pin_cpu,
            passes=passes,
            rounds_per_pass=rounds_per_pass,
        )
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
    # Support module-style targets like `s1ap_auto`, `lte_rrc_table`, `x2ap_auto`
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


def _run_callgrind_loop_metrics(
    bin_path: Path,
    traffic_dir: Path,
    *,
    tier: str,
    msg_key: str,
    op: str,
    iters: int,
    outer_only: bool = False,
) -> dict[str, float]:
    """Run loop-only Valgrind callgrind (--cache-sim=yes --branch-sim=yes) for 0%-noise per-msg counters."""
    with tempfile.TemporaryDirectory(prefix="vasn_ab_cg_") as td:
        out_file = Path(td) / "cg.out"
        cmd = [
            "valgrind",
            "--tool=callgrind",
            "--cache-sim=yes",
            "--branch-sim=yes",
            "--collect-atstart=no",
            "--toggle-collect=*vasn_profile_loop_*",
            f"--callgrind-out-file={out_file}",
            str(bin_path),
            "--traffic-dir",
            str(traffic_dir),
            "--tier",
            tier,
            "--only-msg",
            msg_key,
            "--profile-iters",
            str(iters),
            "--op",
            op,
        ]
        if outer_only:
            cmd.append("--outer-only")
        _run(cmd, check=True)
        text = out_file.read_text(encoding="utf-8", errors="replace")
    m_ev = re.search(r"^events:\s*(.+)$", text, re.M)
    m_sum = re.search(r"^summary:\s*(.+)$", text, re.M)
    if not m_ev or not m_sum:
        raise RuntimeError(f"callgrind summary missing for {bin_path} / {msg_key}")
    ev = m_ev.group(1).split()
    vals = [int(x) for x in m_sum.group(1).split()]
    per = {k: v / float(iters) for k, v in zip(ev, vals)}
    per["mem"] = per.get("Dr", 0.0) + per.get("Dw", 0.0)
    return per


def _run_ab_wallclock_pair(
    base_bin: Path,
    cand_bin: Path,
    traffic_dir: Path,
    *,
    tier: str,
    scene_key: str,
    exec_prefix: list[str],
    passes: int,
    rounds_per_pass: int,
) -> dict[str, Any]:
    """Run alternating [base, cand] / [cand, base] passes on the same core and compute med/min/paired deltas."""
    full_key = f"{scene_key}_{tier}"

    def one(binary: Path) -> dict[str, Any]:
        cmd = [
            *exec_prefix,
            str(binary),
            "--traffic-dir",
            str(traffic_dir),
            "--tier",
            tier,
            "--rounds",
            str(rounds_per_pass),
            "--only",
            full_key,
            "--json",
        ]
        data = json.loads(_run(cmd).stdout)
        return data["benchmarks"][full_key]

    b_dec_meds: list[float] = []
    c_dec_meds: list[float] = []
    b_dec_mins: list[float] = []
    c_dec_mins: list[float] = []
    b_enc_meds: list[float] = []
    c_enc_meds: list[float] = []
    b_enc_mins: list[float] = []
    c_enc_mins: list[float] = []

    for p in range(max(1, passes)):
        if p % 2 == 0:
            rb = one(base_bin)
            rc = one(cand_bin)
        else:
            rc = one(cand_bin)
            rb = one(base_bin)
        b_dec_meds.append(float(rb["dec"]["median_ns"]))
        c_dec_meds.append(float(rc["dec"]["median_ns"]))
        b_dec_mins.append(float(rb["dec"]["min_ns"]))
        c_dec_mins.append(float(rc["dec"]["min_ns"]))
        if isinstance(rb.get("enc"), dict) and isinstance(rc.get("enc"), dict):
            b_enc_meds.append(float(rb["enc"]["median_ns"]))
            c_enc_meds.append(float(rc["enc"]["median_ns"]))
            b_enc_mins.append(float(rb["enc"]["min_ns"]))
            c_enc_mins.append(float(rc["enc"]["min_ns"]))

    def summarize(b_meds: list[float], c_meds: list[float], b_mins: list[float], c_mins: list[float]) -> dict[str, float]:
        b_med = sorted(b_meds)[len(b_meds) // 2]
        c_med = sorted(c_meds)[len(c_meds) // 2]
        b_min = min(b_mins)
        c_min = min(c_mins)
        paired = sorted(_pct_change(bm, cm) for bm, cm in zip(b_meds, c_meds))
        paired_med = paired[len(paired) // 2]
        return {
            "base_med_ns": round(b_med, 2),
            "cand_med_ns": round(c_med, 2),
            "med_delta_pct": round(_pct_change(b_med, c_med), 2),
            "base_min_ns": round(b_min, 2),
            "cand_min_ns": round(c_min, 2),
            "min_delta_pct": round(_pct_change(b_min, c_min), 2),
            "paired_med_delta_pct": round(paired_med, 2),
        }

    out: dict[str, Any] = {
        "dec": summarize(b_dec_meds, c_dec_meds, b_dec_mins, c_dec_mins),
    }
    if b_enc_meds and c_enc_meds:
        out["enc"] = summarize(b_enc_meds, c_enc_meds, b_enc_mins, c_enc_mins)
    return out


def _measure_elf_sections(bin_path: Path) -> dict[str, int]:
    """Return `.text`, `.rodata`, and `total` byte sizes for an ELF binary via `size -A`."""
    if not bin_path.exists():
        return {"text": 0, "rodata": 0, "total": 0}
    proc = _run(["size", "-A", str(bin_path)], check=False)
    text_b = 0
    rodata_b = 0
    for line in (proc.stdout or "").splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[1].isdigit():
            if parts[0] == ".text":
                text_b = int(parts[1])
            elif parts[0] == ".rodata":
                rodata_b = int(parts[1])
    return {"text": text_b, "rodata": rodata_b, "total": text_b + rodata_b}


def _run_ab_wallclock_batch(
    base_bin: Path,
    cand_bin: Path,
    traffic_dir: Path | None,
    *,
    tier: str | None,
    keys: list[str] | None,
    exec_prefix: list[str],
    passes: int,
    rounds_per_pass: int,
    is_simd: bool = False,
) -> tuple[list[str], dict[str, dict[str, Any]]]:
    """Run alternating [base, cand] / [cand, base] passes for a batch of keys on the same pinned core."""

    def one(binary: Path) -> dict[str, Any]:
        if is_simd:
            cmd = [*exec_prefix, str(binary), "--rounds", str(rounds_per_pass), "--json"]
            if keys:
                cmd.extend(["--only", ",".join(keys)])
        else:
            assert traffic_dir is not None and tier is not None
            cmd = [
                *exec_prefix,
                str(binary),
                "--traffic-dir",
                str(traffic_dir),
                "--tier",
                tier,
                "--rounds",
                str(rounds_per_pass),
                "--json",
            ]
            if keys:
                cmd.extend(["--only", ",".join(keys)])
        return json.loads(_run(cmd).stdout)["benchmarks"]

    key_order: list[str] = list(keys) if keys else []
    meta_b: dict[str, dict[str, Any]] = {}
    meta_c: dict[str, dict[str, Any]] = {}
    acc: dict[str, dict[str, dict[str, list[float]]]] = {}

    for p in range(max(1, passes)):
        if p % 2 == 0:
            rb_all = one(base_bin)
            rc_all = one(cand_bin)
        else:
            rc_all = one(cand_bin)
            rb_all = one(base_bin)
        if not key_order:
            key_order = [k for k in rc_all.keys() if k in rb_all]
        for k in key_order:
            if k not in rb_all or k not in rc_all:
                continue
            rb, rc = rb_all[k], rc_all[k]
            meta_b.setdefault(k, rb)
            meta_c.setdefault(k, rc)
            slot = acc.setdefault(
                k,
                {
                    "dec": {"b_med": [], "c_med": [], "b_min": [], "c_min": [], "c_gbps": []},
                    "enc": {"b_med": [], "c_med": [], "b_min": [], "c_min": [], "c_gbps": []},
                },
            )
            slot["dec"]["b_med"].append(float(rb["dec"]["median_ns"]))
            slot["dec"]["c_med"].append(float(rc["dec"]["median_ns"]))
            slot["dec"]["b_min"].append(float(rb["dec"]["min_ns"]))
            slot["dec"]["c_min"].append(float(rc["dec"]["min_ns"]))
            slot["dec"]["c_gbps"].append(float(rc["dec"].get("gbps", 0.0)))
            if isinstance(rb.get("enc"), dict) and isinstance(rc.get("enc"), dict):
                slot["enc"]["b_med"].append(float(rb["enc"]["median_ns"]))
                slot["enc"]["c_med"].append(float(rc["enc"]["median_ns"]))
                slot["enc"]["b_min"].append(float(rb["enc"]["min_ns"]))
                slot["enc"]["c_min"].append(float(rc["enc"]["min_ns"]))
                slot["enc"]["c_gbps"].append(float(rc["enc"].get("gbps", 0.0)))

    def summarize(d: dict[str, list[float]], wire_b: float) -> dict[str, float]:
        b_med = sorted(d["b_med"])[len(d["b_med"]) // 2]
        c_med = sorted(d["c_med"])[len(d["c_med"]) // 2]
        b_min = min(d["b_min"])
        c_min = min(d["c_min"])
        paired = sorted(_pct_change(bm, cm) for bm, cm in zip(d["b_med"], d["c_med"]))
        paired_med = paired[len(paired) // 2]
        c_gbps = (wire_b * 8.0 / c_med) if (c_med > 0 and wire_b > 0) else 0.0
        return {
            "base_med_ns": round(b_med, 2),
            "cand_med_ns": round(c_med, 2),
            "med_delta_pct": round(_pct_change(b_med, c_med), 2),
            "base_min_ns": round(b_min, 2),
            "cand_min_ns": round(c_min, 2),
            "min_delta_pct": round(_pct_change(b_min, c_min), 2),
            "paired_med_delta_pct": round(paired_med, 2),
            "cand_gbps": round(c_gbps, 2),
        }

    results: dict[str, dict[str, Any]] = {}
    for k in key_order:
        if k not in acc:
            continue
        wb = float(meta_c[k].get("wire_bytes", meta_b[k].get("wire_bytes", 0.0)))
        entry: dict[str, Any] = {
            "wire_bytes": wb,
            "peak_arena_base": int(meta_b[k].get("peak_arena_bytes", 0) or 0),
            "peak_arena_cand": int(meta_c[k].get("peak_arena_bytes", 0) or 0),
            "dec": summarize(acc[k]["dec"], wb),
        }
        if acc[k]["enc"]["b_med"]:
            entry["enc"] = summarize(acc[k]["enc"], wb)
        results[k] = entry
    return key_order, results


def run_ab_gate(
    base_build_dir: Path,
    cand_build_dir: Path,
    traffic_dir: Path,
    *,
    pin_cpu: int | None = None,
    passes: int = 3,
    rounds_per_pass: int = 5,
    run_wallclock: bool = True,
    max_ir_reg_pct: float = AB_GATE_MAX_IR_REGRESSION_PCT,
    max_mem_reg_pct: float = AB_GATE_MAX_MEM_REGRESSION_PCT,
    max_wall_reg_pct: float = AB_GATE_MAX_WALLCLOCK_REGRESSION_PCT,
) -> dict[str, Any]:
    """Unified Same-Core Full-Coverage A/B Evaluation & Acceptance Gate (Strictly 2 Tables).

    Evaluates 100% of all 35 canonical benchmarks (24 LTE live-traffic streams + 11 `vasn-simd`
    microkernels) on BOTH `AVX2+BMI2` and `SWAR` via same-core alternating interleaved A/B,
    plus complete linked BIN footprint impact (6 generated modules + 4 linked binaries).
    """
    exec_prefix = _bench_exec_prefix(pin_cpu)
    wall_failures: list[dict[str, Any]] = []
    perf_by_key_isa: dict[str, dict[str, dict[str, Any]]] = {}
    ordered_keys: list[str] = []

    def _is_wall_fail(op_res: dict[str, float]) -> bool:
        return (
            op_res["med_delta_pct"] > max_wall_reg_pct
            and op_res["min_delta_pct"] > max_wall_reg_pct
        )

    def _needs_retry(op_res: dict[str, float]) -> bool:
        return (
            op_res["med_delta_pct"] > max_wall_reg_pct
            or op_res["min_delta_pct"] > max_wall_reg_pct
        )

    if run_wallclock:
        _log(
            f"[ab] Running full 35-benchmark same-core alternating A/B (AVX2+BMI2 & SWAR, "
            f"pin_cpu={pin_cpu}, {passes}x{rounds_per_pass})..."
        )
        warm_bin = cand_build_dir / "bench_auto_avx2"
        if warm_bin.exists():
            _run(
                [
                    *exec_prefix,
                    str(warm_bin),
                    "--traffic-dir",
                    str(traffic_dir),
                    "--tier",
                    "auto",
                    "--rounds",
                    "3",
                    "--only",
                    "urban_macro_all_auto",
                    "--json",
                ],
                check=False,
            )

        # 1. All 24 LTE Live-Traffic streams (3 scenes × 4 ifaces × 2 tiers) × 2 ISAs
        for scene in SCENES:
            for tier in TIERS:
                scene_keys = [f"{scene}_{iface}_{tier}" for iface in IFACES]
                for k in scene_keys:
                    if k not in ordered_keys:
                        ordered_keys.append(k)
                for isa in ("avx2", "swar"):
                    b_bin = base_build_dir / f"bench_{tier}_{isa}"
                    c_bin = cand_build_dir / f"bench_{tier}_{isa}"
                    if not b_bin.exists() or not c_bin.exists():
                        continue
                    _log(f"      [{isa}/{tier}] scene `{scene}` ({passes}x{rounds_per_pass})...")
                    _, batch = _run_ab_wallclock_batch(
                        b_bin,
                        c_bin,
                        traffic_dir,
                        tier=tier,
                        keys=scene_keys,
                        exec_prefix=exec_prefix,
                        passes=passes,
                        rounds_per_pass=rounds_per_pass,
                        is_simd=False,
                    )
                    for k in scene_keys:
                        if k not in batch:
                            continue
                        res = batch[k]
                        retried = False
                        if any(_needs_retry(res[opk]) for opk in ("dec", "enc") if opk in res):
                            retried = True
                            _log(f"      [ab] 5x5 isolated confirmation retry for {k} ({isa})...")
                            _, retry_batch = _run_ab_wallclock_batch(
                                b_bin,
                                c_bin,
                                traffic_dir,
                                tier=tier,
                                keys=[k],
                                exec_prefix=exec_prefix,
                                passes=5,
                                rounds_per_pass=5,
                                is_simd=False,
                            )
                            if k in retry_batch:
                                res = retry_batch[k]
                        row_passed = True
                        for opk in ("dec", "enc"):
                            if opk in res and _is_wall_fail(res[opk]):
                                row_passed = False
                                wall_failures.append(
                                    {
                                        "key": k,
                                        "isa": isa,
                                        "op": opk,
                                        **res[opk],
                                        "retried": retried,
                                    }
                                )
                        res["retried"] = retried
                        res["passed"] = row_passed
                        perf_by_key_isa.setdefault(k, {})[isa] = res

        # 2. All 11 `vasn-simd` microkernels × 2 ISAs
        simd_keys_seen: list[str] = []
        for isa in ("avx2", "swar"):
            b_bin = base_build_dir / f"bench_simd_{isa}"
            c_bin = cand_build_dir / f"bench_simd_{isa}"
            if not b_bin.exists() or not c_bin.exists():
                continue
            _log(f"      [{isa}/simd] 11 vasn-simd microkernels ({passes}x{rounds_per_pass})...")
            skeys, batch = _run_ab_wallclock_batch(
                b_bin,
                c_bin,
                None,
                tier=None,
                keys=None,
                exec_prefix=exec_prefix,
                passes=passes,
                rounds_per_pass=rounds_per_pass,
                is_simd=True,
            )
            for k in skeys:
                if k not in simd_keys_seen:
                    simd_keys_seen.append(k)
                res = batch[k]
                retried = False
                if any(_needs_retry(res[opk]) for opk in ("dec", "enc") if opk in res):
                    retried = True
                    _log(f"      [ab] 5x5 isolated confirmation retry for {k} ({isa})...")
                    _, retry_batch = _run_ab_wallclock_batch(
                        b_bin,
                        c_bin,
                        None,
                        tier=None,
                        keys=[k],
                        exec_prefix=exec_prefix,
                        passes=5,
                        rounds_per_pass=5,
                        is_simd=True,
                    )
                    if k in retry_batch:
                        res = retry_batch[k]
                row_passed = True
                for opk in ("dec", "enc"):
                    if opk in res and _is_wall_fail(res[opk]):
                        row_passed = False
                        wall_failures.append(
                            {
                                "key": k,
                                "isa": isa,
                                "op": opk,
                                **res[opk],
                                "retried": retried,
                            }
                        )
                res["retried"] = retried
                res["passed"] = row_passed
                perf_by_key_isa.setdefault(k, {})[isa] = res
        for k in simd_keys_seen:
            if k not in ordered_keys:
                ordered_keys.append(k)

    # Assemble ordered 35-row Performance Table data
    perf_rows: list[dict[str, Any]] = []
    for k in ordered_keys:
        by_isa = perf_by_key_isa.get(k, {})
        if not by_isa:
            continue
        avx = by_isa.get("avx2")
        sw = by_isa.get("swar")
        ref = avx or sw
        assert ref is not None
        row_ok = all(v.get("passed", True) for v in by_isa.values())
        perf_rows.append(
            {
                "key": k,
                "is_simd": k.startswith("simd_"),
                "wire_bytes": ref["wire_bytes"],
                "peak_arena_base": ref["peak_arena_base"],
                "peak_arena_cand": ref["peak_arena_cand"],
                "avx2": avx,
                "swar": sw,
                "passed": row_ok,
            }
        )

    # Assemble complete BIN Footprint Table data (6 generated modules + 4 linked binaries)
    bin_rows: list[dict[str, Any]] = []
    try:
        b_asm = asm_profile.profile_build_dir(base_build_dir, tiers=TIERS)
        c_asm = asm_profile.profile_build_dir(cand_build_dir, tiers=TIERS)
        b_mods = b_asm.get("linked_avx2", {}).get("modules", {})
        c_mods = c_asm.get("linked_avx2", {}).get("modules", {})
        for mod_name, _, _ in asm_profile.GENERATED_MODS:
            bm = b_mods.get(mod_name, {"text": 0, "rodata": 0, "total": 0})
            cm = c_mods.get(mod_name, {"text": 0, "rodata": 0, "total": 0})
            bin_rows.append(
                {
                    "name": f"{mod_name} (nm)",
                    "kind": "module",
                    "base_text": int(bm.get("text", 0)),
                    "cand_text": int(cm.get("text", 0)),
                    "base_rodata": int(bm.get("rodata", 0)),
                    "cand_rodata": int(cm.get("rodata", 0)),
                    "base_total": int(bm.get("total", 0)),
                    "cand_total": int(cm.get("total", 0)),
                }
            )
    except Exception as exc:  # noqa: BLE001
        _log(f"[WARN][ab] nm module footprint check skipped: {exc}")

    for bin_name in ("bench_table_avx2", "bench_auto_avx2", "bench_table_swar", "bench_auto_swar"):
        bs = _measure_elf_sections(base_build_dir / bin_name)
        cs = _measure_elf_sections(cand_build_dir / bin_name)
        if bs["total"] > 0 or cs["total"] > 0:
            bin_rows.append(
                {
                    "name": f"{bin_name} (size -A)",
                    "kind": "binary",
                    "base_text": bs["text"],
                    "cand_text": cs["text"],
                    "base_rodata": bs["rodata"],
                    "cand_rodata": cs["rodata"],
                    "base_total": bs["total"],
                    "cand_total": cs["total"],
                }
            )

    passed = len(wall_failures) == 0
    reasons: list[str] = []
    if wall_failures:
        reasons.append(
            f"{len(wall_failures)} benchmark op(s) regressed on both median and min beyond +{max_wall_reg_pct:.1f}%."
        )
    else:
        reasons.append(
            f"All {len(perf_rows)} benchmarks (AVX2+BMI2 & SWAR) passed same-core alternating A/B gate (<= +{max_wall_reg_pct:.1f}%)."
        )

    host = collect_metadata()
    return {
        "passed": passed,
        "cpu_model": host.get("cpu_model", "unknown"),
        "isolation": {
            "pin_cpu": pin_cpu,
            "aslr_disabled": bool(_aslr_disable_prefix()),
            "code_alignment_bytes": CODE_ALIGNMENT_BYTES,
            "passes": passes,
            "rounds_per_pass": rounds_per_pass,
        },
        "base_build_dir": str(base_build_dir),
        "cand_build_dir": str(cand_build_dir),
        "thresholds": {
            "max_wallclock_regression_pct": max_wall_reg_pct,
            "max_ir_regression_pct": max_ir_reg_pct,
            "max_mem_regression_pct": max_mem_reg_pct,
        },
        "perf_rows": perf_rows,
        "bin_rows": bin_rows,
        "wallclock_failures": wall_failures,
        "reasons": reasons,
    }


def format_ab_gate(report: dict[str, Any]) -> str:
    """Render the canonical STRICT 2-TABLE Markdown report (Table 1: Performance, Table 2: BIN)."""
    lines: list[str] = []
    status = "PASS" if report.get("passed") else "FAIL"
    iso = report.get("isolation") or {}
    lines.append(f"## Full Same-Core Alternating A/B Report: **{status}**")
    lines.append(
        f"- Host: `{report.get('cpu_model', 'unknown')}` | Isolation: `pin_cpu={iso.get('pin_cpu')}`, "
        f"`aslr_off={iso.get('aslr_disabled')}`, `align={iso.get('code_alignment_bytes')}B`, "
        f"`{iso.get('passes')}x{iso.get('rounds_per_pass')}` alternating `[base, cand]`/`[cand, base]`"
    )
    lines.append(
        f"- Base: `{report.get('base_build_dir')}` -> Cand: `{report.get('cand_build_dir')}`"
    )
    for r in report.get("reasons", []):
        lines.append(f"- {r}")

    # TABLE 1: Performance (all scenes, streams & SIMD microkernels — zero omissions)
    perf_rows = report.get("perf_rows", [])
    lines.append("")
    lines.append(f"### Table 1. Performance (All {len(perf_rows)} Benchmarks — 0 Omissions, Same-Core Alternating A/B)")
    lines.append(
        "| Benchmark | AvgB | AVX2 Dec (`Base -> Cand` ns, `Δ%`, Gbps) | AVX2 Enc (`Base -> Cand` ns, `Δ%`, Gbps) | SWAR `Dec / Enc Δ%` | `PeakArena` (`Base -> Cand`) | Gate |"
    )
    lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | :---: |")
    for r in perf_rows:
        wb = float(r.get("wire_bytes", 0.0))
        wb_s = f"{wb:.0f}" if abs(wb - round(wb)) < 1e-6 else f"{wb:.1f}"
        avx = r.get("avx2")
        sw = r.get("swar")
        is_simd = bool(r.get("is_simd"))
        ns_fmt = ".2f" if is_simd else ".1f"

        def fmt_op(op_d: dict[str, float] | None) -> str:
            if not op_d:
                return "-"
            b_ns = format(op_d["base_med_ns"], f",{ns_fmt}")
            c_ns = format(op_d["cand_med_ns"], f",{ns_fmt}")
            d_p = op_d["med_delta_pct"]
            gbps = op_d.get("cand_gbps", 0.0)
            return f"`{b_ns} -> {c_ns}` (**{d_p:+.2f}%**, {gbps:.2f}G)"

        avx_dec_s = fmt_op(avx.get("dec") if avx else None)
        avx_enc_s = fmt_op(avx.get("enc") if avx else None)
        if sw:
            sd = f"{sw['dec']['med_delta_pct']:+.2f}%"
            se = f"{sw['enc']['med_delta_pct']:+.2f}%" if sw.get("enc") else "-"
            sw_s = f"`{sd} / {se}`"
        else:
            sw_s = "-"

        pk_b = int(r.get("peak_arena_base", 0) or 0)
        pk_c = int(r.get("peak_arena_cand", 0) or 0)
        if pk_b > 0 and pk_c > 0:
            ratio = pk_b / pk_c
            ar_s = f"`{pk_b/1024:.1f} -> {pk_c/1024:.1f} KB` ({ratio:.2f}x)"
        else:
            ar_s = "-"

        gate_s = "PASS" if r.get("passed", True) else "**FAIL**"
        lines.append(
            f"| `{r['key']}` | {wb_s} | {avx_dec_s} | {avx_enc_s} | {sw_s} | {ar_s} | {gate_s} |"
        )

    # TABLE 2: BIN Footprint Impact (all 6 generated modules + 4 linked binaries)
    bin_rows = report.get("bin_rows", [])
    lines.append("")
    lines.append("### Table 2. Linked BIN Footprint Impact (`.text` / `.rodata` / Total)")
    lines.append(
        "| Artifact | Base `.text` | Cand `.text` | `.text` Δ | Base `.rodata` | Cand `.rodata` | `.rodata` Δ | Total Δ |"
    )
    lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    for b in bin_rows:
        bt, ct = b["base_text"], b["cand_text"]
        br, cr = b["base_rodata"], b["cand_rodata"]
        btot, ctot = b["base_total"], b["cand_total"]
        dt_b = ct - bt
        dt_p = _pct_change(bt, ct)
        dr_b = cr - br
        dr_p = _pct_change(br, cr)
        dtot_b = ctot - btot
        dtot_p = _pct_change(btot, ctot)
        lines.append(
            f"| `{b['name']}` | {bt:,} | {ct:,} | `{dt_b:+,}` ({dt_p:+.2f}%) | "
            f"{br:,} | {cr:,} | `{dr_b:+,}` ({dr_p:+.2f}%) | **`{dtot_b:+,} B` ({dtot_p:+.2f}%)** |"
        )

    return "\n".join(lines)


run_ab_report = run_ab_gate
format_ab_report = format_ab_gate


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
    ab_gate_result: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Evaluate Tiered Pareto Judge (Primary Gain + Noise-Aware Guardrails + Strict A/B Non-Regression + Conformance)."""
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

    # Gate 2: Guardrails (Non-Target Regressions + Runtime ASM Frame/Push Warnings)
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

    # Surface any stack-frame or callee-saved push growth in tracked runtime functions
    asm_frame_warnings: list[dict[str, Any]] = []
    rt_labels = {lbl for lbl, _ in asm_profile.TRACKED_RUNTIME_FUNCTIONS}
    for prof_key in ("hot_functions_avx2", "hot_functions_swar"):
        b_hf = baseline.get("asm_profile", {}).get(prof_key, {})
        c_hf = candidate.get("asm_profile", {}).get(prof_key, {})
        for lbl in sorted(rt_labels):
            if lbl not in b_hf or lbl not in c_hf:
                continue
            b_fr, c_fr = int(b_hf[lbl].get("stack_frame_bytes", 0)), int(c_hf[lbl].get("stack_frame_bytes", 0))
            b_pu, c_pu = int(b_hf[lbl].get("callee_saved_pushes", 0)), int(c_hf[lbl].get("callee_saved_pushes", 0))
            if c_fr > b_fr or c_pu > b_pu:
                asm_frame_warnings.append(
                    {
                        "profile": prof_key,
                        "function": lbl,
                        "base_frame": b_fr,
                        "cand_frame": c_fr,
                        "base_pushes": b_pu,
                        "cand_pushes": c_pu,
                    }
                )

    guardrail_reasons: list[str] = []
    if regressions:
        guardrail_reasons.append(
            f"{len(regressions)} non-target benchmark regression(s) exceeded noise-aware floor."
        )

    guardrail_passed = len(regressions) == 0

    # Gate 2b: Strict Monotonic Non-Regression A/B Gate (when --ab-base-build provided)
    ab_passed = True if ab_gate_result is None else bool(ab_gate_result.get("passed", False))
    ab_reasons: list[str] = [] if ab_gate_result is None else list(ab_gate_result.get("reasons", []))

    conformance_passed = bool(conformance_result.get("passed", False))
    keep = primary_passed and guardrail_passed and ab_passed and conformance_passed
    reasons: list[str] = []
    if keep:
        reasons.append(
            "Primary goal met, all noise-aware & strict A/B non-regression guardrails passed, and conformance green."
        )
    else:
        reasons.extend(primary_reasons)
        reasons.extend(guardrail_reasons)
        if not ab_passed:
            reasons.extend(ab_reasons)
        if not conformance_passed:
            failed_checks = [c["name"] for c in conformance_result.get("checks", []) if not c["passed"]]
            reasons.append(f"Conformance gate failed: {', '.join(failed_checks)}.")

    verdict_out: dict[str, Any] = {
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
            "asm_runtime_frame_warnings": asm_frame_warnings,
            "reasons": guardrail_reasons,
        },
        "conformance": conformance_result,
        "reasons": reasons,
    }
    if ab_gate_result is not None:
        verdict_out["ab_non_regression_gate"] = ab_gate_result
    return verdict_out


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
    """Render concise v2 baseline summary showing all 3 scenes × 2 tiers + SWAR/AVX2 speedups + SIMD + footprints."""
    lines: list[str] = []
    meta = snap["metadata"]
    avx2_b = snap["benchmarks"]["avx2"]["benchmarks"]
    swar_b = snap["benchmarks"]["swar"]["benchmarks"]
    noisy = [k for k, v in avx2_b.items() if _is_entry_noisy(v)]

    iso = meta.get("isolation") or {}
    preempt_tot = 0
    max_spread = 0.0
    for bmap in (swar_b, avx2_b):
        for v in bmap.values():
            for opk in ("dec", "enc"):
                st = v.get(opk)
                if isinstance(st, dict):
                    preempt_tot += int(st.get("preempted_rounds", 0))
                    max_spread = max(max_spread, float(st.get("pass_spread_pct", 0.0)))

    lines.append(
        f"=== vasn v2 LTE Live-Traffic Snapshot (commit={meta['git_commit']}, "
        f"wall={meta['wall_seconds']}s, cpu={meta['cpu_model']}, benchmarks={len(avx2_b)}, noisy={len(noisy)}) ==="
    )
    if iso:
        lines.append(
            f"Isolation: pin_cpu={iso.get('pin_cpu')}, aslr_off={iso.get('aslr_disabled')}, "
            f"align={iso.get('code_alignment_bytes', 0)}B, "
            f"interleaved={iso.get('interleaved_passes', 1)}x{iso.get('rounds_per_pass', 11)}, "
            f"preempted_rounds_discarded={preempt_tot}, max_pass_spread={max_spread:.2f}%"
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

    # Linked footprints (all 6 table/auto crates)
    mods = snap["asm_profile"]["linked_avx2"]["modules"]
    lines.append("")
    lines.append("### Linked Per-Tier Binary Footprints (`bench_{table,auto}_avx2`, bytes)")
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


def _load_corpus_map(traffic_dir: Path) -> dict[str, dict[str, Any]]:
    """Load `corpus.tsv` rows keyed by message key."""
    out: dict[str, dict[str, Any]] = {}
    for line in (traffic_dir / "corpus.tsv").read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) < 7:
            continue
        out[cols[1]] = {
            "idx": int(cols[0]),
            "key": cols[1],
            "protocol": cols[2],
            "root_type": cols[3],
            "size_bucket": cols[4],
            "ue_profile": cols[5],
            "hex": cols[6],
            "wire_bytes": len(cols[6]) // 2,
        }
    return out


def _run_drilldown_json(
    bin_path: Path,
    traffic_dir: Path,
    tier: str,
    *,
    scene: str | None = None,
    outer_only: bool = False,
    only_key: str | None = None,
    filter_sub: str | None = None,
    pin_cpu: int | None = None,
) -> dict[str, dict[str, Any]]:
    cmd = [
        *_bench_exec_prefix(pin_cpu),
        str(bin_path),
        "--traffic-dir",
        str(traffic_dir),
        "--tier",
        tier,
        "--drilldown",
        "--json",
    ]
    if scene and scene != "all":
        cmd.extend(["--scene", scene])
    if outer_only:
        cmd.append("--outer-only")
    if only_key:
        cmd.extend(["--only", only_key])
    if filter_sub:
        cmd.extend(["--filter", filter_sub])
    data = json.loads(_run(cmd).stdout)
    return {m["key"]: m for m in data.get("messages", [])}


def _print_top_table(title: str, rows: list[dict[str, Any]], limit: int) -> None:
    print(f"\n### {title}")
    print(
        "| Message Key | Proto | Hits | Bytes | Auto Dec ns | Dec ns/B | Dec% | "
        "Auto Enc ns | Enc ns/B | Enc% | Est Save (us) | Table/Auto (D/E) | AVX2/SWAR (D/E) |"
    )
    print("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: | :---: |")
    for r in rows[:limit]:
        ta_d = f"{r['ta_dec']:.2f}x" if r.get("ta_dec") else "-"
        ta_e = f"{r['ta_enc']:.2f}x" if r.get("ta_enc") else "-"
        av_d = f"{r['avx_dec']:.2f}x" if r.get("avx_dec") else "-"
        av_e = f"{r['avx_enc']:.2f}x" if r.get("avx_enc") else "-"
        print(
            f"| `{r['key']}` | `{r['protocol']}` | {r['hits']} | {r['wire_bytes']:,} | "
            f"{r['dec_ns']:.1f} | {r['dec_ns_b']:.2f} | {r['dec_share_pct']:.1f}% | "
            f"{r['enc_ns']:.1f} | {r['enc_ns_b']:.2f} | {r['enc_share_pct']:.1f}% | "
            f"{r['est_save_us']:.1f} | {ta_d} / {ta_e} | {av_d} / {av_e} |"
        )


def run_top(args: argparse.Namespace) -> int:
    """Step-1 Top-Down ranking separated into pure APER and UPER tracks."""
    build_dir: Path = args.build_dir
    ref_ns_b = float(args.ref_ns_per_b)
    scene = args.scene
    pin_cpu = _select_quiet_cpu(args.pin_cpu)
    try:
        build_info = _build_isolated_workspace(
            build_dir,
            tiers=("table", "auto"),
            include_optional_isa=False,
            resume_build=args.resume_build,
            build_simd=False,
            traffic_cache_dir=args.traffic_cache,
            force_regen_traffic=args.regen_traffic,
        )
        traffic_dir = Path(build_info["traffic_dir"])
        _log(f"[top] Measuring table/auto × avx2/swar × full/outer-only on scene={scene} (pin_cpu={pin_cpu})...")

        auto_avx_full = _run_drilldown_json(build_dir / "bench_auto_avx2", traffic_dir, "auto", scene=scene, outer_only=False, pin_cpu=pin_cpu)
        auto_avx_outer = _run_drilldown_json(build_dir / "bench_auto_avx2", traffic_dir, "auto", scene=scene, outer_only=True, pin_cpu=pin_cpu)
        tab_avx_full = _run_drilldown_json(build_dir / "bench_table_avx2", traffic_dir, "table", scene=scene, outer_only=False, pin_cpu=pin_cpu)
        tab_avx_outer = _run_drilldown_json(build_dir / "bench_table_avx2", traffic_dir, "table", scene=scene, outer_only=True, pin_cpu=pin_cpu)
        auto_swar_full = _run_drilldown_json(build_dir / "bench_auto_swar", traffic_dir, "auto", scene=scene, outer_only=False, pin_cpu=pin_cpu)
        auto_swar_outer = _run_drilldown_json(build_dir / "bench_auto_swar", traffic_dir, "auto", scene=scene, outer_only=True, pin_cpu=pin_cpu)

        def build_rows(
            keys: list[str],
            *,
            mode: str,
        ) -> list[dict[str, Any]]:
            # mode == "aper_outer": pure APER outer framing for S1AP/X2AP
            # mode == "uper_all": LTE-RRC full messages + S1AP/X2AP inner UPER (`full - outer`)
            raw_rows: list[dict[str, Any]] = []
            for k in keys:
                af = auto_avx_full[k]
                ao = auto_avx_outer[k]
                tf = tab_avx_full[k]
                to = tab_avx_outer[k]
                sf = auto_swar_full[k]
                so = auto_swar_outer[k]
                hits = int(af["schedule_hits"])
                wb = int(af["wire_bytes"])
                proto = af["protocol"]

                if mode == "aper_outer":
                    dec_ns = float(ao["dec"]["median_ns"])
                    enc_ns = float(ao["enc"]["median_ns"])
                    t_dec = float(to["dec"]["median_ns"])
                    t_enc = float(to["enc"]["median_ns"])
                    s_dec = float(so["dec"]["median_ns"])
                    s_enc = float(so["enc"]["median_ns"])
                    label_key = k
                    label_proto = proto
                else:
                    if proto == "lte-rrc":
                        dec_ns = float(af["dec"]["median_ns"])
                        enc_ns = float(af["enc"]["median_ns"])
                        t_dec = float(tf["dec"]["median_ns"])
                        t_enc = float(tf["enc"]["median_ns"])
                        s_dec = float(sf["dec"]["median_ns"])
                        s_enc = float(sf["enc"]["median_ns"])
                        label_key = k
                        label_proto = "lte-rrc"
                    else:
                        dec_ns = max(0.0, float(af["dec"]["median_ns"]) - float(ao["dec"]["median_ns"]))
                        enc_ns = max(0.0, float(af["enc"]["median_ns"]) - float(ao["enc"]["median_ns"]))
                        if dec_ns < 50.0 and enc_ns < 50.0:
                            continue
                        t_dec = max(0.0, float(tf["dec"]["median_ns"]) - float(to["dec"]["median_ns"]))
                        t_enc = max(0.0, float(tf["enc"]["median_ns"]) - float(to["enc"]["median_ns"]))
                        s_dec = max(0.0, float(sf["dec"]["median_ns"]) - float(so["dec"]["median_ns"]))
                        s_enc = max(0.0, float(sf["enc"]["median_ns"]) - float(so["enc"]["median_ns"]))
                        label_key = f"{k} [inner-UPER]"
                        label_proto = f"{proto}->rrc"

                est_save_ns = hits * (
                    max(0.0, dec_ns - wb * ref_ns_b) + max(0.0, enc_ns - wb * ref_ns_b)
                )
                raw_rows.append(
                    {
                        "key": label_key,
                        "raw_key": k,
                        "protocol": label_proto,
                        "size_bucket": af["size_bucket"],
                        "hits": hits,
                        "wire_bytes": wb,
                        "dec_ns": dec_ns,
                        "enc_ns": enc_ns,
                        "dec_ns_b": (dec_ns / wb) if wb > 0 else 0.0,
                        "enc_ns_b": (enc_ns / wb) if wb > 0 else 0.0,
                        "ta_dec": (t_dec / dec_ns) if dec_ns > 0 else 0.0,
                        "ta_enc": (t_enc / enc_ns) if enc_ns > 0 else 0.0,
                        "avx_dec": (s_dec / dec_ns) if dec_ns > 0 else 0.0,
                        "avx_enc": (s_enc / enc_ns) if enc_ns > 0 else 0.0,
                        "w_dec_ns": hits * dec_ns,
                        "w_enc_ns": hits * enc_ns,
                        "est_save_us": est_save_ns / 1000.0,
                    }
                )

            tot_d = sum(r["w_dec_ns"] for r in raw_rows)
            tot_e = sum(r["w_enc_ns"] for r in raw_rows)
            for r in raw_rows:
                r["dec_share_pct"] = (r["w_dec_ns"] / tot_d * 100.0) if tot_d > 0 else 0.0
                r["enc_share_pct"] = (r["w_enc_ns"] / tot_e * 100.0) if tot_e > 0 else 0.0
            raw_rows.sort(key=lambda r: (-r["est_save_us"], -(r["w_dec_ns"] + r["w_enc_ns"])))
            return raw_rows

        all_keys = sorted(auto_avx_full.keys())
        aper_keys = [k for k in all_keys if auto_avx_full[k]["protocol"] in ("s1ap", "x2ap")]

        aper_rows = build_rows(aper_keys, mode="aper_outer")
        uper_rows = build_rows(all_keys, mode="uper_all")

        aper_small = [r for r in aper_rows if r["wire_bytes"] <= 1024 and r["hits"] >= 1]
        aper_small.sort(key=lambda r: (-(r["w_dec_ns"] + r["w_enc_ns"]), -r["dec_ns_b"]))
        uper_small = [r for r in uper_rows if r["protocol"] == "lte-rrc" and r["wire_bytes"] <= 1024 and r["hits"] >= 1]
        uper_small.sort(key=lambda r: (-(r["w_dec_ns"] + r["w_enc_ns"]), -r["dec_ns_b"]))

        print(f"## Top-Down Stream Ranking (scene=`{scene}`, ref=`{ref_ns_b:.1f} ns/B`, tiers=`table`/`auto`)")
        _print_top_table("1A. APER TOP Streams (S1AP + X2AP, pure outer framing `--outer-only`)", aper_rows, args.top)
        _print_top_table("1B. APER Small/Medium (`<= 1 KB`) High-Frequency Streams", aper_small, min(args.top, 8))
        _print_top_table("2A. UPER TOP Streams (LTE-RRC Uu + S1AP/X2AP inner UPER `full - outer`)", uper_rows, args.top)
        _print_top_table("2B. UPER Small/Medium (`<= 1 KB`) High-Frequency LTE-RRC Uu Streams", uper_small, min(args.top, 8))

        if args.out:
            payload = {
                "scene": scene,
                "ref_ns_per_b": ref_ns_b,
                "aper_top": aper_rows,
                "aper_small": aper_small,
                "uper_top": uper_rows,
                "uper_small": uper_small,
            }
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
            _log(f"[top] Saved JSON report to {args.out}")
        return 0
    finally:
        if not args.keep_tmp and build_dir.exists():
            shutil.rmtree(build_dir, ignore_errors=True)


def _parse_valgrind_int(text: str, pattern: str) -> int | None:
    m = re.search(pattern, text)
    if not m:
        return None
    return int(m.group(1).replace(",", ""))


def _summarize_tracer_spans(tracer_cli: Path, msg_info: dict[str, Any]) -> dict[str, Any]:
    proto = msg_info["protocol"]
    rule = "uper" if proto == "lte-rrc" else "aper"
    schema_dir = _resolve_schema_dir(proto)
    asn_files = sorted(str(p) for p in schema_dir.glob("*.asn"))
    cmd = [
        str(tracer_cli),
        "decode",
        "--rule",
        rule,
        "--type",
        msg_info["root_type"],
        "--format",
        "json-spans",
        "--hex",
        msg_info["hex"],
    ]
    for f in asn_files:
        cmd.extend(["--schema", f])
    proc = _run(cmd, check=False)
    if proc.returncode != 0:
        return {"available": False, "error": (proc.stderr or proc.stdout or "").strip()[:300]}
    doc = json.loads(proc.stdout)
    spans = doc.get("spans", [])
    role_bits: dict[str, int] = {}
    role_cnt: dict[str, int] = {}
    type_cnt: dict[str, int] = {}
    type_bits: dict[str, int] = {}
    for sp in spans:
        role = str(sp.get("role", "unknown"))
        blen = int(sp.get("bitLen", 0))
        ty = str(sp.get("type", "unknown"))
        role_bits[role] = role_bits.get(role, 0) + blen
        role_cnt[role] = role_cnt.get(role, 0) + 1
        type_cnt[ty] = type_cnt.get(ty, 0) + 1
        type_bits[ty] = type_bits.get(ty, 0) + blen
    return {
        "available": True,
        "total_bits": int(doc.get("totalBits", 0)),
        "total_spans": len(spans),
        "role_bits": dict(sorted(role_bits.items(), key=lambda kv: -kv[1])),
        "role_counts": role_cnt,
        "top_types_by_count": sorted(type_cnt.items(), key=lambda kv: -kv[1])[:12],
        "top_types_by_bits": sorted(type_bits.items(), key=lambda kv: -kv[1])[:12],
    }


def _run_callgrind(bin_cmd: list[str], top_n: int) -> dict[str, Any]:
    if not shutil.which("valgrind") or not shutil.which("callgrind_annotate"):
        return {"available": False, "error": "valgrind or callgrind_annotate not installed"}
    with tempfile.TemporaryDirectory(prefix="vasn_cg_") as td:
        cg_out = Path(td) / "callgrind.out"
        proc = _run(
            [
                "valgrind",
                "--tool=callgrind",
                "--collect-atstart=no",
                "--toggle-collect=*vasn_profile_loop_*",
                f"--callgrind-out-file={cg_out}",
                *bin_cmd,
            ],
            check=False,
        )
        if proc.returncode != 0 or not cg_out.exists():
            return {"available": False, "error": (proc.stderr or "").strip()[-400:]}
        stderr = proc.stderr or ""
        fallback_ir = (
            _parse_valgrind_int(stderr, r"Collected\s*:\s*([\d,]+)")
            or _parse_valgrind_int(stderr, r"I\s+refs:\s+([\d,]+)")
            or 0
        )
        total_ir = 0
        ann = _run(["callgrind_annotate", "--inclusive=no", "--auto=no", str(cg_out)], check=False)
        rows: list[dict[str, Any]] = []
        fn_re = re.compile(r"^\s*([\d,]+)\s+\(\s*([\d.]+)%\)\s+(.+)$")
        for line in (ann.stdout or "").splitlines():
            m = fn_re.match(line)
            if not m:
                continue
            ir = int(m.group(1).replace(",", ""))
            pct = float(m.group(2))
            sym = m.group(3).strip()
            if sym == "PROGRAM TOTALS":
                total_ir = ir
                continue
            if ":" in sym:
                sym = sym.split(":", 1)[1]
            sym = asm_profile.strip_rust_hash(sym)
            rows.append({"ir": ir, "pct": pct, "symbol": sym})
            if len(rows) >= top_n:
                break
        if total_ir == 0:
            total_ir = fallback_ir
        return {"available": True, "total_ir": total_ir, "top_functions": rows}


def _run_cachegrind(bin_cmd: list[str]) -> dict[str, Any]:
    if not shutil.which("valgrind"):
        return {"available": False, "error": "valgrind not installed"}
    with tempfile.TemporaryDirectory(prefix="vasn_cacheg_") as td:
        out_f = Path(td) / "cachegrind.out"
        proc = _run(
            [
                "valgrind",
                "--tool=cachegrind",
                "--cache-sim=yes",
                "--branch-sim=yes",
                f"--cachegrind-out-file={out_f}",
                *bin_cmd,
            ],
            check=False,
        )
        stderr = proc.stderr or ""
        if proc.returncode != 0:
            return {"available": False, "error": stderr.strip()[-400:]}
        i_refs = _parse_valgrind_int(stderr, r"I\s+refs:\s+([\d,]+)") or 0
        i1_miss = _parse_valgrind_int(stderr, r"I1\s+misses:\s+([\d,]+)") or 0
        lli_miss = _parse_valgrind_int(stderr, r"LLi\s+misses:\s+([\d,]+)") or 0
        d_m = re.search(r"D\s+refs:\s+([\d,]+)\s+\(\s*([\d,]+)\s+rd\s+\+\s+([\d,]+)\s+wr\)", stderr)
        d_refs, d_rd, d_wr = (
            (int(d_m.group(1).replace(",", "")), int(d_m.group(2).replace(",", "")), int(d_m.group(3).replace(",", "")))
            if d_m
            else (0, 0, 0)
        )
        d1_m = re.search(r"D1\s+misses:\s+([\d,]+)\s+\(\s*([\d,]+)\s+rd\s+\+\s+([\d,]+)\s+wr\)", stderr)
        d1_miss, d1_rd, d1_wr = (
            (int(d1_m.group(1).replace(",", "")), int(d1_m.group(2).replace(",", "")), int(d1_m.group(3).replace(",", "")))
            if d1_m
            else (0, 0, 0)
        )
        lld_m = re.search(r"LLd\s+misses:\s+([\d,]+)\s+\(\s*([\d,]+)\s+rd\s+\+\s+([\d,]+)\s+wr\)", stderr)
        lld_miss = int(lld_m.group(1).replace(",", "")) if lld_m else 0
        br_m = re.search(r"Branches:\s+([\d,]+)\s+\(\s*([\d,]+)\s+cond\s+\+\s+([\d,]+)\s+ind\)", stderr)
        br_tot, br_cond, br_ind = (
            (int(br_m.group(1).replace(",", "")), int(br_m.group(2).replace(",", "")), int(br_m.group(3).replace(",", "")))
            if br_m
            else (0, 0, 0)
        )
        mp_m = re.search(r"Mispredicts:\s+([\d,]+)\s+\(\s*([\d,]+)\s+cond\s+\+\s+([\d,]+)\s+ind\)", stderr)
        mp_tot, mp_cond, mp_ind = (
            (int(mp_m.group(1).replace(",", "")), int(mp_m.group(2).replace(",", "")), int(mp_m.group(3).replace(",", "")))
            if mp_m
            else (0, 0, 0)
        )
        return {
            "available": True,
            "i_refs": i_refs,
            "i1_misses": i1_miss,
            "lli_misses": lli_miss,
            "d_refs": d_refs,
            "d_rd": d_rd,
            "d_wr": d_wr,
            "d1_misses": d1_miss,
            "d1_rd_misses": d1_rd,
            "d1_wr_misses": d1_wr,
            "lld_misses": lld_miss,
            "branches": br_tot,
            "cond_branches": br_cond,
            "ind_branches": br_ind,
            "mispredicts": mp_tot,
            "cond_mispredicts": mp_cond,
            "ind_mispredicts": mp_ind,
        }


def run_inspect(args: argparse.Namespace) -> int:
    """Step-2 single-message deep inspection (4-way timing + tracer spans + callgrind + cachegrind)."""
    build_dir: Path = args.build_dir
    msg_key: str = args.msg
    tier: str = args.tier
    op: str = args.op
    pin_cpu = _select_quiet_cpu(args.pin_cpu)
    try:
        build_info = _build_isolated_workspace(
            build_dir,
            tiers=("table", "auto"),
            include_optional_isa=False,
            resume_build=args.resume_build,
            build_simd=False,
            traffic_cache_dir=args.traffic_cache,
            force_regen_traffic=args.regen_traffic,
        )
        traffic_dir = Path(build_info["traffic_dir"])
        corpus_map = _load_corpus_map(traffic_dir)
        if msg_key not in corpus_map:
            raise SystemExit(f"Message key {msg_key!r} not found in {traffic_dir / 'corpus.tsv'}")
        minfo = corpus_map[msg_key]
        wb = minfo["wire_bytes"]

        # 1. 4-way timing ratios (Table vs Auto, Full vs Outer, SWAR vs AVX2, Dec vs Enc)
        t_full = _run_drilldown_json(build_dir / "bench_table_avx2", traffic_dir, "table", only_key=msg_key, outer_only=False, pin_cpu=pin_cpu)[msg_key]
        t_out = _run_drilldown_json(build_dir / "bench_table_avx2", traffic_dir, "table", only_key=msg_key, outer_only=True, pin_cpu=pin_cpu)[msg_key]
        a_full = _run_drilldown_json(build_dir / "bench_auto_avx2", traffic_dir, "auto", only_key=msg_key, outer_only=False, pin_cpu=pin_cpu)[msg_key]
        a_out = _run_drilldown_json(build_dir / "bench_auto_avx2", traffic_dir, "auto", only_key=msg_key, outer_only=True, pin_cpu=pin_cpu)[msg_key]
        s_full = _run_drilldown_json(build_dir / "bench_auto_swar", traffic_dir, "auto", only_key=msg_key, outer_only=False, pin_cpu=pin_cpu)[msg_key]
        s_out = _run_drilldown_json(build_dir / "bench_auto_swar", traffic_dir, "auto", only_key=msg_key, outer_only=True, pin_cpu=pin_cpu)[msg_key]

        print(
            f"## Single-Message Inspection: `{msg_key}` (`{minfo['protocol']}` / `{minfo['root_type']}`, "
            f"{wb:,} B, bucket=`{minfo['size_bucket']}`, tier=`{tier}`, op=`{op}`, outer_only={args.outer_only})"
        )
        print("\n### 1. Timing Matrix (`ns` and `ns/B`)")
        print("| Mode | Dec ns | Dec ns/B | Enc ns | Enc ns/B |")
        print("| :--- | ---: | ---: | ---: | ---: |")
        for lbl, rec in (
            ("Table / AVX2 (full)", t_full),
            ("Auto  / AVX2 (full)", a_full),
            ("Auto  / SWAR (full)", s_full),
            ("Table / AVX2 (outer-only)", t_out),
            ("Auto  / AVX2 (outer-only)", a_out),
            ("Auto  / SWAR (outer-only)", s_out),
        ):
            dn, en = float(rec["dec"]["median_ns"]), float(rec["enc"]["median_ns"])
            print(f"| {lbl} | {dn:.1f} | {dn/wb:.2f} | {en:.1f} | {en/wb:.2f} |")

        ref_rec = a_out if args.outer_only else a_full
        if op == "both":
            ref_ns = float(ref_rec["dec"]["median_ns"]) + float(ref_rec["enc"]["median_ns"])
        else:
            ref_ns = float(ref_rec[op]["median_ns"])
        if args.iters > 0:
            iters = args.iters
        else:
            # Target ~30ms native codec work -> ~1-2s under Valgrind, ensuring >99% loop purity in cachegrind
            iters = max(20, min(50_000, int(30_000_000.0 / max(ref_ns, 50.0))))

        # 2. Tracer structural census
        tracer_cli = build_dir / "target_swar" / "release" / "vasn-tracer-cli"
        tracer_info = _summarize_tracer_spans(tracer_cli, minfo)
        print("\n### 2. ASN.1 Wire Structure (`vasn-tracer-cli` outer root)")
        if tracer_info.get("available"):
            tb = max(1, tracer_info["total_bits"])
            print(f"- Total decoded bits: `{tracer_info['total_bits']}` ({tracer_info['total_spans']} spans)")
            print("| SpanRole | Bits | Share | Count |")
            print("| :--- | ---: | ---: | ---: |")
            for role, bits in tracer_info["role_bits"].items():
                print(f"| `{role}` | {bits:,} | {bits/tb*100.0:.1f}% | {tracer_info['role_counts'][role]:,} |")
            print("\nTop ASN.1 Types (by span count):")
            print("| ASN.1 Type | Span Count |")
            print("| :--- | ---: |")
            for ty, cnt in tracer_info["top_types_by_count"][:10]:
                print(f"| `{ty}` | {cnt:,} |")
        else:
            print(f"- Tracer unavailable: {tracer_info.get('error')}")

        # 3 & 4. Valgrind Callgrind + Cachegrind on isolated single-msg loop
        profile_cmd = [
            str(build_dir / f"bench_{tier}_avx2"),
            "--traffic-dir",
            str(traffic_dir),
            "--tier",
            tier,
            "--only-msg",
            msg_key,
            "--profile-iters",
            str(iters),
            "--op",
            op,
        ]
        if args.outer_only:
            profile_cmd.append("--outer-only")

        _log(f"[inspect] Running callgrind ({iters} iters, op={op}, outer_only={args.outer_only})...")
        cg = _run_callgrind(profile_cmd, args.top_fns)
        print(f"\n### 3. Deterministic Instruction Profile (`callgrind` loop-only, {iters} iters, `bench_{tier}_avx2`, op=`{op}`)")
        if cg.get("available"):
            tot_ir = cg["total_ir"]
            print(f"- Total `Ir`: `{tot_ir:,}` (~`{tot_ir/iters:,.0f} Ir/msg`, ~`{(tot_ir/iters)/wb:.1f} Ir/Byte`)")
            print("| Self % | Self Ir | Function |")
            print("| ---: | ---: | :--- |")
            for row in cg["top_functions"]:
                print(f"| {row['pct']:.2f}% | {row['ir']:,} | `{row['symbol']}` |")
        else:
            print(f"- Callgrind unavailable: {cg.get('error')}")

        _log(f"[inspect] Running cachegrind --cache-sim=yes --branch-sim=yes ({iters} iters)...")
        cacheg = _run_cachegrind(profile_cmd)
        print(f"\n### 4. Cache & Branch Simulation (`cachegrind --cache-sim=yes --branch-sim=yes`, {iters} iters)")
        if cacheg.get("available"):
            ir = max(1, cacheg["i_refs"])
            dr = max(1, cacheg["d_refs"])
            drd = max(1, cacheg["d_rd"])
            dwr = max(1, cacheg["d_wr"])
            bc = max(1, cacheg["cond_branches"])
            bi = max(1, cacheg["ind_branches"])
            print("| Metric | Total | Per Msg | Rate |")
            print("| :--- | ---: | ---: | ---: |")
            print(f"| Instructions (`Ir`) | {cacheg['i_refs']:,} | {cacheg['i_refs']/iters:,.0f} | {(cacheg['i_refs']/iters)/wb:.1f} Ir/B |")
            print(f"| L1i Misses (`I1mr`) | {cacheg['i1_misses']:,} | {cacheg['i1_misses']/iters:,.1f} | {cacheg['i1_misses']/ir*100.0:.3f}% |")
            print(f"| LL i-Misses (`LLi`) | {cacheg['lli_misses']:,} | {cacheg['lli_misses']/iters:,.1f} | {cacheg['lli_misses']/ir*100.0:.3f}% |")
            print(f"| Data Refs (`Dr+Dw`) | {cacheg['d_refs']:,} | {cacheg['d_refs']/iters:,.0f} | {cacheg['d_rd']/dr*100.0:.0f}% rd / {cacheg['d_wr']/dr*100.0:.0f}% wr |")
            print(f"| L1d Read Miss (`D1mr`) | {cacheg['d1_rd_misses']:,} | {cacheg['d1_rd_misses']/iters:,.1f} | {cacheg['d1_rd_misses']/drd*100.0:.3f}% |")
            print(f"| L1d Write Miss (`D1mw`) | {cacheg['d1_wr_misses']:,} | {cacheg['d1_wr_misses']/iters:,.1f} | {cacheg['d1_wr_misses']/dwr*100.0:.3f}% |")
            print(f"| LL Data Miss (`LLd`) | {cacheg['lld_misses']:,} | {cacheg['lld_misses']/iters:,.1f} | {cacheg['lld_misses']/dr*100.0:.3f}% |")
            print(f"| Cond Branch Mispredict (`Bcm`) | {cacheg['cond_mispredicts']:,} / {cacheg['cond_branches']:,} | {cacheg['cond_mispredicts']/iters:,.1f} | {cacheg['cond_mispredicts']/bc*100.0:.2f}% |")
            print(f"| Ind Branch Mispredict (`Bim`) | {cacheg['ind_mispredicts']:,} / {cacheg['ind_branches']:,} | {cacheg['ind_mispredicts']/iters:,.1f} | {cacheg['ind_mispredicts']/bi*100.0:.2f}% |")
        else:
            print(f"- Cachegrind unavailable: {cacheg.get('error')}")

        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(
                json.dumps(
                    {
                        "message": minfo,
                        "tier": tier,
                        "op": op,
                        "outer_only": args.outer_only,
                        "iters": iters,
                        "timing": {
                            "table_full": t_full,
                            "table_outer": t_out,
                            "auto_full": a_full,
                            "auto_outer": a_out,
                            "swar_full": s_full,
                            "swar_outer": s_out,
                        },
                        "tracer": tracer_info,
                        "callgrind": cg,
                        "cachegrind": cacheg,
                    },
                    indent=2,
                )
                + "\n",
                encoding="utf-8",
            )
        return 0
    finally:
        if not args.keep_tmp and build_dir.exists():
            shutil.rmtree(build_dir, ignore_errors=True)


def run_drilldown(args: argparse.Namespace) -> int:
    """Message-level latency, weighted CPU share, and regression locator."""
    tier = args.tier
    build_dir: Path = args.build_dir
    pin_cpu = _select_quiet_cpu(args.pin_cpu)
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
        cmd = [
            *_bench_exec_prefix(pin_cpu),
            str(bin_path),
            "--traffic-dir",
            str(traffic_dir),
            "--tier",
            tier,
            "--drilldown",
            "--json",
        ]
        if args.scene and args.scene != "all":
            cmd.extend(["--scene", args.scene])
        if args.outer_only:
            cmd.append("--outer-only")
        if args.filter:
            cmd.extend(["--filter", args.filter])

        _log(f"[drilldown] Running {bin_path.name} (scene={args.scene}, outer_only={args.outer_only}, pin_cpu={pin_cpu})...")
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
            print("| Message Key | Bucket | Hits | Bytes | Base Dec | Cand Dec | Dec Δ | Base Enc | Cand Enc | Enc Δ |")
            print("| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
            for _, d_dec, d_enc, bm, m in diffs[: args.top]:
                print(
                    f"| `{m['key']}` | `{m['size_bucket']}` | {m['schedule_hits']} | {m['wire_bytes']:,} | "
                    f"{bm['dec']['median_ns']:.1f} | {m['dec']['median_ns']:.1f} | {d_dec:+.1f}% | "
                    f"{bm['enc']['median_ns']:.1f} | {m['enc']['median_ns']:.1f} | {d_enc:+.1f}% |"
                )
        else:
            if tot_w_dec > 0:
                msgs_sorted = sorted(msgs, key=lambda m: -(m["weighted_dec_share_pct"] + m["weighted_enc_share_pct"]))
            else:
                msgs_sorted = sorted(msgs, key=lambda m: -m["dec"]["median_ns"])
            print(
                f"### Message-Level Drilldown (`{tier}` / `{isa}` / scene=`{args.scene}` / deep={not args.outer_only}, total={len(msgs)} msgs)"
            )
            print("| Message Key | Proto | Bucket | Hits | Bytes | Dec ns | Dec ns/B | Dec%CPU | Enc ns | Enc ns/B | Enc%CPU |")
            print("| :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
            for m in msgs_sorted[: args.top]:
                wb = max(1, m["wire_bytes"])
                print(
                    f"| `{m['key']}` | `{m['protocol']}` | `{m['size_bucket']}` | {m['schedule_hits']} | "
                    f"{m['wire_bytes']:,} | {m['dec']['median_ns']:.1f} | {m['dec']['median_ns']/wb:.2f} | "
                    f"{m['weighted_dec_share_pct']:.2f}% | {m['enc']['median_ns']:.1f} | {m['enc']['median_ns']/wb:.2f} | {m['weighted_enc_share_pct']:.2f}% |"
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
        um = candidate["benchmarks"]["avx2"]["benchmarks"].get("urban_macro_all_auto")
        if um:
            lat_summary = f"`urban_macro_all_auto`: dec `{um['dec']['median_ns']:.1f}ns` / enc `{um['enc']['median_ns']:.1f}ns`"
            tp_summary = f"dec `{um['dec']['gbps']:.2f}` / enc `{um['enc']['gbps']:.2f}` Gbps"

    c_mods = candidate["asm_profile"]["linked_avx2"]["modules"]
    fp_parts = [f"`{m}` {c_mods[m]['total']:,}B" for m in ("lte_rrc_auto", "s1ap_auto", "x2ap_auto") if m in c_mods]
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
            "per-tier isolated binaries `table`/`auto`, `schema_version = 2`). Historical v1 entries `#0–#11` are preserved above.\n\n"
            "| Date | Commit | Target | Entry & Hypothesis | Latency Delta | Throughput | Auto Footprints (`.T+.R`) | SIMD ISA | Conformance | Decision |\n"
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
        p.add_argument(
            "--pin-cpu",
            default="auto",
            help="CPU pinning policy via taskset (`auto` picks quietest non-IRQ core, `none` disables, or CPU index).",
        )

    # 1. baseline
    p_base = sub.add_parser("baseline", help="Build & measure full canonical v2 baseline snapshot (35 benchmarks: table/auto + 11 simd).")
    p_base.add_argument("--out", type=Path, default=DEFAULT_BASELINE_PATH, help="Output JSON snapshot path.")
    p_base.add_argument("--tiers", default="table,auto", help="Comma-separated tiers to measure.")
    p_base.add_argument("--passes", type=int, default=DEFAULT_INTERLEAVED_PASSES, help="Interleaved passes per scene/SIMD (default 3).")
    p_base.add_argument("--rounds-per-pass", type=int, default=DEFAULT_ROUNDS_PER_PASS, help="Timed rounds per pass (default 7; 3x7=21 pooled samples).")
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
    p_run.add_argument("--tiers", default="table,auto", help="Comma-separated tiers to measure.")
    p_run.add_argument("--passes", type=int, default=DEFAULT_INTERLEAVED_PASSES, help="Interleaved passes per scene/SIMD (default 3).")
    p_run.add_argument("--rounds-per-pass", type=int, default=DEFAULT_ROUNDS_PER_PASS, help="Timed rounds per pass (default 7; 3x7=21 pooled samples).")
    p_run.add_argument("--skip-optional-isa", action="store_true", help="Skip SVE & AVX-512 ISA audits.")
    p_run.add_argument(
        "--allow-missing-aarch64",
        action="store_true",
        help="Allow skipping qemu-aarch64 checks when aarch64 toolchain/QEMU is not installed on host.",
    )
    p_run.add_argument(
        "--ab-base-build",
        type=Path,
        default=None,
        help="Previous accepted build dir for mandatory strict monotonic non-regression A/B gate (callgrind + interleaved wall-clock).",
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

    # 4. top (Step 1: direct APER / UPER TOP stream ranking)
    p_top = sub.add_parser("top", help="Step-1 Top-Down ranking split into pure APER and UPER TOP streams.")
    p_top.add_argument(
        "--scene",
        default="lte_urban_macro",
        help="Traffic scene (`lte_urban_macro`, `lte_high_mobility`, `lte_endc_anchor`).",
    )
    p_top.add_argument("--ref-ns-per-b", type=float, default=4.0, help="Reference ns/Byte floor for estimated savings ranking.")
    p_top.add_argument("--top", type=int, default=10, help="Max rows per table.")
    p_top.add_argument("--out", type=Path, help="Optional JSON output path.")
    add_common_build_args(p_top)

    # 5. inspect (Step 2: single-message timing + tracer spans + callgrind + cachegrind)
    p_ins = sub.add_parser("inspect", help="Step-2 single-message deep inspection (ratios + tracer + callgrind + cachegrind).")
    p_ins.add_argument("--msg", required=True, help="Exact message key from corpus.tsv.")
    p_ins.add_argument("--tier", choices=TIERS, default="auto", help="Tier binary to profile with Valgrind.")
    p_ins.add_argument("--op", choices=("dec", "enc"), default="dec", help="Operation to profile (dec or enc).")
    p_ins.add_argument("--iters", type=int, default=0, help="Fixed profile loop iterations (0 = auto-calibrated).")
    p_ins.add_argument("--outer-only", action="store_true", help="Profile outer PDU only (pure APER for S1AP/X2AP).")
    p_ins.add_argument("--top-fns", type=int, default=15, help="Top functions to print from callgrind.")
    p_ins.add_argument("--out", type=Path, help="Optional JSON output path.")
    add_common_build_args(p_ins)

    # 6. drilldown
    p_dr = sub.add_parser("drilldown", help="Raw message-level latency, weighted CPU share & regression locator.")
    p_dr.add_argument("--tier", choices=TIERS, default="auto", help="Tier binary to drill down.")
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

    # 7. append-ledger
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

    # 8. ab (alias: ab-gate) — Unified Full-Coverage Same-Core A/B Report (Strictly 2 Tables: Performance + BIN)
    p_ab = sub.add_parser(
        "ab",
        aliases=["ab-gate"],
        help="Full-coverage same-core alternating A/B evaluation across all 35 benchmarks + BIN impact (strictly 2 tables).",
    )
    p_ab.add_argument("--base-build", type=Path, required=True, help="Previous accepted build directory.")
    p_ab.add_argument("--cand-build", type=Path, required=True, help="Candidate build directory.")
    p_ab.add_argument("--build-cand", action="store_true", help="Build candidate working tree into --cand-build before running A/B.")
    p_ab.add_argument("--resume-build", action="store_true", help="When --build-cand is set, reuse up-to-date .rs/.rlib artifacts.")
    p_ab.add_argument("--skip-optional-isa", action="store_true", help="When --build-cand is set, skip SVE & AVX-512 audits.")
    p_ab.add_argument("--traffic-cache", type=Path, default=DEFAULT_TRAFFIC_CACHE_DIR, help="Cached live-traffic TSV dir.")
    p_ab.add_argument("--pin-cpu", default="auto", help="CPU pinning policy (`auto`, `none`, or CPU index).")
    p_ab.add_argument("--passes", type=int, default=3, help="Alternating interleaved wall-clock passes (default 3).")
    p_ab.add_argument("--rounds-per-pass", type=int, default=5, help="Timed rounds per pass (default 5).")
    p_ab.add_argument("--skip-wallclock", action="store_true", help="Skip wall-clock timing and emit only BIN table.")
    p_ab.add_argument("--max-wall-reg", type=float, default=AB_GATE_MAX_WALLCLOCK_REGRESSION_PCT, help="Max allowed interleaved wall-clock regression %% (default 2.0).")
    p_ab.add_argument("--out", type=Path, help="Optional JSON report output path.")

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
            pin_cpu_spec=args.pin_cpu,
            passes=args.passes,
            rounds_per_pass=args.rounds_per_pass,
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
        need_keep_for_ab = args.ab_base_build is not None
        ab_res: dict[str, Any] | None = None
        try:
            candidate_doc = collect_snapshot(
                build_dir=args.build_dir,
                tiers=tiers,
                keep_tmp=args.keep_tmp or need_keep_for_ab,
                include_optional_isa=not args.skip_optional_isa,
                resume_build=args.resume_build,
                traffic_cache_dir=args.traffic_cache,
                force_regen_traffic=args.regen_traffic,
                pin_cpu_spec=args.pin_cpu,
                passes=args.passes,
                rounds_per_pass=args.rounds_per_pass,
            )
            pin_cpu = _select_quiet_cpu(args.pin_cpu)
            if args.ab_base_build is not None:
                ab_res = run_ab_gate(
                    args.ab_base_build,
                    args.build_dir,
                    args.traffic_cache,
                    pin_cpu=pin_cpu,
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
                ab_gate_result=ab_res,
            )

            # When --ab-base-build is provided, the full-coverage same-core A/B report is the single
            # authoritative regression gate (preventing cross-host snapshot drift false alarms).
            if ab_res is not None:
                verdict["guardrails"]["non_target_regressions"] = list(ab_res.get("wallclock_failures", []))
                verdict["guardrails"]["passed"] = bool(ab_res.get("passed", False))
                verdict["guardrails"]["reasons"] = (
                    [] if ab_res.get("passed", False) else list(ab_res.get("reasons", []))
                )
                keep_now = (
                    verdict["primary_gain"]["passed"]
                    and verdict["guardrails"]["passed"]
                    and verdict["conformance"]["passed"]
                )
                verdict["decision"] = "KEEP" if keep_now else "REVERT"
                if keep_now:
                    verdict["reasons"] = [
                        "Primary goal met, full 35-benchmark same-core A/B gate passed, and conformance green."
                    ]
                else:
                    new_reasons = list(verdict["primary_gain"]["reasons"]) + list(verdict["guardrails"]["reasons"])
                    if not verdict["conformance"]["passed"]:
                        failed_checks = [c["name"] for c in verdict["conformance"].get("checks", []) if not c["passed"]]
                        new_reasons.append(f"Conformance gate failed: {', '.join(failed_checks)}.")
                    verdict["reasons"] = new_reasons
        finally:
            if need_keep_for_ab and not args.keep_tmp and args.build_dir.exists():
                shutil.rmtree(args.build_dir, ignore_errors=True)

        candidate_doc["verdict"] = verdict
        if ab_res is not None:
            candidate_doc["ab_report"] = ab_res
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(candidate_doc, indent=2) + "\n", encoding="utf-8")

        if ab_res is not None:
            print(format_ab_gate(ab_res))
        else:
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

    if args.cmd == "top":
        return run_top(args)

    if args.cmd == "inspect":
        return run_inspect(args)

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

    if args.cmd in ("ab", "ab-gate"):
        if args.build_cand:
            _build_isolated_workspace(
                args.cand_build,
                tiers=TIERS,
                include_optional_isa=not args.skip_optional_isa,
                resume_build=args.resume_build,
                traffic_cache_dir=args.traffic_cache,
                build_simd=True,
            )
        pin_cpu = _select_quiet_cpu(args.pin_cpu)
        report = run_ab_gate(
            args.base_build,
            args.cand_build,
            args.traffic_cache,
            pin_cpu=pin_cpu,
            passes=args.passes,
            rounds_per_pass=args.rounds_per_pass,
            run_wallclock=not args.skip_wallclock,
            max_wall_reg_pct=args.max_wall_reg,
        )
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(format_ab_gate(report))
        return 0 if report["passed"] else 2

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
