//! One fast pass over all code. It yields cross references, function starts and import stubs
//! without running the decompiler, so even large programs open quickly.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{
    Decoder, DecoderOptions, FlowControl, InstructionInfoFactory, Mnemonic, OpAccess, OpKind,
    Register,
};
use mirage_core::{Address, ArchKind, FunctionOrigin, Xref, XrefKind};

use crate::image::{Image, Seed};
use crate::lift::Lifter;
use crate::sweep::Conventions;

#[derive(Default)]
pub struct Scan {
    pub xrefs: Vec<Xref>,
    /// Function starts found by following calls and pointers.
    pub found: BTreeSet<Address>,
    /// Stub address to import slot.
    pub stubs: BTreeMap<Address, Address>,
    /// Widest direct access to an address, in bytes.
    pub widths: BTreeMap<Address, u8>,
    /// Returns of 32-bit x86, with the size of the arguments they take off the stack.
    pub returns: BTreeMap<Address, u16>,
    /// Runs of alignment padding, by start.
    pub padding: Vec<(Address, Address)>,
    /// The function that the startup code hands to the C library.
    pub main: Option<Address>,
}

/// Whether this module decodes the instructions itself. Others go through the decompiler's p-code.
pub fn has_decoder(arch: ArchKind) -> bool {
    matches!(arch, ArchKind::X86 | ArchKind::X86_64 | ArchKind::Aarch64)
}

/// Seeds must already be in `image`; new ones are added to it.
pub fn scan(image: &mut Image, lifter: Option<(&Lifter, &Conventions)>) -> Scan {
    let slots: BTreeSet<Address> = image.imports.iter().filter_map(|i| i.slot).collect();
    let mut pass = Pass {
        image,
        slots: &slots,
        out: Scan::default(),
        jumps: Vec::new(),
        slot_jumps: Vec::new(),
        tables: BTreeSet::new(),
        starts: BTreeSet::new(),
    };
    for range in image.code.clone() {
        match (lifter, image.info.arch) {
            (Some((lifter, conventions)), _) => {
                pass.lifted(range.start, range.end, lifter, conventions);
            }
            (None, ArchKind::Aarch64) => pass.arm64(range.start, range.end),
            (None, _) => pass.x86(range.start, range.end),
        }
    }
    let Pass {
        mut out,
        jumps,
        slot_jumps,
        tables,
        starts,
        ..
    } = pass;

    let mut functions: BTreeSet<Address> = image.seeds.keys().copied().collect();
    for xref in &mut out.xrefs {
        if matches!(xref.kind, XrefKind::Call | XrefKind::Jump) {
            xref.to = image.global_entry(xref.to);
        }
        if xref.kind == XrefKind::Call && starts.contains(&xref.to) && !image.is_stub(xref.to) {
            out.found.insert(xref.to);
        }
    }
    functions.extend(&out.found);

    let jumped: BTreeSet<Address> = jumps.iter().map(|&(_, to)| to).collect();
    for (start, slot) in slot_jumps {
        if functions.contains(&start) || jumped.contains(&start) || image.is_stub(start) {
            out.stubs.insert(start, slot);
            out.found.remove(&start);
        }
    }

    // Code whose address is stored in data or loaded into a register is a function when it sits
    // where a compiler would put one: aligned, after padding or after the end of other code.
    let after_padding: BTreeSet<Address> = out.padding.iter().map(|&(_, end)| end).collect();
    let in_known = |address: Address| {
        image
            .seeds
            .range(..address)
            .next_back()
            .is_some_and(|(start, seed)| {
                image.lists_functions || seed.size.is_some_and(|size| address < start + size)
            })
    };
    let labels = switch_labels(image, &tables);
    let taken = image
        .pointers
        .iter()
        .filter(|(slot, _)| !labels.contains(slot) && !slots.contains(slot))
        .map(|&(_, target)| target)
        .chain(
            out.xrefs
                .iter()
                .filter(|x| x.kind == XrefKind::Address)
                .map(|x| x.to),
        );
    for target in taken {
        if starts.contains(&target)
            && after_padding.contains(&target)
            && !image.is_stub(target)
            && !in_known(target)
            && !functions.contains(&target)
        {
            out.found.insert(target);
        }
    }
    functions.extend(&out.found);

    // A jump that leaves its function through the front door of padded code is a tail call.
    for &(from, to) in &jumps {
        let own = functions.range(..=from).next_back().copied();
        let next = functions.range(from + 1..).next().copied();
        let leaves = own.is_some_and(|start| to < start) || next.is_some_and(|start| to >= start);
        let is_free = !functions.contains(&to) && !image.is_stub(to) && !in_known(to);
        if leaves && is_free && starts.contains(&to) && after_padding.contains(&to) {
            out.found.insert(to);
        }
    }

    for &address in &out.found {
        image.seeds.entry(address).or_insert(Seed {
            name: None,
            symbol: None,
            size: None,
            origin: FunctionOrigin::Discovered,
        });
    }
    fill_sizes(image, &out);
    for &(from, to) in &image.pointers {
        out.xrefs.push(Xref {
            to,
            from,
            kind: XrefKind::Address,
        });
    }
    out
}

/// Slots of pointer tables that `switch` statements jump through.
fn switch_labels(image: &Image, tables: &BTreeSet<Address>) -> BTreeSet<Address> {
    let size = image.pointer_size() as u64;
    let mut out = BTreeSet::new();
    for &table in tables {
        let start = image.pointers.partition_point(|p| p.0 < table);
        let run = image.pointers[start..]
            .iter()
            .enumerate()
            .take_while(|&(n, &(slot, target))| {
                let is_next = slot == table + n as u64 * size && image.is_code(target);
                is_next && (n == 0 || !tables.contains(&slot))
            });
        out.extend(run.map(|(_, &(slot, _))| slot));
    }
    out
}

/// A function without a recorded size ends at the next one, minus padding.
fn fill_sizes(image: &mut Image, scan: &Scan) {
    let padded_ends: BTreeMap<Address, Address> = scan
        .padding
        .iter()
        .map(|&(start, end)| (end, start))
        .collect();
    let starts: Vec<Address> = image
        .seeds
        .keys()
        .chain(scan.stubs.keys())
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for (n, &start) in starts.iter().enumerate() {
        let Some(section) = image.code.iter().find(|r| r.contains(&start)) else {
            continue;
        };
        let end = starts
            .get(n + 1)
            .copied()
            .unwrap_or(section.end)
            .min(section.end);
        let end = padded_ends
            .get(&end)
            .copied()
            .filter(|&e| e > start)
            .unwrap_or(end);
        if let Some(seed) = image.seeds.get_mut(&start)
            && seed.size.is_none()
        {
            seed.size = Some(end - start);
        }
    }
}

pub struct Pass<'a> {
    pub image: &'a Image,
    pub slots: &'a BTreeSet<Address>,
    pub out: Scan,
    pub jumps: Vec<(Address, Address)>,
    /// First instruction of a sequence jumping through an import slot, and the slot.
    pub slot_jumps: Vec<(Address, Address)>,
    /// Pointer tables indexed by a jump.
    tables: BTreeSet<Address>,
    /// Addresses at which the sweep decoded an instruction.
    pub starts: BTreeSet<Address>,
}

impl Pass<'_> {
    pub fn xref(&mut self, from: Address, to: Address, kind: XrefKind) {
        if self.image.is_mapped(to) {
            self.out.xrefs.push(Xref { to, from, kind });
        }
    }

    pub fn width(&mut self, address: Address, bytes: usize) {
        let bytes = bytes.min(16) as u8;
        let widest = self.out.widths.entry(address).or_insert(bytes);
        *widest = bytes.max(*widest);
    }

    pub fn pad(&mut self, start: Address, end: Address) {
        match self.out.padding.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => self.out.padding.push((start, end)),
        }
    }

    fn x86(&mut self, start: Address, end: Address) {
        let image = self.image;
        let bitness = if image.info.arch == ArchKind::X86 {
            32
        } else {
            64
        };
        // Position-independent code never holds addresses in immediates.
        let low_image = image.info.image_base < 0x1_0000_0000;
        let bytes = image.slice(start);
        let bytes = &bytes[..bytes.len().min((end - start) as usize)];
        let mut decoder = Decoder::with_ip(bitness, bytes, start, DecoderOptions::NONE);
        let mut instruction = iced_x86::Instruction::default();
        let mut factory = InstructionInfoFactory::new();
        let mut landing_pad = None;
        // The last load from an indexed table: its end, the table and the register.
        let mut indexed: Option<(Address, Address, Register)> = None;
        // 32-bit code that can run anywhere keeps an address of its own in a register.
        let mut base: Option<(Register, Address)> = None;
        let mut here = None;
        let mut stopped = true;
        let mut seeds = image.seeds.range(start..end).map(|(&a, _)| a).peekable();

        while decoder.can_decode() {
            let at = decoder.ip();
            decoder.decode_out(&mut instruction);
            // Data between functions can swallow the start of the next one. Trust the symbols.
            while seeds.next_if(|&seed| seed <= at).is_some() {}
            if let Some(&seed) = seeds.peek()
                && seed < decoder.ip()
            {
                let _ = decoder.set_position((seed - start) as usize);
                decoder.set_ip(seed);
                stopped = true;
                continue;
            }
            if instruction.is_invalid() {
                stopped = true;
                continue;
            }
            let next = decoder.ip();
            let mnemonic = instruction.mnemonic();
            if bitness == 32 && mnemonic == Mnemonic::Ret {
                let has_size = instruction.op_count() > 0;
                let size = if has_size {
                    instruction.immediate16()
                } else {
                    0
                };
                self.out.returns.insert(at, size);
            }
            let is_padding = mnemonic == Mnemonic::Int3
                || (stopped && (mnemonic == Mnemonic::Nop || is_wide_nop(&instruction)))
                || (stopped && bytes[(at - start) as usize..(next - start) as usize] == [0, 0]);
            if is_padding {
                self.pad(at, next);
                stopped = true;
                continue;
            }
            if stopped && self.out.padding.last().is_none_or(|p| p.1 != at) {
                // Functions packed back to back count as following empty padding.
                self.out.padding.push((at, at));
            }
            self.starts.insert(at);
            stopped = matches!(
                instruction.flow_control(),
                FlowControl::Return
                    | FlowControl::UnconditionalBranch
                    | FlowControl::IndirectBranch
            ) || mnemonic == Mnemonic::Ud2
                || mnemonic == Mnemonic::Hlt;

            let memory = memory_target(&instruction, base);
            if bitness == 32 {
                if image.seeds.contains_key(&at) {
                    base = None;
                }
                self.follow_base(&instruction, &mut base, &mut here);
            }
            let is_indexed = instruction.memory_index() != Register::None;
            if instruction.flow_control() == FlowControl::IndirectBranch {
                match (memory, indexed) {
                    (Some(table), _) if is_indexed => {
                        self.tables.insert(table);
                    }
                    (None, Some((end, table, register)))
                        if at - end < 12 && register == instruction.op0_register() =>
                    {
                        self.tables.insert(table);
                    }
                    _ => {}
                }
            } else if let Some(table) = memory
                && is_indexed
                && mnemonic == Mnemonic::Mov
            {
                indexed = Some((next, table, instruction.op0_register()));
            }
            match instruction.flow_control() {
                FlowControl::Call
                | FlowControl::UnconditionalBranch
                | FlowControl::ConditionalBranch
                    if instruction.op0_kind() != OpKind::Memory
                        && instruction.near_branch_target() != 0
                        && instruction.near_branch_target() != next =>
                {
                    let target = instruction.near_branch_target();
                    let is_call = instruction.flow_control() == FlowControl::Call;
                    self.xref(
                        at,
                        target,
                        if is_call {
                            XrefKind::Call
                        } else {
                            XrefKind::Jump
                        },
                    );
                    if instruction.flow_control() == FlowControl::UnconditionalBranch {
                        self.jumps.push((at, target));
                    }
                }
                FlowControl::IndirectCall | FlowControl::IndirectBranch => {
                    if let Some(slot) = memory {
                        let is_import = self.slots.contains(&slot);
                        let kind = match instruction.flow_control() {
                            FlowControl::IndirectCall if is_import => XrefKind::Call,
                            _ if is_import => XrefKind::Jump,
                            _ => XrefKind::Read,
                        };
                        self.xref(at, slot, kind);
                        if is_import && instruction.flow_control() == FlowControl::IndirectBranch {
                            let pad = landing_pad.filter(|&(_, end)| end == at);
                            self.slot_jumps
                                .push((pad.map_or(at, |(start, _)| start), slot));
                        }
                    }
                }
                _ => {
                    if let Some(target) = memory {
                        let kind = if mnemonic == Mnemonic::Lea {
                            XrefKind::Address
                        } else {
                            self.width(target, instruction.memory_size().size());
                            access(&mut factory, &instruction)
                        };
                        self.xref(at, target, kind);
                        if kind == XrefKind::Read && image.is_table(target) {
                            self.through_table(at, target);
                        }
                    }
                    if low_image {
                        for n in 0..instruction.op_count() {
                            if matches!(
                                instruction.op_kind(n),
                                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate64
                            ) {
                                self.xref(at, instruction.immediate(n), XrefKind::Address);
                            }
                        }
                    }
                }
            }
            if matches!(mnemonic, Mnemonic::Endbr64 | Mnemonic::Endbr32) {
                landing_pad = Some((at, next));
            }
        }
    }

    /// Keeps track of `call next; pop ebx; add ebx, distance` and the same through a helper.
    fn follow_base(
        &self,
        instruction: &iced_x86::Instruction,
        base: &mut Option<(Register, Address)>,
        here: &mut Option<Address>,
    ) {
        use Register::{EAX, EBP, EBX, ECX, EDI, EDX, ESI, ESP};
        const REGISTERS: [Register; 8] = [EAX, ECX, EDX, EBX, ESP, EBP, ESI, EDI];
        let next = instruction.next_ip();
        let pushed = here.take();
        let register = instruction.op0_register();
        match instruction.mnemonic() {
            Mnemonic::Call if instruction.op0_kind() != OpKind::Memory => {
                let target = instruction.near_branch_target();
                if target == next {
                    *here = Some(next);
                } else if let [0x8b, modrm, 0x24, 0xc3, ..] = *self.image.slice(target)
                    && modrm & 0xc7 == 4
                {
                    *base = Some((REGISTERS[usize::from(modrm >> 3)], next));
                } else if base.is_some_and(|b| matches!(b.0, EAX | ECX | EDX)) {
                    *base = None;
                }
            }
            Mnemonic::Pop => {
                if let Some(address) = pushed {
                    *base = Some((register, address));
                }
            }
            Mnemonic::Add
                if instruction.op0_kind() == OpKind::Register
                    && matches!(
                        instruction.op1_kind(),
                        OpKind::Immediate32 | OpKind::Immediate8to32
                    ) =>
            {
                if let Some(base) = base.as_mut().filter(|b| b.0 == register) {
                    let sum = base.1.wrapping_add(instruction.immediate(1));
                    base.1 = sum & 0xffff_ffff;
                }
            }
            Mnemonic::Mov | Mnemonic::Lea | Mnemonic::Xor | Mnemonic::Movzx
                if instruction.op0_kind() == OpKind::Register
                    && base.is_some_and(|b| b.0 == register) =>
            {
                *base = None;
            }
            _ => {}
        }
    }

    /// Code that loads an entry of the table of addresses refers to what the entry points to.
    pub fn through_table(&mut self, at: Address, slot: Address) {
        if self.slots.contains(&slot) {
            return;
        }
        if let Some(target) = self.image.pointer_at(slot).filter(|&target| target != 0) {
            self.xref(at, target, XrefKind::Address);
        }
    }

    fn arm64(&mut self, start: Address, end: Address) {
        let image = self.image;
        let bytes = image.slice(start);
        // Address held by each register, and the instruction that began building it.
        let mut known: [Option<(Address, Address)>; 32] = [None; 32];
        let mut stopped = true;
        // Slot each register was loaded from, and the instruction that began the sequence.
        let mut loaded: [Option<(Address, Address)>; 32] = [None; 32];
        for (n, chunk) in bytes[..bytes.len().min((end - start) as usize)]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let at = start + n as u64 * 4;
            let word = u32::from_le_bytes(*chunk);
            const NOP: u32 = 0xd503_201f;
            if word == 0 || (stopped && word == NOP) || word & 0xffe0_001f == 0xd420_0000 {
                self.pad(at, at + 4);
                stopped = true;
                continue;
            }
            if stopped && self.out.padding.last().is_none_or(|p| p.1 != at) {
                self.out.padding.push((at, at));
            }
            if stopped || image.seeds.contains_key(&at) {
                known = [None; 32];
                loaded = [None; 32];
            }
            self.starts.insert(at);
            stopped = false;

            let (rd, rn) = ((word & 31) as usize, (word >> 5 & 31) as usize);
            let signed =
                |value: u32, bits: u32| i64::from((value << (32 - bits)) as i32 >> (32 - bits));
            let relative = |words: i64| at.wrapping_add_signed(words * 4);
            let mut result = None;
            let mut from_slot = None;
            let mut writes_rd = true;
            if word & 0x7c00_0000 == 0x1400_0000 {
                let target = relative(signed(word & 0x3ff_ffff, 26));
                let is_call = word >> 31 != 0;
                self.xref(
                    at,
                    target,
                    if is_call {
                        XrefKind::Call
                    } else {
                        XrefKind::Jump
                    },
                );
                if !is_call {
                    self.jumps.push((at, target));
                    stopped = true;
                }
                if is_call {
                    // Clobbered by the callee.
                    known[..19].fill(None);
                    loaded[..19].fill(None);
                }
                writes_rd = false;
            } else if word & 0xff00_0000 == 0x5400_0000 || word & 0x7e00_0000 == 0x3400_0000 {
                self.xref(
                    at,
                    relative(signed(word >> 5 & 0x7_ffff, 19)),
                    XrefKind::Jump,
                );
                writes_rd = false;
            } else if word & 0x7e00_0000 == 0x3600_0000 {
                self.xref(at, relative(signed(word >> 5 & 0x3fff, 14)), XrefKind::Jump);
                writes_rd = false;
            } else if word & 0xfe00_0000 == 0xd600_0000 {
                // br, blr, ret and their authenticated forms.
                let is_call = word & 0x0060_0000 == 0x0020_0000;
                if let Some((slot, first)) = loaded[rn]
                    && self.slots.contains(&slot)
                {
                    self.xref(
                        at,
                        slot,
                        if is_call {
                            XrefKind::Call
                        } else {
                            XrefKind::Jump
                        },
                    );
                    if !is_call {
                        let has_pad = first >= start + 4 && previous_is_bti(bytes, first - start);
                        self.slot_jumps
                            .push((if has_pad { first - 4 } else { first }, slot));
                    }
                }
                if is_call {
                    known[..19].fill(None);
                    loaded[..19].fill(None);
                } else {
                    stopped = true;
                }
                writes_rd = false;
            } else if word & 0x9f00_0000 == 0x9000_0000 {
                let pages = signed((word >> 5 & 0x7_ffff) << 2 | (word >> 29 & 3), 21);
                result = Some(((at & !0xfff).wrapping_add_signed(pages << 12), at));
            } else if word & 0x9f00_0000 == 0x1000_0000 {
                let target = at.wrapping_add_signed(signed(
                    (word >> 5 & 0x7_ffff) << 2 | (word >> 29 & 3),
                    21,
                ));
                self.xref(at, target, XrefKind::Address);
                result = Some((target, at));
            } else if word & 0xff80_0000 == 0x9100_0000 {
                let shift = if word >> 22 & 1 == 1 { 12 } else { 0 };
                if let Some((base, first)) = known[rn] {
                    let target = base.wrapping_add(u64::from(word >> 10 & 0xfff) << shift);
                    self.xref(at, target, XrefKind::Address);
                    result = Some((target, first));
                }
            } else if word & 0x3b00_0000 == 0x1900_0000 || word & 0x3b00_0000 == 0x3900_0000 {
                // Load or store with an unsigned scaled offset.
                let is_vector = word >> 26 & 1 == 1;
                let opc = word >> 22 & 3;
                let scale = if is_vector && opc & 2 != 0 {
                    4
                } else {
                    word >> 30
                };
                let is_load = if is_vector { opc & 1 == 1 } else { opc != 0 };
                writes_rd = is_load && !is_vector;
                if let Some((base, first)) = known[rn] {
                    let target = base.wrapping_add(u64::from(word >> 10 & 0xfff) << scale);
                    self.xref(
                        at,
                        target,
                        if is_load {
                            XrefKind::Read
                        } else {
                            XrefKind::Write
                        },
                    );
                    self.width(target, 1 << scale);
                    if is_load && !is_vector {
                        from_slot = Some((target, first));
                    }
                }
            } else if word & 0x3b00_0000 == 0x1800_0000 {
                self.xref(
                    at,
                    relative(signed(word >> 5 & 0x7_ffff, 19)),
                    XrefKind::Read,
                );
                writes_rd = word >> 26 & 1 == 0;
            } else if word & 0x3a00_0000 == 0x2800_0000 {
                // Pairs: a load writes two registers, a store none.
                let is_vector = word >> 26 & 1 == 1;
                let is_load = word >> 22 & 1 == 1;
                let scale = if is_vector {
                    2 + (word >> 30)
                } else {
                    2 + (word >> 31)
                };
                if let Some((base, _)) = known[rn]
                    && word >> 23 & 1 == 0
                {
                    let first = base.wrapping_add_signed(signed(word >> 15 & 0x7f, 7) << scale);
                    let kind = if is_load {
                        XrefKind::Read
                    } else {
                        XrefKind::Write
                    };
                    for target in [first, first + (1 << scale)] {
                        self.xref(at, target, kind);
                        self.width(target, 1 << scale);
                    }
                }
                if is_load && !is_vector {
                    known[(word >> 10 & 31) as usize] = None;
                    loaded[(word >> 10 & 31) as usize] = None;
                } else {
                    writes_rd = false;
                }
                if word >> 23 & 1 == 1 {
                    known[rn] = None; // Base moves along.
                }
            } else if word & 0x3b20_0c00 == 0x3820_0800 || word & 0x3b20_0000 == 0x3800_0000 {
                writes_rd = word >> 22 & 3 != 0 && word >> 26 & 1 == 0;
            }
            if writes_rd && rd != 31 {
                known[rd] = result;
                loaded[rd] = from_slot;
            }
        }
    }
}

fn previous_is_bti(bytes: &[u8], offset: u64) -> bool {
    let at = offset as usize - 4;
    bytes
        .get(at..at + 4)
        .is_some_and(|b| u32::from_le_bytes(b.try_into().unwrap()) & 0xffff_ff3f == 0xd503_241f)
}

fn is_wide_nop(instruction: &iced_x86::Instruction) -> bool {
    use iced_x86::Code;
    matches!(
        instruction.code(),
        Code::Nop_rm16 | Code::Nop_rm32 | Code::Nop_rm64
    ) || (instruction.mnemonic() == Mnemonic::Xchg
        && instruction.op0_register() == instruction.op1_register())
        || (instruction.mnemonic() == Mnemonic::Lea
            && instruction.memory_base() == instruction.op0_register()
            && instruction.memory_displacement64() == 0
            && instruction.memory_index() == Register::None)
}

/// The fixed address an instruction refers to in memory.
fn memory_target(
    instruction: &iced_x86::Instruction,
    base: Option<(Register, Address)>,
) -> Option<Address> {
    if !(0..instruction.op_count()).any(|n| instruction.op_kind(n) == OpKind::Memory) {
        return None;
    }
    if instruction.is_ip_rel_memory_operand() {
        return Some(instruction.ip_rel_memory_address());
    }
    // `table[index*8]` and plain absolute operands.
    let displacement = instruction.memory_displacement64();
    if let Some((_, base)) = base.filter(|base| base.0 == instruction.memory_base()) {
        return Some(base.wrapping_add(displacement) & 0xffff_ffff);
    }
    (instruction.memory_base() == Register::None
        && displacement != 0
        && !matches!(instruction.segment_prefix(), Register::FS | Register::GS))
    .then_some(displacement)
}

fn access(factory: &mut InstructionInfoFactory, instruction: &iced_x86::Instruction) -> XrefKind {
    // The operand counts, not the stack that `push` writes along the way.
    let info = factory.info(instruction);
    let writes = (0..instruction.op_count())
        .filter(|&n| instruction.op_kind(n) == OpKind::Memory)
        .any(|n| {
            matches!(
                info.op_access(n),
                OpAccess::Write
                    | OpAccess::CondWrite
                    | OpAccess::ReadWrite
                    | OpAccess::ReadCondWrite
            )
        });
    if writes {
        XrefKind::Write
    } else {
        XrefKind::Read
    }
}
