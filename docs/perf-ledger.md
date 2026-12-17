# `vasn` Performance Self-Evolution Ledger (`docs/perf-ledger.md`)

> Authoritative optimization history for `vasn` APER/UPER codecs, SIMD kernels, and hybrid unrolling passes (see `AGENTS.md §8.3`).

## Entry Protocol

Every optimization iteration **must** be logged below before merging or reverting:

1. **Hypothesis**: Identify the concrete bottleneck (bit-unpacking latency, L1i cache misses, branch mispredicts, IE-ID dispatch, arena bump overhead, etc.) and the targeted ISA/tier.
2. **Assembly & Counter Evidence**: Capture `x86_64` (`objdump`) and `aarch64` (`aarch64-linux-gnu-objdump`) disassembly diffs plus `perf stat` hardware counters (L1i/L1d misses, IPC, branch-misses) when available.
3. **Quantitative Delta**: Record before/after latency (`ns/msg`), throughput (`Mpps` and `Gbps`), and binary footprint (`.text` + `.rodata` bytes).
4. **Conformance Gate**: Must pass **100%** of unit tests, `tshark` adversarial differential tests, and `cargo test --workspace --target aarch64-unknown-linux-gnu` (`qemu-aarch64`). Any failure forces an immediate **Revert**.
5. **Decision**: `Keep` or `Revert` with concise rationale.

---

## Optimization Ledger

| Date | Commit | Target PDU | Hypothesis | Latency (ns/msg) | Throughput (Mpps / Gbps) | `.text` + `.rodata` (bytes) | ASM / Counter Notes | Conformance Gate | Decision |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| _TBD_ | _baseline_ | _S1AP / LTE RRC / NR RRC_ | _Phase 1 workspace skeleton established; awaiting Phase 3 baseline codecs & `benches/` harness._ | _N/A_ | _N/A_ | _N/A_ | _N/A_ | _Pending_ | _Baseline_ |

---

## Detailed Iteration Notes

<!--
### YYYY-MM-DD — <Short Title> (`<commit>`)
- **Target PDU / Corpus**:
- **Hypothesis**:
- **Change Summary**:
- **x86_64 ASM Diff**:
- **aarch64 ASM Diff**:
- **Metrics Delta**:
  - Latency: `X ns/msg -> Y ns/msg` (`±Z%`)
  - Throughput: `X Mpps / A Gbps -> Y Mpps / B Gbps`
  - Footprint: `.text` `X -> Y` B, `.rodata` `X -> Y` B
  - Counters: `L1i-miss`, `branch-miss`, `IPC`
- **Conformance Gate**: `cargo test`, `qemu-aarch64`, `tshark` differential
- **Decision & Rationale**: `Keep` / `Revert`
-->
