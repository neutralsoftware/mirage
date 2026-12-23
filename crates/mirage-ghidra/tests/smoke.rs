//! Compiles a sample for each platform. Needs macOS with clang, MinGW and zig; the programs in
//! `fixtures/` cover the same ground everywhere else.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;

use mirage_core::{
    AnalysisEngine, BinaryFormat, CallingConventionHint, HeuristicKind, analyze_function_heuristics,
};
use mirage_ghidra::GhidraEngine;

const SAMPLE_C: &str = r#"
#include <stdarg.h>
#include <stdio.h>

int mirage_mix(int a, int b, int c, int d) {
    int acc = (a * 31) ^ (b + 17);
    if (c > d) {
        acc += c - d;
    } else {
        acc ^= d + c;
    }
    return acc;
}

int mirage_sum_varargs(int count, ...) {
    va_list ap;
    va_start(ap, count);
    int total = 0;
    for (int i = 0; i < count; i++) {
        total += va_arg(ap, int);
    }
    va_end(ap);
    return total;
}

int main(void) {
    int x = mirage_mix(10, 20, 30, 5);
    int y = mirage_sum_varargs(3, 1, 2, 3);
    fprintf(stdout, "mirage=%d\n", x + y);
    return 0;
}
"#;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("mirage_smoke_{}_{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn write_sample(&self) -> PathBuf {
        let src = self.path.join("sample.c");
        std::fs::write(&src, SAMPLE_C).expect("write sample.c");
        src
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run_cmd(program: &str, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {program}: {e}"));
    if !output.status.success() {
        panic!(
            "command failed: {program} {}\nstdout:\n{}\nstderr:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn print_disasm_and_decompile(label: &str, engine: &GhidraEngine, addr: u64) {
    let insns = engine
        .disassemble(addr, 128)
        .unwrap_or_else(|e| panic!("[{label}] disassemble failed at {addr:#x}: {e}"));
    assert!(
        !insns.is_empty(),
        "[{label}] expected non-empty disassembly at {addr:#x}"
    );
    assert!(
        insns.len() < 128,
        "[{label}] expected bounded disassembly (<128 insns), got {}",
        insns.len()
    );
    println!(
        "\n=== [{label}] Disassembly @ {addr:#x} ({} insns) ===",
        insns.len()
    );
    for insn in &insns {
        assert!(
            !insn.bytes.is_empty(),
            "[{label}] empty raw bytes at {:#x}",
            insn.address
        );
        println!(
            "  {:#010x} | {:<18} | {:<8} {}",
            insn.address,
            insn.hex_bytes(),
            insn.mnemonic,
            insn.operands
        );
    }

    let c_code = engine
        .decompile(addr)
        .unwrap_or_else(|e| panic!("[{label}] decompile failed at {addr:#x}: {e}"));
    assert!(
        !c_code.trim().is_empty(),
        "[{label}] expected non-empty decompiled C"
    );
    println!("=== [{label}] Decompiled C @ {addr:#x} ===\n{c_code}");
}

#[test]
fn smoke_native_macho_unstripped_and_stripped() {
    let tmp = TempDirGuard::new("macho");
    let src = tmp.write_sample();
    let unstripped = tmp.join("sample_macho");
    let stripped = tmp.join("sample_macho_stripped");

    run_cmd(
        "clang",
        &[
            "-O1",
            "-Wl,-no_adhoc_codesign",
            src.to_str().unwrap(),
            "-o",
            unstripped.to_str().unwrap(),
        ],
    );
    std::fs::copy(&unstripped, &stripped).expect("copy macho");
    run_cmd("/usr/bin/strip", &[stripped.to_str().unwrap()]);

    // Unstripped Mach-O
    let mut engine = GhidraEngine::new();
    engine
        .load_binary(&unstripped)
        .expect("load unstripped macho");
    let info = engine.binary_info().expect("binary info");
    assert_eq!(info.format, BinaryFormat::MachO64);
    assert!(info.entry_point.is_some());
    println!(
        "[macho-unstripped] lang={} image_base={:#x} entry={:?} stripped={}",
        info.language_id, info.image_base, info.entry_point, info.is_stripped
    );

    let funcs = engine.functions().expect("list macho functions");
    assert!(!funcs.is_empty(), "expected functions in unstripped Mach-O");
    let target = funcs
        .iter()
        .find(|f| f.name.contains("mirage_mix"))
        .or_else(|| funcs.iter().find(|f| f.name.contains("main")))
        .expect("find target function in Mach-O");
    print_disasm_and_decompile("macho-unstripped", &engine, target.address);
    let cg = engine.call_graph().expect("call graph on unstripped macho");
    println!("[macho-unstripped] call_graph edges={}", cg.edges.len());

    // Stripped Mach-O
    let mut stripped_engine = GhidraEngine::new();
    stripped_engine
        .load_binary(&stripped)
        .expect("load stripped macho");
    let s_info = stripped_engine.binary_info().expect("stripped binary info");
    assert_eq!(s_info.format, BinaryFormat::MachO64);
    assert!(s_info.entry_point.is_some());
    let s_funcs = stripped_engine
        .functions()
        .expect("list stripped macho functions");
    assert!(
        !s_funcs.is_empty(),
        "expected discovered or fallback functions in stripped Mach-O"
    );
    let s_target = s_info.entry_point.unwrap();
    print_disasm_and_decompile("macho-stripped", &stripped_engine, s_target);
    let s_cg = stripped_engine
        .call_graph()
        .expect("call graph on stripped macho");
    println!(
        "[macho-stripped] lang={} stripped={} funcs={} edges={}",
        s_info.language_id,
        s_info.is_stripped,
        s_funcs.len(),
        s_cg.edges.len()
    );
}

#[test]
fn smoke_stripped_pe_win64() {
    let mingw = "/opt/homebrew/bin/x86_64-w64-mingw32-gcc";
    if !Path::new(mingw).exists() {
        return eprintln!("skipped: {mingw} is not installed");
    }

    let tmp = TempDirGuard::new("pe64");
    let src = tmp.write_sample();
    let unstripped = tmp.join("sample_pe64_unstripped.exe");
    let stripped = tmp.join("sample_pe64_stripped.exe");

    run_cmd(
        mingw,
        &[
            "-O1",
            src.to_str().unwrap(),
            "-o",
            unstripped.to_str().unwrap(),
        ],
    );
    run_cmd(
        mingw,
        &[
            "-O1",
            "-s",
            src.to_str().unwrap(),
            "-o",
            stripped.to_str().unwrap(),
        ],
    );

    // Stripped Win64 PE64
    let mut engine = GhidraEngine::new();
    engine.load_binary(&stripped).expect("load stripped PE64");
    let info = engine.binary_info().expect("PE64 binary info");
    assert_eq!(info.format, BinaryFormat::Pe64);
    assert!(info.image_base > 0, "expected PE64 image_base > 0");
    assert!(info.entry_point.is_some(), "expected PE64 entry point");

    let funcs = engine.functions().expect("PE64 functions");
    assert!(
        !funcs.is_empty(),
        "expected non-empty functions on stripped PE64 via discover_functions or fallback"
    );
    let entry = info.entry_point.unwrap();
    println!(
        "[pe64-stripped] lang={} image_base={:#x} entry={:#x} stripped={} funcs={}",
        info.language_id,
        info.image_base,
        entry,
        info.is_stripped,
        funcs.len()
    );
    print_disasm_and_decompile("pe64-stripped", &engine, entry);

    // Unstripped copy to inspect mirage_sum_varargs / mirage_mix heuristics cleanly.
    let mut u_engine = GhidraEngine::new();
    u_engine
        .load_binary(&unstripped)
        .expect("load unstripped PE64");
    let u_info = u_engine.binary_info().expect("unstripped PE64 info");
    let u_funcs = u_engine.functions().expect("unstripped PE64 funcs");
    let varargs_fn = u_funcs
        .iter()
        .find(|f| f.name.contains("mirage_sum_varargs"))
        .expect("find mirage_sum_varargs in unstripped PE64");
    let insns = u_engine
        .disassemble(varargs_fn.address, 128)
        .expect("disasm mirage_sum_varargs");
    let decomp = u_engine
        .decompile(varargs_fn.address)
        .expect("decompile mirage_sum_varargs");
    let report = analyze_function_heuristics(u_info, varargs_fn.address, &insns, Some(&decomp));
    assert_eq!(report.calling_convention, CallingConventionHint::Win64);
    println!(
        "\n[pe64-heuristics] mirage_sum_varargs @ {:#x} overlays={:?}",
        varargs_fn.address, report.overlays
    );
    assert!(
        report
            .overlays
            .iter()
            .any(|o| o.kind == HeuristicKind::Win64HomeSlotSpill
                || o.kind == HeuristicKind::StackFrameHint
                || o.kind == HeuristicKind::VaListCandidate),
        "expected Win64 ABI heuristics on mirage_sum_varargs"
    );
}

#[test]
fn smoke_stripped_elf_x86_64() {
    let zig = "/opt/homebrew/bin/zig";
    if !Path::new(zig).exists() {
        return eprintln!("skipped: {zig} is not installed");
    }

    let tmp = TempDirGuard::new("elf64");
    let src = tmp.write_sample();
    let stripped = tmp.join("sample_elf64_stripped");

    run_cmd(
        zig,
        &[
            "cc",
            "-target",
            "x86_64-linux-musl",
            "-O1",
            "-s",
            src.to_str().unwrap(),
            "-o",
            stripped.to_str().unwrap(),
        ],
    );

    let mut engine = GhidraEngine::new();
    engine.load_binary(&stripped).expect("load stripped ELF64");
    let info = engine.binary_info().expect("ELF64 binary info");
    assert_eq!(info.format, BinaryFormat::Elf64);
    assert!(info.entry_point.is_some(), "expected ELF64 entry point");

    let funcs = engine.functions().expect("ELF64 functions");
    assert!(
        !funcs.is_empty(),
        "expected non-empty functions on stripped ELF64"
    );
    let entry = info.entry_point.unwrap();
    println!(
        "[elf64-stripped] lang={} image_base={:#x} entry={:#x} stripped={} funcs={}",
        info.language_id,
        info.image_base,
        entry,
        info.is_stripped,
        funcs.len()
    );
    print_disasm_and_decompile("elf64-stripped", &engine, entry);
}
