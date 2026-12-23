use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::types::{
    Address, ArchKind, BinaryFormat, BinaryInfo, CallingConventionHint, Instruction,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HeuristicKind {
    Win64HomeSlotSpill,
    VaListCandidate,
    StandardStreamConstant,
    StackFrameHint,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InferredOverlay {
    pub address: Address,
    pub kind: HeuristicKind,
    pub label: String,
    pub suggested_type: Option<String>,
    pub detail: String,
    pub confidence: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeuristicReport {
    pub function_addr: Address,
    pub calling_convention: CallingConventionHint,
    pub overlays: Vec<InferredOverlay>,
}

/// Produce deterministic ABI/type-guessing overlays kept strictly separate from
/// raw decompiler output so the UI can distinguish engine ground truth from heuristics.
pub fn analyze_function_heuristics(
    info: &BinaryInfo,
    function_addr: Address,
    instructions: &[Instruction],
    decompiled_c: Option<&str>,
) -> HeuristicReport {
    let calling_convention = infer_calling_convention(info.format, info.arch);
    let mut overlays = Vec::new();

    if calling_convention == CallingConventionHint::Win64 {
        let mut rsp_delta: i64 = 0;
        let mut spilled_slots = BTreeSet::new();
        let mut emitted_frame_hint = false;
        let mut emitted_va_list = false;
        let mut tracking_prologue_rsp = true;

        for insn in instructions {
            let mnem = insn.mnemonic.trim().to_ascii_lowercase();
            let ops = insn.operands.trim();
            let ops_lower = ops.to_ascii_lowercase();

            if tracking_prologue_rsp && mnem == "push" {
                rsp_delta = rsp_delta.saturating_add(8);
                continue;
            }
            if tracking_prologue_rsp && mnem == "pop" {
                rsp_delta = rsp_delta.saturating_sub(8);
                continue;
            }
            if tracking_prologue_rsp
                && mnem == "sub"
                && let Some(imm) = parse_rsp_imm_adjust(&ops_lower)
            {
                if imm >= 0x20 && !emitted_frame_hint {
                    emitted_frame_hint = true;
                    let note = if imm == 0x20 {
                        format!("allocates {imm:#x}-byte Win64 shadow space")
                    } else {
                        format!(
                            "allocates {imm:#x}-byte stack frame (includes 0x20 Win64 shadow space)"
                        )
                    };
                    overlays.push(InferredOverlay {
                        address: insn.address,
                        kind: HeuristicKind::StackFrameHint,
                        label: format!("stack_frame_{imm:#x}"),
                        suggested_type: None,
                        detail: note,
                        confidence: 0.75,
                    });
                }
                rsp_delta = rsp_delta.saturating_add(imm as i64);
                continue;
            }
            if tracking_prologue_rsp
                && mnem == "add"
                && let Some(imm) = parse_rsp_imm_adjust(&ops_lower)
            {
                rsp_delta = rsp_delta.saturating_sub(imm as i64);
                continue;
            }

            if mnem == "mov"
                && let Some((off, reg)) = parse_rsp_store_reg(&ops_lower)
                && let Some((param_idx, canonical_reg)) =
                    win64_home_slot(off.saturating_sub(rsp_delta), reg)
            {
                spilled_slots.insert(param_idx);
                overlays.push(InferredOverlay {
                    address: insn.address,
                    kind: HeuristicKind::Win64HomeSlotSpill,
                    label: format!("param_{param_idx}_home"),
                    suggested_type: None,
                    detail: format!(
                        "Win64 home-slot spill of {canonical_reg} into [rsp+{off:#x}] (base offset +{:#x})",
                        off - rsp_delta
                    ),
                    confidence: 0.92,
                });
            }

            if !emitted_va_list
                && mnem == "lea"
                && spilled_slots.len() >= 2
                && let Some(off) = parse_rsp_lea_offset(&ops_lower)
            {
                let base_off = off.saturating_sub(rsp_delta);
                if matches!(base_off, 0x08 | 0x10 | 0x18 | 0x20 | 0x28) {
                    emitted_va_list = true;
                    overlays.push(InferredOverlay {
                        address: insn.address,
                        kind: HeuristicKind::VaListCandidate,
                        label: "va_list_candidate".to_string(),
                        suggested_type: Some("va_list".to_string()),
                        detail: format!(
                            "LEA into Win64 home-slot region [rsp+{off:#x}] (base +{base_off:#x}) after {} register spills",
                            spilled_slots.len()
                        ),
                        confidence: 0.85,
                    });
                }
            }

            if mnem == "call" || mnem == "jmp" || mnem.starts_with('j') || mnem.starts_with("ret") {
                tracking_prologue_rsp = false;
            }
        }

        if !emitted_va_list
            && !spilled_slots.is_empty()
            && let Some(code) = decompiled_c
            && has_varargs_c_marker(code)
        {
            overlays.push(InferredOverlay {
                address: function_addr,
                kind: HeuristicKind::VaListCandidate,
                label: "va_list_candidate".to_string(),
                suggested_type: Some("va_list".to_string()),
                detail: "decompiled C invokes varargs helper alongside Win64 home-slot spills"
                    .to_string(),
                confidence: 0.88,
            });
        }
    }

    let mut seen_streams = BTreeSet::new();
    if let Some(code) = decompiled_c {
        detect_stream_constants_in_c(function_addr, code, &mut seen_streams, &mut overlays);
    }
    for insn in instructions {
        let mnem = insn.mnemonic.trim().to_ascii_lowercase();
        let ops = insn.operands.to_ascii_lowercase();
        if mnem == "call" || mnem == "lea" || mnem == "mov" || mnem == "adrp" {
            for (needle, stream_name) in [
                ("___stdinp", "stdin"),
                ("___stdoutp", "stdout"),
                ("___stderrp", "stderr"),
                ("__iob_func", "stdio_stream"),
                ("__acrt_iob_func", "stdio_stream"),
            ] {
                if ops.contains(needle) && seen_streams.insert(stream_name.to_string()) {
                    overlays.push(InferredOverlay {
                        address: insn.address,
                        kind: HeuristicKind::StandardStreamConstant,
                        label: stream_name.to_string(),
                        suggested_type: Some("FILE *".to_string()),
                        detail: format!("instruction references {needle}"),
                        confidence: 0.85,
                    });
                }
            }
        }
    }

    HeuristicReport {
        function_addr,
        calling_convention,
        overlays,
    }
}

pub fn infer_calling_convention(format: BinaryFormat, arch: ArchKind) -> CallingConventionHint {
    match (format, arch) {
        (BinaryFormat::Pe64, ArchKind::X86_64) => CallingConventionHint::Win64,
        (BinaryFormat::Elf64 | BinaryFormat::MachO64, ArchKind::X86_64) => {
            CallingConventionHint::SysVAmd64
        }
        (_, ArchKind::Aarch64) => CallingConventionHint::Aapcs64,
        _ => CallingConventionHint::Unknown,
    }
}

fn parse_rsp_imm_adjust(ops_lower: &str) -> Option<u64> {
    let (lhs, rhs) = ops_lower.split_once(',')?;
    if lhs.trim() != "rsp" {
        return None;
    }
    parse_u64_imm(rhs.trim())
}

fn parse_rsp_store_reg(ops_lower: &str) -> Option<(i64, &str)> {
    let (lhs, rhs) = ops_lower.split_once(',')?;
    let off = parse_rsp_mem_offset(lhs.trim())?;
    let reg = rhs.trim();
    if matches!(reg, "rcx" | "rdx" | "r8" | "r9") {
        Some((off, reg))
    } else {
        None
    }
}

fn parse_rsp_lea_offset(ops_lower: &str) -> Option<i64> {
    let (_lhs, rhs) = ops_lower.split_once(',')?;
    parse_rsp_mem_offset(rhs.trim())
}

/// Parse expressions such as `[rsp + 0x8]`, `qword ptr [RSP + 0x10]`, `[rsp+16]`, or `[rsp]`.
fn parse_rsp_mem_offset(operand: &str) -> Option<i64> {
    let start = operand.find('[')?;
    let end = operand[start..].find(']')? + start;
    let inner = operand[start + 1..end].trim();
    if inner == "rsp" {
        return Some(0);
    }
    let rest = inner.strip_prefix("rsp")?.trim();
    if let Some(add) = rest.strip_prefix('+') {
        let imm = parse_u64_imm(add.trim())?;
        return i64::try_from(imm).ok();
    }
    if let Some(sub) = rest.strip_prefix('-') {
        let imm = parse_u64_imm(sub.trim())?;
        return i64::try_from(imm).ok().map(|v| -v);
    }
    None
}

fn parse_u64_imm(text: &str) -> Option<u64> {
    let cleaned = text.trim();
    if let Some(hex) = cleaned.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        cleaned.parse::<u64>().ok()
    }
}

fn win64_home_slot(base_offset: i64, reg: &str) -> Option<(u8, &'static str)> {
    match (base_offset, reg) {
        (0x08, "rcx") => Some((1, "RCX")),
        (0x10, "rdx") => Some((2, "RDX")),
        (0x18, "r8") => Some((3, "R8")),
        (0x20, "r9") => Some((4, "R9")),
        _ => None,
    }
}

fn has_varargs_c_marker(code: &str) -> bool {
    let lower = code.to_ascii_lowercase();
    [
        "vprintf",
        "vfprintf",
        "vsnprintf",
        "__stdio_common_vfprintf",
        "va_list",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn detect_stream_constants_in_c(
    function_addr: Address,
    code: &str,
    seen: &mut BTreeSet<String>,
    overlays: &mut Vec<InferredOverlay>,
) {
    let compact: String = code
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    for (pattern, stream_name, detail) in [
        (
            "__acrt_iob_func(0)",
            "stdin",
            "__acrt_iob_func(0) resolves to stdin (FILE *)",
        ),
        (
            "__acrt_iob_func(1)",
            "stdout",
            "__acrt_iob_func(1) resolves to stdout (FILE *)",
        ),
        (
            "__acrt_iob_func(2)",
            "stderr",
            "__acrt_iob_func(2) resolves to stderr (FILE *)",
        ),
        (
            "___stdinp",
            "stdin",
            "___stdinp references standard input stream (FILE *)",
        ),
        (
            "___stdoutp",
            "stdout",
            "___stdoutp references standard output stream (FILE *)",
        ),
        (
            "___stderrp",
            "stderr",
            "___stderrp references standard error stream (FILE *)",
        ),
    ] {
        if compact.contains(pattern) && seen.insert(stream_name.to_string()) {
            overlays.push(InferredOverlay {
                address: function_addr,
                kind: HeuristicKind::StandardStreamConstant,
                label: stream_name.to_string(),
                suggested_type: Some("FILE *".to_string()),
                detail: detail.to_string(),
                confidence: 0.95,
            });
        }
    }

    if compact.contains("__iob_func") && seen.insert("stdio_stream".to_string()) {
        overlays.push(InferredOverlay {
            address: function_addr,
            kind: HeuristicKind::StandardStreamConstant,
            label: "stdio_stream".to_string(),
            suggested_type: Some("FILE *".to_string()),
            detail: "__iob_func returns the CRT FILE* array".to_string(),
            confidence: 0.85,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pe64_info() -> BinaryInfo {
        BinaryInfo {
            path: "sample.exe".to_string(),
            binary_hash: "abc".to_string(),
            format: BinaryFormat::Pe64,
            arch: ArchKind::X86_64,
            language_id: "x86:LE:64:default:windows".to_string(),
            pointer_size: 8,
            big_endian: false,
            image_base: 0x140000000,
            entry_point: Some(0x140001000),
            is_stripped: true,
            sections: vec![],
            debug_info: None,
            slices: vec![],
        }
    }

    fn insn(address: u64, mnemonic: &str, operands: &str) -> Instruction {
        Instruction {
            address,
            bytes: vec![],
            mnemonic: mnemonic.to_string(),
            operands: operands.to_string(),
            known_flow: None,
        }
    }

    #[test]
    fn detects_win64_home_slots_before_and_after_sub_rsp() {
        let insns = vec![
            insn(0x140001000, "MOV", "qword ptr [RSP + 0x8],RCX"),
            insn(0x140001005, "SUB", "RSP,0x28"),
            insn(0x140001009, "MOV", "qword ptr [RSP + 0x38],RDX"),
            insn(0x14000100e, "MOV", "qword ptr [RSP + 0x40],R8"),
            insn(0x140001013, "MOV", "qword ptr [RSP + 0x48],R9"),
            insn(0x140001018, "LEA", "RAX,[RSP + 0x38]"),
        ];

        let report = analyze_function_heuristics(&pe64_info(), 0x140001000, &insns, None);
        assert_eq!(report.calling_convention, CallingConventionHint::Win64);

        let spills: Vec<&str> = report
            .overlays
            .iter()
            .filter(|o| o.kind == HeuristicKind::Win64HomeSlotSpill)
            .map(|o| o.label.as_str())
            .collect();
        assert_eq!(
            spills,
            vec![
                "param_1_home",
                "param_2_home",
                "param_3_home",
                "param_4_home"
            ]
        );

        assert!(
            report
                .overlays
                .iter()
                .any(|o| o.kind == HeuristicKind::StackFrameHint)
        );
        assert!(
            report
                .overlays
                .iter()
                .any(|o| o.kind == HeuristicKind::VaListCandidate
                    && o.suggested_type.as_deref() == Some("va_list"))
        );
    }

    #[test]
    fn detects_va_list_and_stdout_constant_from_decompiled_c() {
        let insns = vec![
            insn(0x140001200, "MOV", "[rsp+0x10], rdx"),
            insn(0x140001205, "MOV", "[rsp+0x18], r8"),
        ];
        let c = r#"
            int my_log(int count, ...) {
                FILE *out = __acrt_iob_func( 1 );
                return vfprintf(out, "fmt", ap);
            }
        "#;

        let report = analyze_function_heuristics(&pe64_info(), 0x140001200, &insns, Some(c));
        assert!(
            report
                .overlays
                .iter()
                .any(|o| o.kind == HeuristicKind::VaListCandidate)
        );
        assert!(report.overlays.iter().any(|o| {
            o.kind == HeuristicKind::StandardStreamConstant
                && o.label == "stdout"
                && o.suggested_type.as_deref() == Some("FILE *")
        }));
    }
}
