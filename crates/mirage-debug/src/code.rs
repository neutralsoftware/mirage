//! Answers what a session asks about the code, from the analysis of the file.

use std::ops::Range;

use mirage_core::{ArchKind, BinaryInfo, Flow, FunctionInfo, Instruction};

use crate::session::Code;

/// Decodes some instructions from an address on.
pub type Decode = Box<dyn Fn(u64, usize) -> Vec<Instruction> + Send>;

pub struct ProgramCode {
    arch: ArchKind,
    /// The processor only knows the short instruction set of ARM.
    is_thumb_only: bool,
    sections: Vec<Range<u64>>,
    executable: Vec<Range<u64>>,
    /// Where functions begin, in order.
    functions: Vec<u64>,
    decode: Decode,
}

impl ProgramCode {
    pub fn new(info: &BinaryInfo, functions: &[FunctionInfo], decode: Decode) -> Self {
        let range = |s: &mirage_core::SectionInfo| s.address..s.address + s.size;
        let mut functions: Vec<u64> = functions.iter().map(|f| f.address).collect();
        functions.sort_unstable();
        Self {
            arch: info.arch,
            is_thumb_only: ["Cortex", "v8-m"]
                .iter()
                .any(|name| info.language_id.contains(name)),
            sections: info.sections.iter().map(range).collect(),
            executable: info
                .sections
                .iter()
                .filter(|s| s.is_executable)
                .map(range)
                .collect(),
            functions,
            decode,
        }
    }

    /// Bytes of the instruction that is still executed after a jump or a call.
    fn delay_slot(&self) -> u64 {
        match self.arch {
            ArchKind::Mips
            | ArchKind::Mips64
            | ArchKind::Sparc
            | ArchKind::Sparc64
            | ArchKind::PaRisc => 4,
            ArchKind::SuperH => 2,
            _ => 0,
        }
    }

    fn end_of_call(&self, address: u64) -> Option<u64> {
        let call = (self.decode)(address, 1).into_iter().next()?;
        let is_call = call.address == address && matches!(call.flow(), Flow::Call(_));
        is_call.then(|| address + call.bytes.len() as u64 + self.delay_slot())
    }
}

impl Code for ProgramCode {
    fn contains(&self, address: u64) -> bool {
        self.sections.iter().any(|range| range.contains(&address))
    }

    fn function_start(&self, address: u64) -> Option<u64> {
        let next = self.functions.partition_point(|&start| start <= address);
        let start = *self.functions.get(next.checked_sub(1)?)?;
        let mut sections = self.executable.iter();
        sections
            .any(|range| range.contains(&start) && range.contains(&address))
            .then_some(start)
    }

    fn is_return(&self, address: u64) -> bool {
        let before = address.wrapping_sub(1);
        if !self.executable.iter().any(|range| range.contains(&before)) {
            return false;
        }
        let lengths: &[u64] = match self.arch {
            ArchKind::X86 | ArchKind::X86_64 => &[5, 2, 3, 6, 4, 7],
            ArchKind::Arm | ArchKind::Riscv32 | ArchKind::Riscv64 => &[4, 2],
            ArchKind::SuperH => &[4],
            _ if self.delay_slot() > 0 => &[8],
            _ => &[4, 2, 3, 6],
        };
        lengths
            .iter()
            .any(|len| self.end_of_call(address.wrapping_sub(*len)) == Some(address))
    }

    fn after_call(&self, address: u64) -> Option<u64> {
        self.end_of_call(address)
    }

    fn breakpoint_kind(&self, address: u64) -> usize {
        let size = |i: &Instruction| i.bytes.len();
        match self.arch {
            ArchKind::X86 | ArchKind::X86_64 => 1,
            ArchKind::Arm => {
                let start = self.function_start(address).unwrap_or(address);
                let is_short = (self.decode)(address, 1).first().map(size) == Some(2);
                let is_thumb =
                    || self.is_thumb_only || (self.decode)(start, 64).iter().any(|i| size(i) == 2);
                match is_short {
                    true => 2,
                    false if is_thumb() => 3,
                    false => 4,
                }
            }
            _ => (self.decode)(address, 1).first().map_or(4, size),
        }
    }
}
