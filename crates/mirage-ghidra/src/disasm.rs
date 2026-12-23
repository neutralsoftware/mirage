use std::collections::BTreeSet;
use std::ops::Range;

use ghidra_decompiler::program::Program;
use mirage_core::{CoreError, CoreResult, Instruction};

const MAX_PADDING_AFTER_RET: usize = 16;
const MAX_FORWARD_BRANCH_SPAN: u64 = 0x10_000;

pub fn disassemble_bounded(
    program: &Program,
    addr: u64,
    count: usize,
    known_fn_starts: &BTreeSet<u64>,
    code_ranges: &[Range<u64>],
) -> CoreResult<Vec<Instruction>> {
    if count == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let mut cursor = addr;
    let mut max_branch_target = addr;

    while out.len() < count {
        if !out.is_empty() {
            if known_fn_starts.contains(&cursor) {
                break;
            }
            if !code_ranges.is_empty() && !in_code_ranges(cursor, code_ranges) {
                break;
            }
        }

        let Some(raw) = decode_one(program, cursor, out.is_empty())? else {
            break;
        };
        let length = raw.length;
        if length == 0 {
            break;
        }
        let next_cursor = raw.address.saturating_add(length as u64);
        if is_conditional_branch(&raw.mnemonic)
            && let Some(target) = parse_hex_target(&raw.operands)
            && target > raw.address
            && target.saturating_sub(raw.address) <= MAX_FORWARD_BRANCH_SPAN
            && !has_fn_start_between(known_fn_starts, raw.address, target)
        {
            max_branch_target = max_branch_target.max(target);
        }

        let is_ret = is_return_mnemonic(&raw.mnemonic);
        out.push(Instruction {
            address: raw.address,
            bytes: raw.bytes,
            mnemonic: raw.mnemonic,
            operands: raw.operands,
        });
        cursor = next_cursor;

        if is_ret && cursor > max_branch_target {
            consume_alignment_padding(
                program,
                &mut cursor,
                count,
                known_fn_starts,
                code_ranges,
                &mut out,
            );
            break;
        }
    }

    Ok(out)
}

pub fn disassemble_unbounded(
    program: &Program,
    addr: u64,
    count: usize,
    code_ranges: &[Range<u64>],
) -> CoreResult<Vec<Instruction>> {
    if count == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let mut cursor = addr;

    while out.len() < count {
        if !out.is_empty() && !code_ranges.is_empty() && !in_code_ranges(cursor, code_ranges) {
            break;
        }
        let Some(raw) = decode_one(program, cursor, out.is_empty())? else {
            break;
        };
        if raw.length == 0 {
            break;
        }
        cursor = raw.address.saturating_add(raw.length as u64);
        out.push(Instruction {
            address: raw.address,
            bytes: raw.bytes,
            mnemonic: raw.mnemonic,
            operands: raw.operands,
        });
    }

    Ok(out)
}

fn decode_one(
    program: &Program,
    addr: u64,
    fail_on_err: bool,
) -> CoreResult<Option<ghidra_decompiler::program::Instruction>> {
    match program.disassemble(addr, 1) {
        Ok(mut batch) => {
            if batch.is_empty() {
                Ok(None)
            } else {
                Ok(Some(batch.remove(0)))
            }
        }
        Err(err) => {
            if fail_on_err {
                Err(CoreError::AnalysisFailed {
                    addr,
                    message: err.explain().to_string(),
                })
            } else {
                Ok(None)
            }
        }
    }
}

fn consume_alignment_padding(
    program: &Program,
    cursor: &mut u64,
    count: usize,
    known_fn_starts: &BTreeSet<u64>,
    code_ranges: &[Range<u64>],
    out: &mut Vec<Instruction>,
) {
    let mut padded = 0;
    while padded < MAX_PADDING_AFTER_RET && out.len() < count {
        if known_fn_starts.contains(cursor) {
            break;
        }
        if !code_ranges.is_empty() && !in_code_ranges(*cursor, code_ranges) {
            break;
        }
        let Ok(Some(raw)) = decode_one(program, *cursor, false) else {
            break;
        };
        if raw.length == 0 || !is_padding_instruction(&raw.mnemonic, &raw.operands) {
            break;
        }
        *cursor = raw.address.saturating_add(raw.length as u64);
        out.push(Instruction {
            address: raw.address,
            bytes: raw.bytes,
            mnemonic: raw.mnemonic,
            operands: raw.operands,
        });
        padded += 1;
    }
}

fn in_code_ranges(addr: u64, code_ranges: &[Range<u64>]) -> bool {
    code_ranges.iter().any(|range| range.contains(&addr))
}

fn has_fn_start_between(known_fn_starts: &BTreeSet<u64>, start: u64, end: u64) -> bool {
    known_fn_starts
        .range(start.saturating_add(1)..=end)
        .next()
        .is_some()
}

fn is_return_mnemonic(mnemonic: &str) -> bool {
    matches!(
        mnemonic.trim().to_ascii_lowercase().as_str(),
        "ret"
            | "retn"
            | "retq"
            | "retf"
            | "retaa"
            | "retab"
            | "iret"
            | "iretq"
            | "eret"
            | "eretaa"
            | "eretab"
    )
}

fn is_padding_instruction(mnemonic: &str, operands: &str) -> bool {
    let mnem = mnemonic.trim().to_ascii_lowercase();
    match mnem.as_str() {
        "nop" | "fnop" | "int3" | "brk" | "udf" => true,
        "int" => matches!(operands.trim(), "3" | "0x3"),
        _ => false,
    }
}

fn is_conditional_branch(mnemonic: &str) -> bool {
    let mnem = mnemonic.trim().to_ascii_lowercase();
    if mnem == "jmp" || mnem == "jmpq" || mnem == "jmps" || mnem == "b" || mnem == "bl" {
        return false;
    }
    mnem.starts_with('j')
        || mnem.starts_with("b.")
        || matches!(mnem.as_str(), "cbz" | "cbnz" | "tbz" | "tbnz")
}

fn parse_hex_target(operands: &str) -> Option<u64> {
    let mut last_hex = None;
    for token in operands.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if let Some(hex) = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            && !hex.is_empty()
            && let Ok(val) = u64::from_str_radix(hex, 16)
        {
            last_hex = Some(val);
        }
    }
    last_hex
}
