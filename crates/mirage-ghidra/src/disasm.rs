use std::collections::BTreeSet;
use std::ops::Range;

use ghidra_decompiler::program::Program;
use mirage_core::{CoreError, CoreResult, Flow, Instruction};

use crate::lift::{self, Lifter, Op};

const MAX_PADDING_AFTER_RET: usize = 16;
const MAX_FORWARD_BRANCH_SPAN: u64 = 0x10_000;

/// Decodes instructions one at a time, with where they lead when the text alone does not tell.
pub struct Reader<'a> {
    program: &'a Program,
    lifter: Option<&'a Lifter>,
    ops: Vec<Op>,
    /// Branch whose delay slot comes next. Execution leaves after that instruction.
    delayed: Option<Flow>,
}

impl<'a> Reader<'a> {
    pub fn new(program: &'a Program, lifter: Option<&'a Lifter>) -> Self {
        Self {
            program,
            lifter,
            ops: Vec::new(),
            delayed: None,
        }
    }

    /// Whether the instruction leaves for somewhere else without a condition.
    pub fn is_jump(&mut self, addr: u64) -> bool {
        if let Some(lifter) = self.lifter {
            return lifter
                .read(addr, &mut self.ops)
                .is_some_and(|n| matches!(lift::flow(&self.ops, addr + n), Flow::Jump(_)));
        }
        self.read(addr)
            .is_ok_and(|instruction| matches!(instruction.flow(), Flow::Jump(_)))
    }

    /// Whether nothing but padding comes between the call at `addr` and `end`.
    pub fn is_last(&mut self, addr: u64, end: u64) -> bool {
        let length = match self.lifter {
            Some(lifter) => lifter.read(addr, &mut self.ops),
            None => self.read(addr).ok().map(|i| i.bytes.len() as u64),
        };
        let Some(mut cursor) = length.map(|length| addr + length) else {
            return false;
        };
        for _ in 0..MAX_PADDING_AFTER_RET {
            if cursor >= end {
                return true;
            }
            match self.read(cursor) {
                Ok(next) if is_padding_instruction(&next.mnemonic, &next.operands) => {
                    cursor = end_of(&next);
                }
                _ => return false,
            }
        }
        false
    }

    fn read(&mut self, addr: u64) -> CoreResult<Instruction> {
        let raw = self
            .program
            .disassemble(addr, 1)
            .ok()
            .and_then(|mut batch| batch.pop())
            .filter(|raw| raw.length > 0)
            .ok_or_else(|| CoreError::AnalysisFailed {
                addr,
                message: "there is no instruction here".into(),
            })?;
        let mut known_flow = self.delayed.take();
        if known_flow.is_none()
            && let Some(lifter) = self.lifter
            && let Some(length) = lifter.read(addr, &mut self.ops)
        {
            let flow = lift::flow(&self.ops, addr + length);
            let has_slot = length > raw.length as u64;
            known_flow = Some(match flow {
                Flow::Jump(_) | Flow::Branch(_) | Flow::Stop if has_slot => {
                    self.delayed = Some(flow);
                    Flow::Next
                }
                flow => flow,
            });
        }
        Ok(Instruction {
            address: raw.address,
            bytes: raw.bytes,
            mnemonic: raw.mnemonic,
            operands: raw.operands,
            known_flow,
        })
    }
}

fn end_of(instruction: &Instruction) -> u64 {
    instruction
        .address
        .saturating_add(instruction.bytes.len() as u64)
}

/// One function: up to `end` when that is known, otherwise as far as control flow leads.
pub fn disassemble_bounded(
    mut reader: Reader<'_>,
    addr: u64,
    count: usize,
    end: Option<u64>,
    known_fn_starts: &BTreeSet<u64>,
    code_ranges: &[Range<u64>],
) -> CoreResult<Vec<Instruction>> {
    let mut out: Vec<Instruction> = Vec::new();
    let mut cursor = addr;
    let mut max_branch_target = addr;

    while out.len() < count {
        if !out.is_empty()
            && (known_fn_starts.contains(&cursor)
                || !in_code_ranges(cursor, code_ranges)
                || end.is_some_and(|end| cursor >= end))
        {
            break;
        }
        let instruction = match reader.read(cursor) {
            Ok(instruction) => instruction,
            Err(err) if out.is_empty() => return Err(err),
            Err(_) => break,
        };
        let at = instruction.address;
        let target = match instruction.known_flow {
            Some(Flow::Branch(target)) => target,
            Some(_) => None,
            None if is_conditional_branch(&instruction.mnemonic) => {
                parse_hex_target(&instruction.operands)
            }
            None => None,
        };
        if let Some(target) = target
            && target > at
            && target - at <= MAX_FORWARD_BRANCH_SPAN
            && !has_fn_start_between(known_fn_starts, at, target)
        {
            max_branch_target = max_branch_target.max(target);
        }
        let is_ret = match instruction.known_flow {
            Some(flow) => flow == Flow::Stop,
            None => is_return_mnemonic(&instruction.mnemonic),
        };
        cursor = end_of(&instruction);
        out.push(instruction);

        if is_ret && cursor > max_branch_target && end.is_none() {
            let mut padded = 0;
            while padded < MAX_PADDING_AFTER_RET
                && out.len() < count
                && !known_fn_starts.contains(&cursor)
                && in_code_ranges(cursor, code_ranges)
                && let Ok(next) = reader.read(cursor)
                && is_padding_instruction(&next.mnemonic, &next.operands)
            {
                cursor = end_of(&next);
                out.push(next);
                padded += 1;
            }
            break;
        }
    }
    Ok(out)
}

pub fn disassemble_unbounded(
    mut reader: Reader<'_>,
    addr: u64,
    count: usize,
    code_ranges: &[Range<u64>],
) -> CoreResult<Vec<Instruction>> {
    let mut out: Vec<Instruction> = Vec::new();
    let mut cursor = addr;
    while out.len() < count && (out.is_empty() || in_code_ranges(cursor, code_ranges)) {
        match reader.read(cursor) {
            Ok(instruction) => {
                cursor = end_of(&instruction);
                out.push(instruction);
            }
            Err(err) if out.is_empty() => return Err(err),
            Err(_) => break,
        }
    }
    Ok(out)
}

fn in_code_ranges(addr: u64, code_ranges: &[Range<u64>]) -> bool {
    code_ranges.is_empty() || code_ranges.iter().any(|range| range.contains(&addr))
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
