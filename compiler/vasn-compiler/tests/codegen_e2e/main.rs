//! End-to-end compile-and-execute tests for `vasn-compiler` orthogonal `Table` / `Unrolled`
//! (`--unroll=none|auto|all` + `--hot`) APER & UPER Rust codegen.
//!
//! Invokes [`vasn_compiler::generate_rust`], writes generated `#![no_std]` Rust modules into a
//! cleaned-up temporary directory, compiles them via `rustc --edition 2024 -D warnings` against
//! the built `vasn-codec-aper`, `vasn-codec-uper`, `vasn-simd`, and `vasn-ir` rlibs, and executes
//! compiled test binaries proving bit-for-bit decode & re-encode identity across Pure Table,
//! Auto-Unroll / Hot-Guided, and Full-Unroll on:
//! 1. Real 3GPP S1AP (`S1AP-PDU`, APER — 35B `tshark 4.2.2` + 55B `S1SetupRequest`);
//! 2. Real 3GPP LTE RRC (`UL-CCCH-Message`, UPER — `412deadbeef6`);
//! 3. Real 3GPP NR RRC (`UL-CCCH-Message`, UPER — `154aaccef108`);
//! 4. Mini-RRC (`tests/fixtures/rrc_mini.asn`, UPER — SIMD `batch_int` + nested `[[ ... ]]` groups);
//! 5. Recursive ASN.1 types (cycle-breaking arena indirection `&'a Node<'a>`) + `.vasn-profile`;
//! 6. Auto-Unroll cold gain gate, `ext_count > 0` free-win fusion, and `HOT | AUTO` union.


mod batch_sparse;
mod planner_simd;
mod protocols;
mod table_vm;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering};

use vasn_compiler::CodegenRule;


pub(crate) static BUILD_RLIBS_ONCE: Once = Once::new();
pub(crate) static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

pub(crate) fn ensure_runtime_rlibs() -> PathBuf {
    let root = workspace_root();
    let target_root = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let p = PathBuf::from(dir);
            if p.is_absolute() { p } else { root.join(p) }
        }
        _ => root.join("target"),
    };
    let target_debug = target_root.join("debug");
    BUILD_RLIBS_ONCE.call_once(|| {
        let status = Command::new("cargo")
            .current_dir(&root)
            .args([
                "build",
                "--quiet",
                "-p",
                "vasn-codec-aper",
                "-p",
                "vasn-codec-uper",
                "-p",
                "vasn-simd",
                "-p",
                "vasn-ir",
            ])
            .status()
            .expect("failed to invoke cargo build for runtime rlibs");
        assert!(
            status.success(),
            "cargo build for codec runtime rlibs failed"
        );
    });
    target_debug
}

pub(crate) struct TempDir {
    pub(crate) path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("vasn_codegen_e2e_{prefix}_{pid}_{id}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Compiles a generated `#![no_std]` codec module with `rustc --edition 2024 -D warnings` into an
/// `.rlib` and returns its path.
pub(crate) fn compile_generated_lib(
    dir: &Path,
    crate_name: &str,
    source: &str,
    rule: CodegenRule,
    rlib_dir: &Path,
) -> PathBuf {
    let src_path = dir.join(format!("{crate_name}.rs"));
    let out_path = dir.join(format!("lib{crate_name}.rlib"));
    fs::write(&src_path, source).expect("write generated .rs");

    let mut cmd = Command::new("rustc");
    cmd.args([
        "--edition",
        "2024",
        "--crate-type",
        "lib",
        "--crate-name",
        crate_name,
        "-D",
        "warnings",
        "-L",
    ])
    .arg(format!("dependency={}", rlib_dir.display()))
    .arg("--extern")
    .arg(format!(
        "vasn_ir={}",
        rlib_dir.join("libvasn_ir.rlib").display()
    ))
    .arg("--extern")
    .arg(format!(
        "vasn_simd={}",
        rlib_dir.join("libvasn_simd.rlib").display()
    ));

    match rule {
        CodegenRule::Aper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_aper={}",
                rlib_dir.join("libvasn_codec_aper.rlib").display()
            ));
        }
        CodegenRule::Uper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_uper={}",
                rlib_dir.join("libvasn_codec_uper.rlib").display()
            ));
        }
    }

    cmd.arg(&src_path).arg("-o").arg(&out_path);

    let output = cmd.output().expect("spawn rustc for generated lib");
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "rustc failed compiling generated `{crate_name}` ({rule:?}):\n{stderr}\n--- first 80 lines ---\n{}",
            source.lines().take(80).collect::<Vec<_>>().join("\n")
        );
    }
    out_path
}

/// Compiles and runs a test driver binary linking one or more generated codec rlibs.
pub(crate) fn compile_and_run_driver(
    dir: &Path,
    driver_name: &str,
    driver_src: &str,
    rule: CodegenRule,
    rlib_dir: &Path,
    gen_libs: &[(&str, &Path)],
) {
    let src_path = dir.join(format!("{driver_name}.rs"));
    let bin_path = dir.join(driver_name);
    fs::write(&src_path, driver_src).expect("write driver .rs");

    let mut cmd = Command::new("rustc");
    cmd.args(["--edition", "2024", "-D", "warnings", "-L"])
        .arg(format!("dependency={}", rlib_dir.display()))
        .arg("-L")
        .arg(format!("dependency={}", dir.display()))
        .arg("--extern")
        .arg(format!(
            "vasn_ir={}",
            rlib_dir.join("libvasn_ir.rlib").display()
        ))
        .arg("--extern")
        .arg(format!(
            "vasn_simd={}",
            rlib_dir.join("libvasn_simd.rlib").display()
        ));

    match rule {
        CodegenRule::Aper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_aper={}",
                rlib_dir.join("libvasn_codec_aper.rlib").display()
            ));
        }
        CodegenRule::Uper => {
            cmd.arg("--extern").arg(format!(
                "vasn_codec_uper={}",
                rlib_dir.join("libvasn_codec_uper.rlib").display()
            ));
        }
    }

    for &(cname, cpath) in gen_libs {
        cmd.arg("--extern")
            .arg(format!("{cname}={}", cpath.display()));
    }
    cmd.arg(&src_path).arg("-o").arg(&bin_path);

    let compile_out = cmd.output().expect("spawn rustc for driver");
    if !compile_out.status.success() {
        let stderr = String::from_utf8_lossy(&compile_out.stderr);
        panic!("rustc failed compiling driver `{driver_name}`:\n{stderr}");
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("execute compiled E2E driver");
    if !run_out.status.success() {
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        panic!(
            "E2E driver `{driver_name}` failed (exit={:?}):\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}",
            run_out.status.code()
        );
    }
}

pub(crate) fn collect_asn_files(subdir: &str) -> Option<Vec<PathBuf>> {
    let dir = workspace_root().join(".specs/3gpp").join(subdir);
    if !dir.exists() {
        return None;
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).expect("read 3gpp subdir") {
        let p = entry.expect("dir entry").path();
        if p.extension().and_then(|s| s.to_str()) == Some("asn") {
            files.push(p);
        }
    }
    files.sort();
    Some(files)
}


pub(crate) fn find_tid_by_name(tables: &vasn_ir::IrTables<'_>, name: &str) -> vasn_ir::TypeId {
    let debug = tables.debug.expect("debug meta enabled");
    for idx in 0..tables.aper_types.len() {
        let tid = vasn_ir::TypeId::new(idx as u32);
        if debug.type_name(tid) == Some(name) {
            return tid;
        }
    }
    panic!("type `{name}` not found");
}

pub(crate) fn extract_impl_block<'a>(source: &'a str, type_name: &str) -> &'a str {
    let pat_plain = format!("impl {type_name} {{");
    let pat_lt = format!("impl<'a> {type_name}<'a> {{");
    let start = source
        .find(&pat_plain)
        .or_else(|| source.find(&pat_lt))
        .unwrap_or_else(|| panic!("impl block for `{type_name}` not found"));
    let tail = &source[start..];
    let end = tail
        .find("\n}\n")
        .map(|i| i + 3)
        .unwrap_or(tail.len());
    &tail[..end]
}

