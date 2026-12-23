//! The scanner's pass for processors without a decoder of their own. It follows constants through
//! registers in p-code, which is where split addresses and tables of pointers come together.

use std::collections::{BTreeMap, BTreeSet};

use ghidra_decompiler::opcodes::OpCode;
use mirage_core::{Address, ArchKind, Flow, XrefKind};

use crate::lift::{Lifter, Op, Operand, Place, flow};
use crate::scan::Pass;

/// A value known at this point of the code.
#[derive(Clone, Copy, Debug)]
struct Known {
    space: i32,
    offset: u64,
    size: u32,
    value: u64,
    /// First instruction that helped to build it.
    first: Address,
    /// Import slot it was loaded from.
    slot: Option<Address>,
    /// Whether it is the finished address of something, not half of one.
    is_whole: bool,
}

/// What the calling convention and the file say about registers.
pub struct Conventions {
    /// Registers that calls leave alone, as space and offset.
    pub kept: BTreeSet<(i32, u64)>,
    /// Registers with one value in the whole program.
    pub fixed: Vec<(Operand, u64)>,
    /// The register that holds a function's own address when it starts.
    pub own: Option<Operand>,
    /// The register in which startup code passes `main` to the C library, and how far behind that
    /// pointer it is when the register holds the address of a table.
    pub main: Option<(Operand, Option<u64>)>,
}

/// Import stubs load a slot and jump right after.
const STUB_SIZE: u64 = 20;

struct State<'a> {
    known: Vec<Known>,
    big: bool,
    conventions: &'a Conventions,
}

impl State<'_> {
    fn reset(&mut self, function: Option<Address>) {
        self.known.clear();
        for &(register, value) in &self.conventions.fixed {
            self.set(register, value, function.unwrap_or(0), None, true);
        }
        if let (Some(register), Some(address)) = (self.conventions.own, function) {
            self.set(register, address, address, None, false);
        }
    }

    fn after_call(&mut self) {
        let kept = &self.conventions.kept;
        let fixed = &self.conventions.fixed;
        self.known.retain(|k| {
            kept.contains(&(k.space, k.offset)) || fixed.iter().any(|f| f.0.offset == k.offset)
        });
    }

    fn forget(&mut self, out: Operand) {
        let Place::Cell(space) = out.place else {
            return;
        };
        let end = out.offset + u64::from(out.size);
        self.known.retain(|k| {
            k.space != space || k.offset >= end || k.offset + u64::from(k.size) <= out.offset
        });
    }

    fn set(
        &mut self,
        out: Operand,
        value: u64,
        first: Address,
        slot: Option<Address>,
        is_whole: bool,
    ) {
        self.forget(out);
        if let Place::Cell(space) = out.place {
            self.known.push(Known {
                space,
                offset: out.offset,
                size: out.size,
                value: mask(value, out.size),
                first,
                slot,
                is_whole,
            });
        }
    }

    fn get(&self, input: Operand, at: Address) -> Option<Known> {
        let space = match input.place {
            Place::Constant => {
                return Some(Known {
                    space: 0,
                    offset: 0,
                    size: input.size,
                    value: input.offset,
                    first: at,
                    slot: None,
                    is_whole: false,
                });
            }
            Place::Memory => return None,
            Place::Cell(space) => space,
        };
        self.known.iter().rev().find_map(|k| {
            let inside = k.space == space
                && input.offset >= k.offset
                && input.offset + u64::from(input.size) <= k.offset + u64::from(k.size);
            inside.then(|| {
                let skip = input.offset - k.offset;
                let low = if self.big {
                    u64::from(k.size - input.size) - skip
                } else {
                    skip
                };
                Known {
                    value: mask(k.value >> (low * 8), input.size),
                    ..*k
                }
            })
        })
    }

    fn is_fixed(&self, out: Operand) -> bool {
        self.conventions
            .fixed
            .iter()
            .any(|(register, _)| register.place == out.place && register.offset == out.offset)
    }
}

fn mask(value: u64, size: u32) -> u64 {
    match size {
        0 | 8.. => value,
        size => value & ((1 << (size * 8)) - 1),
    }
}

fn extend(value: u64, size: u32) -> u64 {
    let bits = 64 - size.clamp(1, 8) * 8;
    ((value << bits) as i64 >> bits) as u64
}

fn combine(op: &Op, a: u64, b: u64) -> Option<u64> {
    let inputs = op.inputs();
    Some(match op.code {
        OpCode::IntAdd | OpCode::Ptrsub => a.wrapping_add(b),
        OpCode::IntSub => a.wrapping_sub(b),
        OpCode::IntAnd => a & b,
        OpCode::IntOr => a | b,
        OpCode::IntXor => a ^ b,
        OpCode::IntLeft => a.checked_shl(b as u32).unwrap_or(0),
        OpCode::IntRight => a.checked_shr(b as u32).unwrap_or(0),
        OpCode::IntMult => a.wrapping_mul(b),
        OpCode::Subpiece => a.checked_shr(b as u32 * 8).unwrap_or(0),
        OpCode::Piece => a.checked_shl(inputs[1].size * 8).unwrap_or(0) | b,
        _ => return None,
    })
}

impl Pass<'_> {
    pub fn lifted(
        &mut self,
        start: Address,
        end: Address,
        lifter: &Lifter,
        conventions: &Conventions,
    ) {
        let image = self.image;
        let word = image.pointer_size() as u32;
        let is_arm = image.info.arch == ArchKind::Arm;
        // These build addresses in two steps, and the first half may look like one already.
        let in_halves = matches!(
            image.info.arch,
            ArchKind::Mips
                | ArchKind::Mips64
                | ArchKind::PowerPc
                | ArchKind::PowerPc64
                | ArchKind::Riscv32
                | ArchKind::Riscv64
                | ArchKind::Sparc
                | ArchKind::Sparc64
                | ArchKind::LoongArch32
                | ArchKind::LoongArch64
                | ArchKind::Aarch64
        );
        let mut state = State {
            known: Vec::new(),
            big: image.info.big_endian,
            conventions,
        };
        state.reset(Some(start));
        let mut ops: Vec<Op> = Vec::new();
        let mut stopped = true;
        // Constants that code loads from right behind itself.
        let mut pools: BTreeSet<Address> = BTreeSet::new();
        // What was known where the code jumped ahead to a place that nothing falls into.
        let mut carried: BTreeMap<Address, Vec<Known>> = BTreeMap::new();
        let entry = image.info.entry_point.unwrap_or(u64::MAX);
        let mut at = start;
        let mut seeds = image.seeds.range(start..end).map(|(&a, _)| a).peekable();
        while at < end {
            while seeds.next_if(|&seed| seed < at).is_some() {}
            let is_seed = seeds.peek() == Some(&at);
            if image.is_literal(at) || (pools.contains(&at) && !is_seed) {
                at += 4 - at % 4;
                stopped = true;
                continue;
            }
            let step = match is_arm && image.is_thumb(at) {
                true => 2,
                false => lifter.step,
            };
            if stopped && !is_seed && image.number(at, step as usize) == Some(0) {
                self.pad(at, at + step);
                at += step;
                continue;
            }
            let Some(length) = lifter.read(at, &mut ops) else {
                at += step;
                stopped = true;
                continue;
            };
            let next = at + length;
            // Something else starts inside of this, so it is no instruction.
            if seeds.clone().any(|seed| seed > at && seed < next) {
                at = seeds.clone().find(|&seed| seed > at).unwrap_or(next);
                stopped = true;
                continue;
            }
            if stopped && ops.is_empty() {
                self.pad(at, next);
                at = next;
                continue;
            }
            if stopped {
                self.mark(at);
            }
            let arrived = carried.remove(&at);
            if is_seed {
                state.reset(Some(at));
                carried.clear();
            } else if stopped {
                match arrived {
                    Some(known) => {
                        state.known = known;
                        state.known.iter_mut().for_each(|k| k.first = at);
                    }
                    None => state.reset(Some(at)),
                }
            }
            self.starts.insert(at);
            state.known.retain(|k| k.space != lifter.scratch);
            let kind = flow(&ops, next);
            // A call of the next instruction only asks where it is.
            let is_call = matches!(kind, Flow::Call(to) if to != Some(next));

            for op in &ops {
                let inputs = op.inputs();
                let known = |n: usize| inputs.get(n).and_then(|&input| state.get(input, at));
                match op.code {
                    OpCode::Call | OpCode::Branch | OpCode::Cbranch => {
                        let Some(target) = inputs.first().filter(|i| i.place == Place::Memory)
                        else {
                            continue;
                        };
                        let to = if is_arm {
                            target.offset & !1
                        } else {
                            target.offset
                        };
                        if op.code != OpCode::Cbranch {
                            self.find_main(at, entry, &state, conventions);
                        }
                        if op.code == OpCode::Call {
                            if to != next {
                                self.xref(at, to, XrefKind::Call);
                            }
                        } else if to != next {
                            self.xref(at, to, XrefKind::Jump);
                            if matches!(kind, Flow::Jump(_)) {
                                self.jumps.push((at, to));
                            }
                            if to > next {
                                carried.entry(to).or_insert_with(|| {
                                    let is_lasting = |k: &&Known| k.space != lifter.scratch;
                                    state.known.iter().filter(is_lasting).copied().collect()
                                });
                            }
                        }
                        continue;
                    }
                    OpCode::Callind | OpCode::Branchind => {
                        self.find_main(at, entry, &state, conventions);
                        let Some(pointer) = known(0) else { continue };
                        let is_call = op.code == OpCode::Callind;
                        let kind = if is_call {
                            XrefKind::Call
                        } else {
                            XrefKind::Jump
                        };
                        if let Some(slot) = pointer.slot {
                            self.xref(at, slot, kind);
                            let is_near = at.wrapping_sub(pointer.first) <= STUB_SIZE;
                            if is_near && (!is_call || image.is_stub(pointer.first)) {
                                self.slot_jumps.push((pointer.first, slot));
                            }
                        } else {
                            let to = pointer.value & if is_arm { !1 } else { !0 };
                            if image.is_callable(to) {
                                self.xref(at, to, kind);
                                if !is_call {
                                    self.jumps.push((at, to));
                                }
                            }
                        }
                        continue;
                    }
                    OpCode::Store => {
                        if op.reaches
                            && let Some(pointer) = known(1)
                        {
                            let to = lifter.target(op, pointer.value);
                            self.xref(at, to, XrefKind::Write);
                            self.width(to, inputs.get(2).map_or(1, |i| i.size as usize));
                        }
                        // A finished address that is stored or passed on.
                        self.taken(at, known(2), in_halves);
                        continue;
                    }
                    _ => {}
                }
                for input in inputs.iter().filter(|i| i.place == Place::Memory) {
                    self.xref(at, input.offset, XrefKind::Read);
                    self.width(input.offset, input.size as usize);
                }
                let Some(out) = op.out else { continue };
                if out.place == Place::Memory {
                    self.xref(at, out.offset, XrefKind::Write);
                    self.width(out.offset, out.size as usize);
                    continue;
                }
                let result: Option<(u64, Address, Option<Address>, bool)> = match op.code {
                    OpCode::Load => {
                        let pointer = known(1).filter(|_| op.reaches);
                        pointer.and_then(|pointer| {
                            let from = lifter.target(op, pointer.value);
                            if !image.is_mapped(from) {
                                return None;
                            }
                            self.xref(at, from, XrefKind::Read);
                            self.width(from, out.size as usize);
                            if self.slots.contains(&from) {
                                return Some((0, pointer.first, Some(from), false));
                            }
                            let in_code = image.is_code(from);
                            if in_code {
                                pools.insert(from & !3);
                            }
                            if out.size != word || !(in_code || image.is_table(from)) {
                                return None;
                            }
                            let value = image.pointer_at(from)?;
                            if value != 0 && image.is_mapped(value) {
                                let to = match is_arm && image.is_code(value) {
                                    true => value & !1,
                                    false => value,
                                };
                                self.xref(at, to, XrefKind::Address);
                            }
                            Some((value, pointer.first, None, true))
                        })
                    }
                    OpCode::Copy | OpCode::Cast | OpCode::IntZext => {
                        known(0).map(|k| (k.value, k.first, k.slot, k.is_whole))
                    }
                    OpCode::IntSext => known(0)
                        .map(|k| (extend(k.value, inputs[0].size), k.first, k.slot, k.is_whole)),
                    OpCode::IntNegate => known(0).map(|k| (!k.value, k.first, None, false)),
                    OpCode::Int2comp => {
                        known(0).map(|k| (k.value.wrapping_neg(), k.first, None, false))
                    }
                    _ if inputs.len() == 2 => match (known(0), known(1)) {
                        (Some(a), Some(b)) => combine(op, a.value, b.value).map(|value| {
                            let both = inputs.iter().all(|i| i.place == Place::Constant);
                            let slot = a.slot.or(b.slot).filter(|_| value == 0);
                            let sums = matches!(op.code, OpCode::IntAdd | OpCode::IntOr);
                            (value, a.first.min(b.first), slot, sums && !both)
                        }),
                        _ => None,
                    },
                    _ => None,
                };
                match result {
                    Some((value, first, slot, is_whole)) => {
                        // Pointers of loads only pass through; their loads count instead.
                        let scratch = Place::Cell(lifter.scratch);
                        let is_register = out.place != scratch
                            && (!matches!(op.code, OpCode::Copy | OpCode::Cast)
                                || inputs[0].place == Place::Constant
                                || inputs[0].place == scratch);
                        let shown = Known {
                            space: 0,
                            offset: 0,
                            size: out.size,
                            value: mask(value, out.size),
                            first,
                            slot,
                            is_whole,
                        };
                        // Calls keep the address after them, which refers to nothing.
                        let is_return = is_call && shown.value & !1 == next;
                        if is_register && !is_return && out.size == word && op.code != OpCode::Load
                        {
                            self.taken(at, Some(shown), in_halves);
                        }
                        state.set(out, value, first, slot, is_whole);
                    }
                    // Code that restores the global pointer from the stack restores its value.
                    None if state.is_fixed(out) => {}
                    None => state.forget(out),
                }
            }

            stopped = match kind {
                Flow::Stop => true,
                Flow::Jump(to) => to != Some(next),
                _ => false,
            };
            if is_call {
                state.after_call();
            }
            at = next;
        }
    }

    /// Startup code passes `main` to the C library in a known register.
    fn find_main(
        &mut self,
        at: Address,
        entry: Address,
        state: &State<'_>,
        conventions: &Conventions,
    ) {
        if self.out.main.is_some() || !(entry..entry.saturating_add(0x200)).contains(&at) {
            return;
        }
        let Some((register, table)) = conventions.main else {
            return;
        };
        let Some(known) = state.get(register, at).filter(|k| k.slot.is_none()) else {
            return;
        };
        let image = self.image;
        let value = match table {
            Some(skip) => image.pointer_at(known.value.wrapping_add(skip)),
            None => Some(known.value),
        };
        let is_arm = image.info.arch == ArchKind::Arm;
        self.out.main = value
            .map(|value| if is_arm { value & !1 } else { value })
            .filter(|&value| image.is_code(value) && !(entry..=at).contains(&value));
    }

    /// Records that code computes the address of something.
    fn taken(&mut self, at: Address, known: Option<Known>, in_halves: bool) {
        let Some(known) = known.filter(|k| k.slot.is_none()) else {
            return;
        };
        if (in_halves && !known.is_whole) || !self.image.is_mapped(known.value) {
            return;
        }
        let is_arm = self.image.info.arch == ArchKind::Arm;
        let to = match is_arm && self.image.is_code(known.value) {
            true => known.value & !1,
            false => known.value,
        };
        // Small programs start so low that every number is an address. References to code need
        // a function there to mean something.
        let is_small = self.image.pointer_size() < 4;
        if !(is_small && self.image.is_code(to) && !self.image.seeds.contains_key(&to)) {
            self.xref(at, to, XrefKind::Address);
        }
    }

    fn mark(&mut self, at: Address) {
        if !self.follows_padding(at) {
            // Functions packed back to back count as following empty padding.
            self.out.padding.push((at, at));
        }
    }

    fn follows_padding(&self, at: Address) -> bool {
        self.out.padding.last().is_some_and(|p| p.1 == at)
    }
}
