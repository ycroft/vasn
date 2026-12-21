#!/usr/bin/env python3
"""Dual-arch deep ASM profiler & diff tool for `vasn` (`AGENTS.md §8.3`).

Pure Python 3 standard library (zero external dependencies). Analyzes:
  1. Standalone `.rlib` `.text` / `.rodata` footprints (`objdump -h`) for all 13 generated
     codec crates and 4 runtime crates (`SWAR` and `AVX2+BMI2`).
  2. Linked `bench_swar` / `bench_avx2` symbol footprints (`nm --print-size --size-sort`),
     including top-5 largest symbols per S1AP tier.
  3. Deep x86_64 function-level frame profiles (`objdump -d`) for tracked hot functions:
     `size_bytes`, `insn_count`, `stack_frame_bytes`, `callee_saved_pushes`, `call_count`,
     `branch_count`, and `avx2_bmi2_insns`.
  4. `libvasn_simd.rlib` multi-ISA vector instruction audit:
     `x86_64` AVX2+BMI2, `aarch64` NEON, optional `aarch64` SVE (`+sve`), and optional
     `x86_64` AVX-512 (`+avx512f,+avx512bw,+avx512vl`).
  5. Side-by-side ASM & footprint diff between any two snapshots (`diff <base> <cand>`).

CLI usage:
  python3 benches/asm_profile.py profile --build-dir /tmp/vasn_evolve_build [--out asm.json]
  python3 benches/asm_profile.py diff benches/snapshots/baseline.json benches/snapshots/candidate.json [--markdown]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

GENERATED_MODS: tuple[tuple[str, str], ...] = (
    ("s1ap_table", "aper"),
    ("s1ap_auto", "aper"),
    ("s1ap_guided", "aper"),
    ("s1ap_full", "aper"),
    ("lte_table", "uper"),
    ("lte_auto", "uper"),
    ("lte_full", "uper"),
    ("lte_biz_table", "uper"),
    ("lte_biz_auto", "uper"),
    ("lte_biz_guided", "uper"),
    ("nr_table", "uper"),
    ("nr_auto", "uper"),
    ("nr_full", "uper"),
    ("nr_biz_table", "uper"),
    ("nr_biz_auto", "uper"),
    ("nr_biz_guided", "uper"),
    ("mini_table", "uper"),
    ("mini_auto", "uper"),
    ("mini_full", "uper"),
)

# Fallback mapping from Plan 1 crate names (`_table`/`_auto`/`_guided`/`_full`) to legacy
# snapshot crate names (`_simd`/`_hybrid`/`_unrolled` and `_t0`/`_t1`/`_t2`).
LEGACY_MOD_ALIASES: dict[str, tuple[str, ...]] = {
    "s1ap_table": ("s1ap_t0",),
    "s1ap_auto": ("s1ap_simd", "s1ap_t1"),
    "s1ap_guided": ("s1ap_hybrid",),
    "s1ap_full": ("s1ap_unrolled", "s1ap_t2"),
    "lte_table": ("lte_t0",),
    "lte_auto": ("lte_simd", "lte_t1"),
    "lte_full": ("lte_unrolled", "lte_t2"),
    "lte_biz_auto": ("lte_biz_simd",),
    "lte_biz_guided": ("lte_biz_hybrid",),
    "nr_table": ("nr_t0",),
    "nr_auto": ("nr_simd", "nr_t1"),
    "nr_full": ("nr_unrolled", "nr_t2"),
    "nr_biz_auto": ("nr_biz_simd",),
    "nr_biz_guided": ("nr_biz_hybrid",),
    "mini_table": ("mini_t0",),
    "mini_auto": ("mini_simd", "mini_t1"),
    "mini_full": ("mini_unrolled", "mini_t2"),
}

RUNTIME_RLIBS: tuple[str, ...] = (
    "libvasn_ir.rlib",
    "libvasn_simd.rlib",
    "libvasn_codec_aper.rlib",
    "libvasn_codec_uper.rlib",
)

# Exact legacy-mangled crate prefixes matching `run_phase3_baseline.sh` (Entry #0 continuity).
MANGLED_CRATE_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = tuple(
    (name, re.compile(rf"{len(name)}{re.escape(name)}"))
    for name, _ in GENERATED_MODS
)

# Demangled crate prefix matcher (fallback for v0 mangling & display names).
DEMANGLED_CRATE_RE = re.compile(
    r"(?:^|<|::)("
    + "|".join(re.escape(name) for name, _ in GENERATED_MODS)
    + r")::"
)

# Tracked hot functions for deep x86_64 frame profiling.
TRACKED_HOT_FUNCTIONS: tuple[tuple[str, str, str], ...] = (
    ("nr_auto::UlCcchMessage::encode_pdu", "nr_auto", "UlCcchMessage::encode_pdu"),
    ("nr_auto::UlCcchMessage::decode_pdu", "nr_auto", "UlCcchMessage::decode_pdu"),
    ("nr_full::UlCcchMessage::encode_pdu", "nr_full", "UlCcchMessage::encode_pdu"),
    ("nr_full::UlCcchMessage::decode_pdu", "nr_full", "UlCcchMessage::decode_pdu"),
    ("lte_auto::UlCcchMessage::encode_pdu", "lte_auto", "UlCcchMessage::encode_pdu"),
    ("lte_auto::UlCcchMessage::decode_pdu", "lte_auto", "UlCcchMessage::decode_pdu"),
    ("lte_full::UlCcchMessage::encode_pdu", "lte_full", "UlCcchMessage::encode_pdu"),
    ("lte_full::UlCcchMessage::decode_pdu", "lte_full", "UlCcchMessage::decode_pdu"),
    ("s1ap_table::S1apPdu::decode_pdu", "s1ap_table", "S1apPdu::decode_pdu"),
    ("s1ap_table::S1apPdu::encode_pdu", "s1ap_table", "S1apPdu::encode_pdu"),
    ("s1ap_auto::S1apPdu::decode_pdu", "s1ap_auto", "S1apPdu::decode_pdu"),
    ("s1ap_auto::S1apPdu::encode_pdu", "s1ap_auto", "S1apPdu::encode_pdu"),
    ("s1ap_guided::S1apPdu::decode_pdu", "s1ap_guided", "S1apPdu::decode_pdu"),
    ("s1ap_guided::S1apPdu::encode_pdu", "s1ap_guided", "S1apPdu::encode_pdu"),
    ("s1ap_full::S1apPdu::decode_pdu", "s1ap_full", "S1apPdu::decode_pdu"),
    ("s1ap_full::S1apPdu::encode_pdu", "s1ap_full", "S1apPdu::encode_pdu"),
    ("lte_biz_guided::DlDcchMessage::decode_pdu", "lte_biz_guided", "DlDcchMessage::decode_pdu"),
    ("lte_biz_guided::DlDcchMessage::encode_pdu", "lte_biz_guided", "DlDcchMessage::encode_pdu"),
    ("nr_biz_guided::DlDcchMessage::decode_pdu", "nr_biz_guided", "DlDcchMessage::decode_pdu"),
    ("nr_biz_guided::DlDcchMessage::encode_pdu", "nr_biz_guided", "DlDcchMessage::encode_pdu"),
    ("nr_biz_guided::UeNrCapability::decode_pdu", "nr_biz_guided", "UeNrCapability::decode_pdu"),
    ("nr_biz_guided::UeNrCapability::encode_pdu", "nr_biz_guided", "UeNrCapability::encode_pdu"),
)

# Regexes for instruction classification (consistent with Entry #0 baseline audit).
X86_INSN_LINE_RE = re.compile(r"^\s*([0-9a-f]+):\s+([a-z0-9]+)(?:\s+(.*))?$")
X86_AVX2_BMI2_MNEM_RE = re.compile(
    r"^(?:vpshufb|vpcmpeq|vpmovmskb|vmovdqu|vmovdqa|vpand|vpor|vpxor|vpsrl|vpsll|vpadd|vpsub|"
    r"vpalignr|vpack|vpunpck|vperm|vpbroadcast|vptest|vpmin|vpmax|vzeroupper|pext|pdep|tzcnt|"
    r"lzcnt|popcnt|shlx|shrx|sarx|bzhi|rorx)"
)
X86_AVX512_SPECIFIC_MNEM_RE = re.compile(
    r"^(?:kmov|kortest|kand|kor|kxor|knot|kshift|vpermb|vpermi2|vpermt2|vpcompress|vpexpand|"
    r"vpshufbitqmb|vpopcnt|vpternlog|vpmovm2|vpmov.*2m|vmovdqu8|vmovdqu16|vmovdqu32|vmovdqu64)"
)
X86_AVX512_REG_RE = re.compile(r"%(?:zmm\d+|k[0-7])\b")
X86_SUB_RSP_RE = re.compile(r"^subq?\s+\$0x([0-9a-f]+),\s*%rsp\b")
X86_PUSH_CALLEE_RE = re.compile(r"^pushq?\s+%(?:rbx|rbp|r12|r13|r14|r15)\b")
X86_CALL_RE = re.compile(r"^callq?\b")
X86_JUMP_RE = re.compile(r"^j[a-z]+\b")

ARM64_INSN_LINE_RE = re.compile(r"^\s*([0-9a-f]+):\s+([a-z0-9_.]+)(?:\s+(.*))?$")
ARM64_NEON_REG_RE = re.compile(r"\bv\d+\.")
ARM64_NEON_MNEM_RE = re.compile(
    r"^(?:tbl|tbx|ext|cmeq|cmhi|cmhs|cnt|addv|umaxv|uminv|uaddlv|uzp1|uzp2|zip1|zip2|"
    r"trn1|trn2|rev16|rev32|rev64|sri|sli|shrn|ushll|ld1|ld2|st1|st2|dup|movi|bsl|xtn|addp)$"
)
ARM64_SVE_REG_RE = re.compile(r"\b(?:z\d+|p\d+)\.")
ARM64_SVE_MNEM_RE = re.compile(
    r"^(?:whilelt|whilele|whilelo|whilels|ptrue|pfalse|inch|incb|incw|incd|cntp|brkb|brka|"
    r"rdvl|addvl|splice|compact|ld1b|ld1h|ld1w|ld1d|st1b|st1h|st1w|st1d)$"
)


def _run_cmd(cmd: list[str], *, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, capture_output=True, text=True, check=check)


def measure_rlib_sections(rlib_path: Path) -> dict[str, int]:
    """Sum `.text*` and `.rodata*` section sizes in an `.rlib` archive via `objdump -h`."""
    if not rlib_path.exists():
        return {"text": 0, "rodata": 0, "total": 0}
    proc = _run_cmd(["objdump", "-h", str(rlib_path)], check=False)
    text_bytes = 0
    rodata_bytes = 0
    for line in proc.stdout.splitlines():
        parts = line.split()
        if len(parts) < 3:
            continue
        sec = parts[1]
        if sec == ".text" or sec.startswith(".text."):
            try:
                text_bytes += int(parts[2], 16)
            except ValueError:
                pass
        elif sec == ".rodata" or sec.startswith(".rodata."):
            try:
                rodata_bytes += int(parts[2], 16)
            except ValueError:
                pass
    return {"text": text_bytes, "rodata": rodata_bytes, "total": text_bytes + rodata_bytes}


def _match_mangled_crate(sym_name: str) -> str | None:
    for mod_name, pat in MANGLED_CRATE_PATTERNS:
        if pat.search(sym_name):
            return mod_name
    return None


def _match_demangled_crate(sym_name: str) -> str | None:
    m = DEMANGLED_CRATE_RE.search(sym_name)
    return m.group(1) if m else None


def strip_rust_hash(demangled: str) -> str:
    """Strip trailing `::h0123456789abcdef` Rust symbol hash for stable comparisons."""
    return re.sub(r"::h[0-9a-f]{16}$", "", demangled)


def measure_linked_symbols(bin_path: Path) -> dict[str, Any]:
    """Compute per-crate linked `.T`/`.R` byte totals and top-5 symbols via `nm --print-size`."""
    per_mod: dict[str, dict[str, Any]] = {
        name: {"text": 0, "rodata": 0, "total": 0, "symbol_count": 0}
        for name, _ in GENERATED_MODS
    }
    if not bin_path.exists():
        return {"modules": per_mod, "top_symbols": {}}

    # 1. Exact mangled pass (100% consistent with Entry #0 `run_phase3_baseline.sh`).
    proc_mangled = _run_cmd(["nm", "--print-size", str(bin_path)], check=False)
    for line in proc_mangled.stdout.splitlines():
        parts = line.split(None, 3)
        if len(parts) < 4:
            continue
        try:
            sz = int(parts[1], 16)
        except ValueError:
            continue
        sym_type = parts[2]
        sym_name = parts[3]
        mod = _match_mangled_crate(sym_name)
        if mod is None:
            continue
        entry = per_mod[mod]
        if sym_type in ("T", "t", "W", "w"):
            entry["text"] += sz
            entry["symbol_count"] += 1
        elif sym_type in ("R", "r"):
            entry["rodata"] += sz
            entry["symbol_count"] += 1

    for entry in per_mod.values():
        entry["total"] = entry["text"] + entry["rodata"]

    # 2. Demangled size-sorted pass for top-5 largest text symbols per S1AP tier & function index.
    proc_dem = _run_cmd(["nm", "--print-size", "--size-sort", "-C", str(bin_path)], check=False)
    s1ap_tops: dict[str, list[dict[str, Any]]] = {
        "s1ap_table": [],
        "s1ap_auto": [],
        "s1ap_guided": [],
        "s1ap_full": [],
        "lte_biz_guided": [],
        "nr_biz_guided": [],
    }
    all_text_syms: list[tuple[int, int, str]] = []
    for line in proc_dem.stdout.splitlines():
        parts = line.split(None, 3)
        if len(parts) < 4:
            continue
        try:
            addr = int(parts[0], 16)
            sz = int(parts[1], 16)
        except ValueError:
            continue
        sym_type = parts[2]
        demangled = parts[3].strip()
        if sym_type in ("T", "t", "W", "w"):
            all_text_syms.append((addr, sz, demangled))
            mod = _match_demangled_crate(demangled)
            if mod in s1ap_tops:
                s1ap_tops[mod].append(
                    {
                        "name": strip_rust_hash(demangled),
                        "size_bytes": sz,
                        "addr_hex": f"0x{addr:x}",
                    }
                )

    top_symbols: dict[str, list[dict[str, Any]]] = {}
    for mod, items in s1ap_tops.items():
        items.sort(key=lambda x: x["size_bytes"], reverse=True)
        top_symbols[mod] = items[:5]

    return {
        "modules": per_mod,
        "top_symbols": top_symbols,
        "_text_syms": all_text_syms,
    }


def _disassemble_x86_range(bin_path: Path, start_addr: int, size_bytes: int) -> dict[str, Any]:
    """Disassemble a single x86_64 symbol `[start_addr, start_addr + size_bytes)` and extract frame metrics."""
    stop_addr = start_addr + size_bytes
    proc = _run_cmd(
        [
            "objdump",
            "-d",
            "--no-show-raw-insn",
            f"--start-address=0x{start_addr:x}",
            f"--stop-address=0x{stop_addr:x}",
            str(bin_path),
        ],
        check=False,
    )

    insn_count = 0
    prologue_stack = 0
    max_stack = 0
    in_prologue = True
    callee_saved_pushes = 0
    call_count = 0
    branch_count = 0
    avx2_bmi2_insns = 0

    for line in proc.stdout.splitlines():
        m = X86_INSN_LINE_RE.match(line)
        if not m:
            continue
        mnem = m.group(2)
        operands = (m.group(3) or "").strip()
        insn_text = f"{mnem} {operands}".strip()
        insn_count += 1

        if X86_PUSH_CALLEE_RE.match(insn_text):
            callee_saved_pushes += 1

        sub_m = X86_SUB_RSP_RE.match(insn_text)
        if sub_m:
            amt = int(sub_m.group(1), 16)
            if amt > max_stack:
                max_stack = amt
            if in_prologue:
                prologue_stack += amt

        if X86_CALL_RE.match(mnem):
            call_count += 1
            in_prologue = False
        elif X86_JUMP_RE.match(mnem):
            branch_count += 1
            in_prologue = False

        if X86_AVX2_BMI2_MNEM_RE.match(mnem):
            avx2_bmi2_insns += 1

    stack_frame_bytes = prologue_stack if prologue_stack > 0 else max_stack
    return {
        "inlined_into_caller": False,
        "size_bytes": size_bytes,
        "insn_count": insn_count,
        "stack_frame_bytes": stack_frame_bytes,
        "callee_saved_pushes": callee_saved_pushes,
        "call_count": call_count,
        "branch_count": branch_count,
        "avx2_bmi2_insns": avx2_bmi2_insns,
    }


def profile_hot_functions_x86(
    bin_path: Path, text_syms: list[tuple[int, int, str]]
) -> dict[str, Any]:
    """Extract deep x86_64 frame profiles for tracked hot functions + largest S1AP symbols."""
    if not bin_path.exists():
        return {}

    profiles: dict[str, Any] = {}

    # 1. Tracked hot PDU entrypoints (`nr_simd/unrolled`, `lte_simd/unrolled`, `s1ap_table/simd/hybrid/unrolled`).
    for label, mod_prefix, fn_suffix in TRACKED_HOT_FUNCTIONS:
        parts = fn_suffix.split("::")
        ty_name, method_name = parts[0], parts[1]

        def find_exact(m_name: str) -> list[tuple[int, int, str]]:
            angle_target = f"<{mod_prefix}::{ty_name}>::{m_name}"
            plain_target = f"{mod_prefix}::{ty_name}::{m_name}"
            return [
                (addr, sz, name)
                for addr, sz, name in text_syms
                if strip_rust_hash(name) in (angle_target, plain_target)
            ]

        matches = find_exact(method_name)
        matched_via_fallback = False
        if not matches and method_name.endswith("_pdu"):
            # If thin `*_pdu` wrapper was inlined into bench_driver, inspect inner `decode`/`encode`.
            base_method = method_name[:-4]
            matches = find_exact(base_method)
            matched_via_fallback = bool(matches)

        if not matches:
            profiles[label] = {
                "inlined_into_caller": True,
                "size_bytes": 0,
                "insn_count": 0,
                "stack_frame_bytes": 0,
                "callee_saved_pushes": 0,
                "call_count": 0,
                "branch_count": 0,
                "avx2_bmi2_insns": 0,
            }
            continue

        # Pick largest matching symbol (in case of multiple instantiations).
        addr, sz, demangled = max(matches, key=lambda x: x[1])
        prof = _disassemble_x86_range(bin_path, addr, sz)
        prof["symbol"] = strip_rust_hash(demangled)
        if matched_via_fallback:
            prof["fallback_inner_symbol"] = True
        profiles[label] = prof

    # 2. Top-3 largest symbols in `s1ap_table`, `s1ap_auto`, `s1ap_guided`, `s1ap_full` (for bloat tracking).
    for mod_name in ("s1ap_table", "s1ap_auto", "s1ap_guided", "s1ap_full"):
        mod_syms = [
            (addr, sz, name)
            for addr, sz, name in text_syms
            if _match_demangled_crate(name) == mod_name
        ]
        mod_syms.sort(key=lambda x: x[1], reverse=True)
        for rank, (addr, sz, demangled) in enumerate(mod_syms[:3], start=1):
            key = f"{mod_name}::#top{rank}"
            prof = _disassemble_x86_range(bin_path, addr, sz)
            prof["symbol"] = strip_rust_hash(demangled)
            profiles[key] = prof

    return profiles


def audit_x86_simd_rlib(rlib_path: Path, *, include_avx512: bool = False) -> dict[str, Any]:
    """Audit AVX2+BMI2 (and optionally AVX-512) instructions in `libvasn_simd.rlib`."""
    if not rlib_path.exists():
        return {"available": False, "total": 0, "top_mnemonics": {}}

    proc = _run_cmd(["objdump", "-d", "--no-show-raw-insn", str(rlib_path)], check=False)
    counts: dict[str, int] = {}
    avx512_counts: dict[str, int] = {}
    total = 0
    avx512_total = 0

    for line in proc.stdout.splitlines():
        m = X86_INSN_LINE_RE.match(line)
        if not m:
            continue
        mnem = m.group(2)
        operands = m.group(3) or ""
        is_avx512 = include_avx512 and (
            bool(X86_AVX512_SPECIFIC_MNEM_RE.match(mnem))
            or bool(X86_AVX512_REG_RE.search(operands))
        )
        is_vec = bool(X86_AVX2_BMI2_MNEM_RE.match(mnem)) or is_avx512
        if is_vec:
            counts[mnem] = counts.get(mnem, 0) + 1
            total += 1
        if is_avx512:
            avx512_counts[mnem] = avx512_counts.get(mnem, 0) + 1
            avx512_total += 1

    top = dict(sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:30])
    result: dict[str, Any] = {
        "available": True,
        "total": total,
        "top_mnemonics": top,
    }
    if include_avx512:
        result["avx512_specific_total"] = avx512_total
        result["avx512_top_mnemonics"] = dict(
            sorted(avx512_counts.items(), key=lambda kv: (-kv[1], kv[0]))[:30]
        )
    return result


def audit_aarch64_simd_rlib(rlib_path: Path, *, mode: str = "neon") -> dict[str, Any]:
    """Audit `aarch64` NEON or SVE instructions in `libvasn_simd.rlib`."""
    objdump_bin = shutil.which("aarch64-linux-gnu-objdump")
    if not objdump_bin or not rlib_path.exists():
        return {"available": False, "total": 0, "top_mnemonics": {}}

    proc = _run_cmd([objdump_bin, "-d", "--no-show-raw-insn", str(rlib_path)], check=False)
    counts: dict[str, int] = {}
    total = 0

    for line in proc.stdout.splitlines():
        m = ARM64_INSN_LINE_RE.match(line)
        if not m:
            continue
        mnem = m.group(2)
        operands = m.group(3) or ""
        if mode == "sve":
            matched = bool(ARM64_SVE_REG_RE.search(operands)) or bool(
                ARM64_SVE_MNEM_RE.match(mnem)
            )
        else:
            matched = bool(ARM64_NEON_REG_RE.search(operands)) or bool(
                ARM64_NEON_MNEM_RE.match(mnem)
            )
        if matched:
            counts[mnem] = counts.get(mnem, 0) + 1
            total += 1

    top = dict(sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:30])
    return {"available": True, "total": total, "top_mnemonics": top}


def profile_build_dir(build_dir: Path) -> dict[str, Any]:
    """Collect complete `.rlib`, linked `nm`, deep x86_64 frame, and 4-ISA SIMD profiles."""
    swar_deps = build_dir / "target_swar" / "release"
    avx2_deps = build_dir / "target_avx2" / "release"
    swar_mods = build_dir / "swar_mods"
    avx2_mods = build_dir / "avx2_mods"
    gen_dir = build_dir / "gen"

    # 1. Generated `.rlib` and `.rs` sizes
    rlib_generated: dict[str, Any] = {}
    for mod_name, rule in GENERATED_MODS:
        rs_path = gen_dir / f"{mod_name}.rs"
        rlib_generated[mod_name] = {
            "rule": rule,
            "gen_rs_bytes": rs_path.stat().st_size if rs_path.exists() else 0,
            "swar": measure_rlib_sections(swar_mods / f"lib{mod_name}.rlib"),
            "avx2": measure_rlib_sections(avx2_mods / f"lib{mod_name}.rlib"),
        }

    # 2. Runtime `.rlib` sizes
    rlib_runtime: dict[str, Any] = {}
    for crate_file in RUNTIME_RLIBS:
        rlib_runtime[crate_file] = {
            "swar": measure_rlib_sections(swar_deps / crate_file),
            "avx2": measure_rlib_sections(avx2_deps / crate_file),
        }

    # 3. Linked binary symbol footprints (`bench_swar`, `bench_avx2`)
    bench_swar = build_dir / "bench_swar"
    bench_avx2 = build_dir / "bench_avx2"
    linked_swar_raw = measure_linked_symbols(bench_swar)
    linked_avx2_raw = measure_linked_symbols(bench_avx2)

    # 4. Deep x86_64 hot-function frame profiles (`bench_avx2` primary, `bench_swar` secondary)
    hot_fn_avx2 = profile_hot_functions_x86(bench_avx2, linked_avx2_raw.get("_text_syms", []))
    hot_fn_swar = profile_hot_functions_x86(bench_swar, linked_swar_raw.get("_text_syms", []))

    linked_swar = {
        "modules": linked_swar_raw["modules"],
        "top_symbols": linked_swar_raw["top_symbols"],
    }
    linked_avx2 = {
        "modules": linked_avx2_raw["modules"],
        "top_symbols": linked_avx2_raw["top_symbols"],
    }

    # 5. Multi-ISA `libvasn_simd.rlib` instruction audit
    aarch64_neon_rlib = (
        build_dir / "target_aarch64" / "aarch64-unknown-linux-gnu" / "release" / "libvasn_simd.rlib"
    )
    aarch64_sve_rlib = (
        build_dir
        / "target_aarch64_sve"
        / "aarch64-unknown-linux-gnu"
        / "release"
        / "libvasn_simd.rlib"
    )
    x86_avx512_rlib = build_dir / "target_avx512" / "release" / "libvasn_simd.rlib"

    simd_isa_audit = {
        "x86_64_avx2_bmi2": audit_x86_simd_rlib(avx2_deps / "libvasn_simd.rlib", include_avx512=False),
        "aarch64_neon": audit_aarch64_simd_rlib(aarch64_neon_rlib, mode="neon"),
        "aarch64_sve": audit_aarch64_simd_rlib(aarch64_sve_rlib, mode="sve"),
        "x86_64_avx512": audit_x86_simd_rlib(x86_avx512_rlib, include_avx512=True),
    }

    return {
        "rlib_generated": rlib_generated,
        "rlib_runtime": rlib_runtime,
        "linked_swar": linked_swar,
        "linked_avx2": linked_avx2,
        "hot_functions_avx2": hot_fn_avx2,
        "hot_functions_swar": hot_fn_swar,
        "simd_isa_audit": simd_isa_audit,
    }


def _extract_asm_section(doc: dict[str, Any]) -> dict[str, Any]:
    if "asm_profile" in doc and isinstance(doc["asm_profile"], dict):
        return doc["asm_profile"]
    return doc


def _pct_delta(base: float, cand: float) -> float:
    if base == 0:
        return 0.0 if cand == 0 else 100.0
    return ((cand - base) / base) * 100.0


def _lookup_mod_stats(mods: dict[str, Any], mod_name: str) -> dict[str, Any]:
    if mod_name in mods:
        return mods[mod_name]
    for legacy in LEGACY_MOD_ALIASES.get(mod_name, ()):
        if legacy in mods:
            return mods[legacy]
    return {"text": 0, "total": 0}


def _lookup_hot_fn(fns: dict[str, Any], fn_key: str) -> dict[str, Any]:
    if fn_key in fns:
        return fns[fn_key]
    mod_prefix, sep, rest = fn_key.partition("::")
    if sep:
        for legacy in LEGACY_MOD_ALIASES.get(mod_prefix, ()):
            legacy_key = f"{legacy}::{rest}"
            if legacy_key in fns:
                return fns[legacy_key]
    return {}


def format_asm_diff(base_doc: dict[str, Any], cand_doc: dict[str, Any], *, markdown: bool = False) -> str:
    """Format a crisp side-by-side ASM & binary footprint delta report."""
    base = _extract_asm_section(base_doc)
    cand = _extract_asm_section(cand_doc)
    lines: list[str] = []

    # 1. Linked binary symbol footprint delta (AVX2+BMI2)
    lines.append("### Linked Symbol Footprint Delta (`bench_avx2`, `nm --print-size`)")
    if markdown:
        lines.append("| Module | Base `.T` | Cand `.T` | Delta `.T` | Base Total | Cand Total | Delta Total |")
        lines.append("| :--- | ---: | ---: | ---: | ---: | ---: | ---: |")
    else:
        lines.append(
            f"{'Module':<14} | {'Base .T':>10} {'Cand .T':>10} {'Delta':>10} | {'Base Tot':>10} {'Cand Tot':>10} {'Delta':>10}"
        )
        lines.append("-" * 82)

    b_mods = base.get("linked_avx2", {}).get("modules", {})
    c_mods = cand.get("linked_avx2", {}).get("modules", {})
    for mod_name, _ in GENERATED_MODS:
        bm = _lookup_mod_stats(b_mods, mod_name)
        cm = _lookup_mod_stats(c_mods, mod_name)
        dt = _pct_delta(bm.get("text", 0), cm.get("text", 0))
        dtot = _pct_delta(bm.get("total", 0), cm.get("total", 0))
        if markdown:
            lines.append(
                f"| `{mod_name}` | {bm.get('text', 0):,} | {cm.get('text', 0):,} | {dt:+.1f}% | "
                f"{bm.get('total', 0):,} | {cm.get('total', 0):,} | {dtot:+.1f}% |"
            )
        else:
            lines.append(
                f"{mod_name:<14} | {bm.get('text', 0):>10,} {cm.get('text', 0):>10,} {dt:>+9.1f}% | "
                f"{bm.get('total', 0):>10,} {cm.get('total', 0):>10,} {dtot:>+9.1f}%"
            )

    # 2. Deep x86_64 hot-function frame profile delta
    lines.append("")
    lines.append("### Deep x86_64 Function Frame Profile Delta (`bench_avx2`)")
    b_fns = base.get("hot_functions_avx2", {})
    c_fns = cand.get("hot_functions_avx2", {})
    fn_keys = [k for k, _, _ in TRACKED_HOT_FUNCTIONS]
    if markdown:
        lines.append("| Function | Size (B) | Frame (B) | Pushes | Calls | Branches | AVX2/BMI2 |")
        lines.append("| :--- | :--- | :--- | :--- | :--- | :--- | :--- |")
    else:
        lines.append(
            f"{'Function':<40} | {'Size (B)':>15} | {'Frame (B)':>11} | {'Push':>7} | {'Calls':>7} | {'Br':>9} | {'SIMD':>7}"
        )
        lines.append("-" * 112)

    for k in fn_keys:
        bf = _lookup_hot_fn(b_fns, k)
        cf = _lookup_hot_fn(c_fns, k)
        if bf.get("inlined_into_caller") and cf.get("inlined_into_caller"):
            size_s = "inlined"
            frm_s = "-"
            push_s = "-"
            call_s = "-"
            br_s = "-"
            simd_s = "-"
        else:
            size_s = f"{bf.get('size_bytes', 0)}->{cf.get('size_bytes', 0)}"
            frm_s = f"{bf.get('stack_frame_bytes', 0)}->{cf.get('stack_frame_bytes', 0)}"
            push_s = f"{bf.get('callee_saved_pushes', 0)}->{cf.get('callee_saved_pushes', 0)}"
            call_s = f"{bf.get('call_count', 0)}->{cf.get('call_count', 0)}"
            br_s = f"{bf.get('branch_count', 0)}->{cf.get('branch_count', 0)}"
            simd_s = f"{bf.get('avx2_bmi2_insns', 0)}->{cf.get('avx2_bmi2_insns', 0)}"
        if markdown:
            lines.append(
                f"| `{k}` | `{size_s}` | `{frm_s}` | `{push_s}` | `{call_s}` | `{br_s}` | `{simd_s}` |"
            )
        else:
            lines.append(
                f"{k:<40} | {size_s:>15} | {frm_s:>11} | {push_s:>7} | {call_s:>7} | {br_s:>9} | {simd_s:>7}"
            )

    # 3. `libvasn_simd.rlib` multi-ISA instruction count delta
    lines.append("")
    lines.append("### `libvasn_simd.rlib` Multi-ISA Instruction Audit Delta")
    b_isa = base.get("simd_isa_audit", {})
    c_isa = cand.get("simd_isa_audit", {})
    isa_labels = (
        ("x86_64_avx2_bmi2", "x86_64 AVX2+BMI2"),
        ("aarch64_neon", "aarch64 NEON"),
        ("aarch64_sve", "aarch64 SVE (+sve)"),
        ("x86_64_avx512", "x86_64 AVX-512 (+avx512*)"),
    )
    if markdown:
        lines.append("| ISA Target | Base Insns | Cand Insns | Delta |")
        lines.append("| :--- | ---: | ---: | ---: |")
    else:
        lines.append(f"{'ISA Target':<28} | {'Base Insns':>10} {'Cand Insns':>10} {'Delta':>10}")
        lines.append("-" * 66)

    for key, label in isa_labels:
        bi = b_isa.get(key, {})
        ci = c_isa.get(key, {})
        b_cnt = bi.get("avx512_specific_total", bi.get("total", 0)) if key == "x86_64_avx512" else bi.get("total", 0)
        c_cnt = ci.get("avx512_specific_total", ci.get("total", 0)) if key == "x86_64_avx512" else ci.get("total", 0)
        if not bi.get("available") and not ci.get("available"):
            val_str = "N/A"
            if markdown:
                lines.append(f"| {label} | {val_str} | {val_str} | — |")
            else:
                lines.append(f"{label:<28} | {'N/A':>10} {'N/A':>10} {'-':>10}")
            continue
        delta = c_cnt - b_cnt
        pct = _pct_delta(b_cnt, c_cnt)
        if markdown:
            lines.append(f"| {label} | {b_cnt:,} | {c_cnt:,} | {delta:+,} ({pct:+.1f}%) |")
        else:
            lines.append(f"{label:<28} | {b_cnt:>10,} {c_cnt:>10,} {delta:>+10,}")

    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="vasn dual-arch deep ASM profiler & diff tool (zero external deps)."
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_prof = sub.add_parser("profile", help="Profile an isolated build directory.")
    p_prof.add_argument("--build-dir", type=Path, required=True, help="Isolated build directory.")
    p_prof.add_argument("--out", type=Path, help="Optional JSON output path (defaults to stdout).")

    p_diff = sub.add_parser("diff", help="Diff two ASM profiles or evolve.py snapshots.")
    p_diff.add_argument("baseline", type=Path, help="Baseline JSON path.")
    p_diff.add_argument("candidate", type=Path, help="Candidate JSON path.")
    p_diff.add_argument("--markdown", action="store_true", help="Emit GitHub-flavored Markdown tables.")

    args = parser.parse_args(argv)

    if args.cmd == "profile":
        result = profile_build_dir(args.build_dir)
        payload = json.dumps(result, indent=2) + "\n"
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(payload, encoding="utf-8")
        else:
            sys.stdout.write(payload)
        return 0

    if args.cmd == "diff":
        base_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        cand_doc = json.loads(args.candidate.read_text(encoding="utf-8"))
        print(format_asm_diff(base_doc, cand_doc, markdown=args.markdown))
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
