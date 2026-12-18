#!/usr/bin/env bash
# Reproducible Phase 3 baseline benchmark & binary footprint runner (`AGENTS.md §8.3`).
#
# Builds release `vasn` runtime crates & generated 3GPP S1AP / LTE RRC / NR RRC / Mini-RRC
# codecs in an isolated build directory (`/tmp/vasn_bench_build` by default, never colliding
# with workspace `target/`), measures `.text`/`.rodata` footprints across Tier 0 / Tier 1 /
# Hybrid / Tier 2, runs release decode/encode microbenchmarks under both `SWAR` and
# `AVX2+BMI2`, and audits emitted SIMD instructions in `libvasn_simd.rlib` (`x86_64` AVX2+BMI2
# and `aarch64` NEON).
#
# Usage:
#   ./benches/run_phase3_baseline.sh [--keep-tmp]

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
BUILD_DIR="${VASN_BENCH_DIR:-/tmp/vasn_bench_build}"
KEEP_TMP=0

for arg in "$@"; do
    case "$arg" in
        --keep-tmp) KEEP_TMP=1 ;;
        -h|--help)
            echo "Usage: $0 [--keep-tmp]"
            echo "  VASN_BENCH_DIR=<dir>  Override temp build directory (default: /tmp/vasn_bench_build)"
            exit 0
            ;;
        *)
            echo "Unknown argument: $arg" >&2
            exit 1
            ;;
    esac
done

cleanup() {
    if [[ "$KEEP_TMP" -eq 0 ]]; then
        rm -rf "$BUILD_DIR"
    else
        echo "[info] Kept build artifacts in $BUILD_DIR (--keep-tmp)"
    fi
}
trap cleanup EXIT

rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR"/{gen,swar_mods,avx2_mods}

echo "================================================================================"
echo "vasn Phase 3 Baseline Runner"
echo "================================================================================"
echo "Date (UTC):   $(date -u '+%Y-%m-%d %H:%M:%S UTC')"
echo "Git HEAD:     $(git -C "$REPO_ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "rustc:        $(rustc --version)"
echo "cargo:        $(cargo --version)"
echo "CPU Model:    $(lscpu | awk -F: '/Model name/ {gsub(/^[ \t]+/, "", $2); print $2; exit}')"
echo "CPU Cores:    $(nproc) | Caches: $(lscpu | awk -F: '/L1d|L1i|L2|L3/ {gsub(/^[ \t]+/, "", $2); printf "%s=%s; ", $1, $2}')"
echo "Build Dir:    $BUILD_DIR (isolated from workspace target/)"
echo

# ------------------------------------------------------------------------------
# 1. Build release runtime rlibs & vasn-compiler-cli (SWAR, AVX2+BMI2, aarch64)
# ------------------------------------------------------------------------------
echo "[1/6] Building release runtime rlibs (x86_64 SWAR) + vasn-compiler-cli..."
cargo build --manifest-path "$REPO_ROOT/Cargo.toml" --release --quiet \
    --target-dir "$BUILD_DIR/target_swar" \
    -p vasn-ir -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper -p vasn-compiler-cli

echo "[2/6] Building release runtime rlibs (x86_64 AVX2+BMI2)..."
RUSTFLAGS="-C target-feature=+avx2,+bmi2" \
cargo build --manifest-path "$REPO_ROOT/Cargo.toml" --release --quiet \
    --target-dir "$BUILD_DIR/target_avx2" \
    -p vasn-ir -p vasn-simd -p vasn-codec-aper -p vasn-codec-uper

HAS_AARCH64=0
if rustup target list --installed 2>/dev/null | grep -q '^aarch64-unknown-linux-gnu$'; then
    echo "      Building release libvasn_simd.rlib (aarch64-unknown-linux-gnu NEON)..."
    if cargo build --manifest-path "$REPO_ROOT/Cargo.toml" --release --quiet \
        --target aarch64-unknown-linux-gnu \
        --target-dir "$BUILD_DIR/target_aarch64" \
        -p vasn-simd; then
        HAS_AARCH64=1
    fi
fi

CLI="$BUILD_DIR/target_swar/release/vasn-compiler-cli"
SWAR_DEPS="$BUILD_DIR/target_swar/release"
AVX2_DEPS="$BUILD_DIR/target_avx2/release"

# ------------------------------------------------------------------------------
# 2. Generate 3GPP S1AP / LTE RRC / NR RRC / Mini-RRC Rust codec modules
# ------------------------------------------------------------------------------
echo
echo "[3/6] Generating Rust codec modules via vasn-compiler-cli gen-rust..."
S1AP_ASN=("$REPO_ROOT"/.specs/3gpp/s1ap/*.asn)
LTE_ASN=("$REPO_ROOT"/.specs/3gpp/lte-rrc/*.asn)
NR_ASN=("$REPO_ROOT"/.specs/3gpp/nr-rrc/*.asn)
MINI_ASN=("$REPO_ROOT"/tests/fixtures/rrc_mini.asn)

"$CLI" gen-rust "${S1AP_ASN[@]}" --rule aper --root S1AP-PDU --force-tier tier0 --out "$BUILD_DIR/gen/s1ap_t0.rs"
"$CLI" gen-rust "${S1AP_ASN[@]}" --rule aper --root S1AP-PDU --force-tier tier1 --out "$BUILD_DIR/gen/s1ap_t1.rs"
"$CLI" gen-rust "${S1AP_ASN[@]}" --rule aper --root S1AP-PDU \
    --hot S1AP-PDU --hot S1SetupRequest --hot Global-ENB-ID --hot SupportedTAs-Item \
    --out "$BUILD_DIR/gen/s1ap_hybrid.rs"
"$CLI" gen-rust "${S1AP_ASN[@]}" --rule aper --root S1AP-PDU --force-tier tier2 --out "$BUILD_DIR/gen/s1ap_t2.rs"

"$CLI" gen-rust "${LTE_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier0 --out "$BUILD_DIR/gen/lte_t0.rs"
"$CLI" gen-rust "${LTE_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier1 --out "$BUILD_DIR/gen/lte_t1.rs"
"$CLI" gen-rust "${LTE_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier2 --out "$BUILD_DIR/gen/lte_t2.rs"

"$CLI" gen-rust "${NR_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier0 --out "$BUILD_DIR/gen/nr_t0.rs"
"$CLI" gen-rust "${NR_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier1 --out "$BUILD_DIR/gen/nr_t1.rs"
"$CLI" gen-rust "${NR_ASN[@]}" --rule uper --root UL-CCCH-Message --force-tier tier2 --out "$BUILD_DIR/gen/nr_t2.rs"

"$CLI" gen-rust "${MINI_ASN[@]}" --rule uper --root MiniMeasurementBatch --root MiniFastControlBlock \
    --force-tier tier0 --out "$BUILD_DIR/gen/mini_t0.rs"
"$CLI" gen-rust "${MINI_ASN[@]}" --rule uper --root MiniMeasurementBatch --root MiniFastControlBlock \
    --force-tier tier1 --out "$BUILD_DIR/gen/mini_t1.rs"
"$CLI" gen-rust "${MINI_ASN[@]}" --rule uper --root MiniMeasurementBatch --root MiniFastControlBlock \
    --force-tier tier2 --out "$BUILD_DIR/gen/mini_t2.rs"

# ------------------------------------------------------------------------------
# 3. Compile generated codec crates (-C opt-level=3 -C codegen-units=1)
#    Emit both `.o` (for exact size -A / objdump -h footprint) and `.rlib`!
# ------------------------------------------------------------------------------
compile_mod() {
    local profile="$1"   # swar | avx2
    local name="$2"
    local rule="$3"      # aper | uper
    local deps_dir="$4"
    local out_dir="$5"
    local extra_flags=()

    if [[ "$profile" == "avx2" ]]; then
        extra_flags=(-C "target-feature=+avx2,+bmi2")
    fi

    local codec_extern=()
    if [[ "$rule" == "aper" ]]; then
        codec_extern=(--extern "vasn_codec_aper=$deps_dir/libvasn_codec_aper.rlib")
    else
        codec_extern=(--extern "vasn_codec_uper=$deps_dir/libvasn_codec_uper.rlib")
    fi

    rustc --edition 2024 --crate-type lib --crate-name "$name" \
        -C opt-level=3 -D warnings \
        "${extra_flags[@]}" \
        --out-dir "$out_dir" \
        -L "dependency=$deps_dir" \
        --extern "vasn_ir=$deps_dir/libvasn_ir.rlib" \
        --extern "vasn_simd=$deps_dir/libvasn_simd.rlib" \
        "${codec_extern[@]}" \
        "$BUILD_DIR/gen/${name}.rs"
}

MODS=(
    "s1ap_t0:aper"
    "s1ap_t1:aper"
    "s1ap_hybrid:aper"
    "s1ap_t2:aper"
    "lte_t0:uper"
    "lte_t1:uper"
    "lte_t2:uper"
    "nr_t0:uper"
    "nr_t1:uper"
    "nr_t2:uper"
    "mini_t0:uper"
    "mini_t1:uper"
    "mini_t2:uper"
)

echo
echo "[4/6] Compiling 13 generated codec crates (-C opt-level=3) for SWAR & AVX2+BMI2..."
pids=()
for entry in "${MODS[@]}"; do
    name="${entry%%:*}"
    rule="${entry##*:}"
    compile_mod swar "$name" "$rule" "$SWAR_DEPS" "$BUILD_DIR/swar_mods" &
    pids+=($!)
    compile_mod avx2 "$name" "$rule" "$AVX2_DEPS" "$BUILD_DIR/avx2_mods" &
    pids+=($!)
    # Limit concurrency to 4 parallel rustc invocations to match host vCPUs cleanly.
    if [[ "${#pids[@]}" -ge 4 ]]; then
        for pid in "${pids[@]}"; do wait "$pid"; done
        pids=()
    fi
done
for pid in "${pids[@]}"; do wait "$pid"; done

# ------------------------------------------------------------------------------
# 4. Measure exact .text and .rodata byte footprints via `objdump -h`
# ------------------------------------------------------------------------------
measure_rlib() {
    local rlib_path="$1"
    objdump -h "$rlib_path" 2>/dev/null | awk '
        $2 ~ /^\.text(\.|$)/   { text += strtonum("0x" $3) }
        $2 ~ /^\.rodata(\.|$)/ { rodata += strtonum("0x" $3) }
        END { printf "%d %d %d\n", text+0, rodata+0, text+rodata+0 }
    '
}

echo
echo "=== Generated Codec Crate Footprint (.rlib objects, -C opt-level=3, objdump -h) ==="
echo "(Note: #[inline]/#[inline(always)] methods materialize in downstream consumer binaries; see linked table below.)"
printf "%-16s | %10s %10s %10s | %10s %10s %10s\n" \
    "Module" "SWAR .text" "SWAR .ro" "SWAR Total" "AVX2 .text" "AVX2 .ro" "AVX2 Total"
printf '%s\n' "----------------------------------------------------------------------------------------"

for entry in "${MODS[@]}"; do
    name="${entry%%:*}"
    read -r st sr stot < <(measure_rlib "$BUILD_DIR/swar_mods/lib${name}.rlib")
    read -r at ar atot < <(measure_rlib "$BUILD_DIR/avx2_mods/lib${name}.rlib")
    printf "%-16s | %10d %10d %10d | %10d %10d %10d\n" \
        "$name" "$st" "$sr" "$stot" "$at" "$ar" "$atot"
done

echo
echo "=== Runtime Crate Binary Footprint (.rlib objects via objdump -h) ==="
printf "%-23s | %10s %10s %10s | %10s %10s %10s\n" \
    "Runtime Crate" "SWAR .text" "SWAR .ro" "SWAR Total" "AVX2 .text" "AVX2 .ro" "AVX2 Total"
printf '%s\n' "-----------------------------------------------------------------------------------------------"

for crate in libvasn_ir.rlib libvasn_simd.rlib libvasn_codec_aper.rlib libvasn_codec_uper.rlib; do
    read -r st sr stot < <(measure_rlib "$SWAR_DEPS/$crate")
    read -r at ar atot < <(measure_rlib "$AVX2_DEPS/$crate")
    printf "%-23s | %10d %10d %10d | %10d %10d %10d\n" \
        "$crate" "$st" "$sr" "$stot" "$at" "$ar" "$atot"
done

# ------------------------------------------------------------------------------
# 5. Link & run `benches/bench_driver.rs` for SWAR and AVX2+BMI2
# ------------------------------------------------------------------------------
link_driver() {
    local profile="$1"
    local deps_dir="$2"
    local mods_dir="$3"
    local bin_name="$4"
    local extra_flags=()

    if [[ "$profile" == "avx2" ]]; then
        extra_flags=(-C "target-feature=+avx2,+bmi2")
    fi

    local mod_externs=()
    for entry in "${MODS[@]}"; do
        local name="${entry%%:*}"
        mod_externs+=(--extern "${name}=${mods_dir}/lib${name}.rlib")
    done

    rustc --edition 2024 -C opt-level=3 -D warnings \
        --crate-name "$bin_name" \
        --out-dir "$BUILD_DIR" \
        "${extra_flags[@]}" \
        -L "dependency=$deps_dir" \
        -L "dependency=$mods_dir" \
        --extern "vasn_ir=$deps_dir/libvasn_ir.rlib" \
        --extern "vasn_simd=$deps_dir/libvasn_simd.rlib" \
        --extern "vasn_codec_aper=$deps_dir/libvasn_codec_aper.rlib" \
        --extern "vasn_codec_uper=$deps_dir/libvasn_codec_uper.rlib" \
        "${mod_externs[@]}" \
        "$SCRIPT_DIR/bench_driver.rs"
}

echo
echo "[5/6] Compiling & running release bench_driver (SWAR vs AVX2+BMI2)..."
link_driver swar "$SWAR_DEPS" "$BUILD_DIR/swar_mods" "bench_swar" &
pid_swar=$!
link_driver avx2 "$AVX2_DEPS" "$BUILD_DIR/avx2_mods" "bench_avx2" &
pid_avx2=$!
wait "$pid_swar"
wait "$pid_avx2"

print_linked_sizes() {
    local label="$1"
    local bin_path="$2"
    echo
    echo "=== Linked Symbol Footprint ($label via nm --print-size) ==="
    nm --print-size "$bin_path" | awk '
        NF >= 4 {
            sz = strtonum("0x" $2)
            t = $3
            s = $4
            mod = ""
            if (s ~ /7s1ap_t0/) mod = "s1ap_t0"
            else if (s ~ /7s1ap_t1/) mod = "s1ap_t1"
            else if (s ~ /11s1ap_hybrid/) mod = "s1ap_hybrid"
            else if (s ~ /7s1ap_t2/) mod = "s1ap_t2"
            else if (s ~ /6lte_t0/) mod = "lte_t0"
            else if (s ~ /6lte_t1/) mod = "lte_t1"
            else if (s ~ /6lte_t2/) mod = "lte_t2"
            else if (s ~ /5nr_t0/) mod = "nr_t0"
            else if (s ~ /5nr_t1/) mod = "nr_t1"
            else if (s ~ /5nr_t2/) mod = "nr_t2"
            else if (s ~ /7mini_t0/) mod = "mini_t0"
            else if (s ~ /7mini_t1/) mod = "mini_t1"
            else if (s ~ /7mini_t2/) mod = "mini_t2"
            if (mod != "") {
                if (t == "T" || t == "t" || t == "W" || t == "w") text[mod] += sz
                else if (t == "R" || t == "r") ro[mod] += sz
            }
        }
        END {
            split("s1ap_t0 s1ap_t1 s1ap_hybrid s1ap_t2 lte_t0 lte_t1 lte_t2 nr_t0 nr_t1 nr_t2 mini_t0 mini_t1 mini_t2", order, " ")
            printf "%-14s %10s %10s %10s\n", "Crate", "Linked .T", "Linked .R", "Total"
            for (i = 1; i <= 13; i++) {
                m = order[i]
                printf "%-14s %10d %10d %10d\n", m, text[m]+0, ro[m]+0, text[m]+ro[m]+0
            }
        }
    '
}

print_linked_sizes "SWAR bench_swar" "$BUILD_DIR/bench_swar"
print_linked_sizes "AVX2+BMI2 bench_avx2" "$BUILD_DIR/bench_avx2"

echo
"$BUILD_DIR/bench_swar"
echo
"$BUILD_DIR/bench_avx2"

# ------------------------------------------------------------------------------
# 6. Disassembly audit on `libvasn_simd.rlib` (x86_64 AVX2+BMI2 & aarch64 NEON)
# ------------------------------------------------------------------------------
echo
echo "[6/6] Release SIMD Disassembly Audit (libvasn_simd.rlib)"
echo "=== x86_64 AVX2+BMI2 SIMD Instruction Families (objdump -d) ==="
avx2_disasm="$(objdump -d --no-show-raw-insn "$AVX2_DEPS/libvasn_simd.rlib" 2>/dev/null | awk '
    /^[[:space:]]+[0-9a-f]+:/ {
        mnem = $2
        if (mnem ~ /^(vpshufb|vpcmpeq|vpmovmskb|vmovdqu|vmovdqa|vpand|vpor|vpxor|vpsrl|vpsll|vpadd|vpsub|vpalignr|vpack|vpunpck|vperm|vpbroadcast|vptest|vpmin|vpmax|vzeroupper|pext|pdep|tzcnt|lzcnt|popcnt|shlx|shrx|sarx|bzhi|rorx)/) {
            counts[mnem]++
            total++
        }
    }
    END {
        printf "TOTAL %d\n", total+0
        for (m in counts) printf "  %-16s %5d\n", m, counts[m]
    }
')"
echo "Total AVX2/BMI2/bitmanip vector instructions: $(printf '%s\n' "$avx2_disasm" | awk '$1 == "TOTAL" {print $2}')"
printf '%s\n' "$avx2_disasm" | awk '$1 != "TOTAL"' | sort -k2 -nr | head -n 30

if [[ "$HAS_AARCH64" -eq 1 ]] && command -v aarch64-linux-gnu-objdump >/dev/null 2>&1; then
    echo
    echo "=== aarch64 NEON SIMD Instruction Families (aarch64-linux-gnu-objdump -d) ==="
    neon_disasm="$(aarch64-linux-gnu-objdump -d --no-show-raw-insn \
        "$BUILD_DIR/target_aarch64/aarch64-unknown-linux-gnu/release/libvasn_simd.rlib" 2>/dev/null | awk '
        /^[[:space:]]+[0-9a-f]+:/ {
            mnem = $2
            if ($0 ~ /v[0-9]+\./ || mnem ~ /^(tbl|tbx|ext|cmeq|cmhi|cmhs|cnt|addv|umaxv|uminv|uaddlv|uzp1|uzp2|zip1|zip2|trn1|trn2|rev16|rev32|rev64|sri|sli|shrn|ushll|ld1|ld2|st1|st2|dup|movi|bsl|xtn|addp)$/) {
                counts[mnem]++
                total++
            }
        }
        END {
            printf "TOTAL %d\n", total+0
            for (m in counts) printf "  %-16s %5d\n", m, counts[m]
        }
    ')"
    echo "Total NEON vector instructions: $(printf '%s\n' "$neon_disasm" | awk '$1 == "TOTAL" {print $2}')"
    printf '%s\n' "$neon_disasm" | awk '$1 != "TOTAL"' | sort -k2 -nr | head -n 30
else
    echo "[warn] aarch64-unknown-linux-gnu target or aarch64-linux-gnu-objdump unavailable; skipping NEON audit."
fi

echo
echo "=== Done (Phase 3 Baseline Complete) ==="
