//! Reads any processor's instructions as p-code, the decompiler's small common language.
//!
//! One scanner written against it finds calls, jumps and references on every architecture.

use std::sync::Arc;

use ghidra_decompiler::address::Address as GhidraAddress;
use ghidra_decompiler::error::Result;
use ghidra_decompiler::opcodes::OpCode;
use ghidra_decompiler::pcoderaw::VarnodeData;
use ghidra_decompiler::program::Program;
use ghidra_decompiler::space::{SpaceRef, SpaceType};
use ghidra_decompiler::translate::{PcodeEmit, Translate};
use mirage_core::{Address, Flow};

/// Where an operand lives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    #[default]
    Constant,
    Memory,
    /// A register, or a value that only exists inside one instruction.
    Cell(i32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Operand {
    pub place: Place,
    pub offset: u64,
    pub size: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub code: OpCode,
    pub out: Option<Operand>,
    inputs: [Operand; 3],
    count: usize,
    /// Factor from a pointer to an address, for memory counted in words.
    pub word: u64,
    /// Whether a load or store reaches the memory that the program is in.
    pub reaches: bool,
}

impl Op {
    pub fn inputs(&self) -> &[Operand] {
        &self.inputs[..self.count]
    }
}

pub struct Lifter {
    translate: Arc<dyn Translate>,
    code: SpaceRef,
    data: SpaceRef,
    /// Distance between data memory and where the file puts it, on processors with two memories.
    pub data_bias: u64,
    /// Every instruction starts at a multiple of this.
    pub step: u64,
    /// Values here are gone after the instruction.
    pub scratch: i32,
}

struct Collector<'a> {
    lifter: &'a Lifter,
    ops: &'a mut Vec<Op>,
}

impl PcodeEmit for Collector<'_> {
    fn dump(
        &mut self,
        _: &GhidraAddress,
        code: OpCode,
        out: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) -> Result<()> {
        let mut op = Op {
            code,
            out: out.map(|v| self.lifter.operand(v)),
            inputs: [Operand::default(); 3],
            count: vars.len().min(3),
            word: 1,
            reaches: false,
        };
        for (slot, var) in op.inputs.iter_mut().zip(vars) {
            *slot = self.lifter.operand(var);
        }
        if let (OpCode::Load | OpCode::Store, Some(space)) = (code, vars.first()) {
            // The first operand is the number of a memory.
            for memory in [&self.lifter.code, &self.lifter.data] {
                if memory.get_index() as u64 == space.offset {
                    op.word = u64::from(memory.get_word_size().max(1));
                    op.reaches = self.lifter.is_visible(memory);
                }
            }
        }
        self.ops.push(op);
        Ok(())
    }
}

impl Lifter {
    pub fn new(program: &mut Program, data_bias: u64) -> Option<Self> {
        let glb = program.architecture();
        let translate = glb.translator().ok()?;
        Some(Self {
            code: glb.manager.get_default_code_space()?,
            data: glb.manager.get_default_data_space()?,
            step: translate.get_alignment().max(1) as u64,
            scratch: glb.manager.get_unique_space()?.get_index(),
            translate,
            data_bias,
        })
    }

    fn has_two_memories(&self) -> bool {
        self.code.get_index() != self.data.get_index()
    }

    fn is_visible(&self, space: &SpaceRef) -> bool {
        space.get_index() == self.code.get_index() || self.data_bias != 0
    }

    fn operand(&self, var: &VarnodeData) -> Operand {
        let mut offset = var.offset;
        let place = match &var.space {
            Some(space) if space.get_type() == SpaceType::Constant => Place::Constant,
            Some(space) if space.get_index() == self.code.get_index() => Place::Memory,
            Some(space) if space.get_index() == self.data.get_index() && self.data_bias != 0 => {
                offset += self.data_bias;
                Place::Memory
            }
            Some(space) => Place::Cell(space.get_index()),
            None => Place::Constant,
        };
        Operand {
            place,
            offset,
            size: var.size,
        }
    }

    /// The address that a load or store with a known pointer reaches.
    pub fn target(&self, op: &Op, pointer: u64) -> Address {
        let is_data =
            self.has_two_memories() && op.inputs[0].offset == self.data.get_index() as u64;
        pointer.wrapping_mul(op.word) + if is_data { self.data_bias } else { 0 }
    }

    /// Fills `ops` with the meaning of one instruction and returns its length, delay slot included.
    pub fn read(&self, at: Address, ops: &mut Vec<Op>) -> Option<u64> {
        ops.clear();
        let address = GhidraAddress::new(self.code.clone(), at);
        let mut collector = Collector { lifter: self, ops };
        // The decoder is a port and may panic on bytes that are no instruction.
        let length = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.translate.one_instruction(&mut collector, &address)
        }));
        match length {
            Ok(Ok(length)) if length > 0 => Some(length as u64),
            _ => None,
        }
    }

    pub fn register(&self, name: &str) -> Option<Operand> {
        self.translate
            .get_register(name)
            .ok()
            .map(|v| self.operand(&v))
    }
}

/// Where an instruction leads. `next` is the address after it.
pub fn flow(ops: &[Op], next: Address) -> Flow {
    let mut is_conditional = false;
    let mut found = Flow::Next;
    for op in ops {
        let first = op.inputs().first().copied().unwrap_or_default();
        let direct = (first.place == Place::Memory).then_some(first.offset);
        match op.code {
            OpCode::Cbranch if direct == Some(next) || first.place == Place::Constant => {
                is_conditional |= direct.is_some();
            }
            OpCode::Cbranch => return Flow::Branch(direct),
            OpCode::Branch if direct.is_some() => found = Flow::Jump(direct),
            OpCode::Branchind => found = Flow::Jump(None),
            OpCode::Return => found = Flow::Stop,
            OpCode::Call => return Flow::Call(direct),
            OpCode::Callind => return Flow::Call(None),
            _ => {}
        }
    }
    match found {
        Flow::Jump(target) if is_conditional => match target {
            Some(_) => Flow::Branch(target),
            None => Flow::Next,
        },
        Flow::Stop if is_conditional => Flow::Next,
        found => found,
    }
}
