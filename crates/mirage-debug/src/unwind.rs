//! Finds out who called the function that a program stands in.

use std::ops::Range;
use std::path::Path;

use gimli::{
    BaseAddresses, CfaRule, DebugFrame, EhFrame, EndianRcSlice, RegisterRule, RunTimeEndian,
    UnwindContext, UnwindSection,
};
use mirage_core::ArchKind;
use object::{Object, ObjectSection};

use crate::machine::{self, Roles};
use crate::session::Code;
use crate::{Frame, Register};

const DEEPEST: usize = 128;
/// How much of the stack to search when nothing describes it.
const SEARCHED: usize = 16 << 10;

type Slice = EndianRcSlice<RunTimeEndian>;

/// What a program's file says about its stack frames.
pub struct Unwinder {
    arch: ArchKind,
    big_endian: bool,
    pointer: usize,
    roles: Roles,
    /// Nobody calls the first function of a program.
    entry: Option<u64>,
    eh_frame: Option<EhFrame<Slice>>,
    debug_frame: Option<DebugFrame<Slice>>,
    bases: BaseAddresses,
    windows: Option<WindowsTable>,
}

/// Memory of the program that stands still.
pub type Read<'a> = &'a mut dyn FnMut(u64, usize) -> Vec<u8>;

/// The registers of one frame, as far as they are known.
#[derive(Clone)]
struct State {
    values: Vec<(String, Option<u64>)>,
}

impl State {
    fn get(&self, names: &[&str]) -> Option<u64> {
        names.iter().find_map(|name| {
            let found = self.values.iter().find(|(known, _)| known == name)?;
            found.1
        })
    }

    fn set(&mut self, name: &str, value: Option<u64>) {
        match self.values.iter_mut().find(|(known, _)| known == name) {
            Some(slot) => slot.1 = value,
            None => self.values.push((name.into(), value)),
        }
    }
}

impl Unwinder {
    pub fn new(path: &Path, arch: ArchKind, big_endian: bool, pointer: u8) -> Self {
        let mut this = Self {
            arch,
            big_endian,
            pointer: usize::from(pointer).max(1),
            roles: machine::roles(arch),
            entry: None,
            eh_frame: None,
            debug_frame: None,
            bases: BaseAddresses::default(),
            windows: None,
        };
        let bytes = std::fs::read(path).unwrap_or_default();
        let Ok(file) = object::File::parse(&*bytes) else {
            return this;
        };
        this.entry = Some(this.clean(file.entry())).filter(|&entry| entry != 0);
        let endian = match big_endian {
            true => RunTimeEndian::Big,
            false => RunTimeEndian::Little,
        };
        let read = |names: [&str; 2]| {
            let section = names.iter().find_map(|name| file.section_by_name(name))?;
            let data = section.uncompressed_data().ok()?;
            let slice = EndianRcSlice::new(data.into_owned().into(), endian);
            Some((slice, section.address()))
        };
        if let Some((slice, address)) = read([".eh_frame", "__eh_frame"]) {
            let mut frame = EhFrame::from(slice);
            frame.set_address_size(pointer);
            this.eh_frame = Some(frame);
            this.bases = this.bases.set_eh_frame(address);
        }
        if let Some((slice, _)) = read([".debug_frame", "__debug_frame"]) {
            let mut frame = DebugFrame::from(slice);
            frame.set_address_size(pointer);
            this.debug_frame = Some(frame);
        }
        for (names, set) in [
            (
                [".text", "__text"],
                BaseAddresses::set_text as fn(BaseAddresses, u64) -> _,
            ),
            ([".got", "__got"], BaseAddresses::set_got),
        ] {
            if let Some((_, address)) = read(names) {
                this.bases = set(this.bases, address);
            }
        }
        this.windows = (arch == ArchKind::X86_64)
            .then(|| WindowsTable::read(&file))
            .flatten();
        this
    }

    pub fn is_arm(&self) -> bool {
        self.arch == ArchKind::Arm
    }

    fn number(&self, bytes: &[u8]) -> Option<u64> {
        let bytes = bytes.get(..self.pointer)?;
        let add = |sum: u64, byte: &u8| sum << 8 | u64::from(*byte);
        Some(match self.big_endian {
            true => bytes.iter().fold(0, add),
            false => bytes.iter().rev().fold(0, add),
        })
    }

    fn word(&self, read: Read<'_>, address: u64) -> Option<u64> {
        self.number(&read(address, self.pointer))
    }

    /// Return addresses of ARM code tell the instruction set, and those of Apple are signed.
    fn clean(&self, address: u64) -> u64 {
        match self.arch {
            ArchKind::Arm => address & !1,
            ArchKind::Aarch64 => address & 0x0000_ffff_ffff_ffff,
            _ => address,
        }
    }

    pub fn frames(
        &self,
        registers: &[Register],
        slide: u64,
        code: &dyn Code,
        read: Read<'_>,
    ) -> Vec<Frame> {
        let roles = &self.roles;
        let mut state = State {
            values: registers
                .iter()
                .filter(|r| usize::from(r.bits) <= self.pointer * 8)
                .map(|r| (r.name.clone(), Some(r.value as u64)))
                .collect(),
        };
        let (Some(pc), Some(sp)) = (state.get(roles.pc), state.get(roles.sp)) else {
            return Vec::new();
        };
        let pc = self.clean(pc);
        let mut frames = vec![Frame {
            pc,
            sp,
            is_guess: false,
        }];
        let (mut pc, mut sp) = (pc, sp);
        while frames.len() < DEEPEST {
            let is_first = frames.len() == 1;
            let Some((caller, is_guess)) =
                self.caller(&mut state, pc, sp, slide, is_first, code, read)
            else {
                break;
            };
            let next_sp = state.get(roles.sp).unwrap_or(sp);
            let goes_up = next_sp > sp || (is_first && next_sp == sp);
            if caller == 0 || !goes_up {
                break;
            }
            (pc, sp) = (caller, next_sp);
            frames.push(Frame { pc, sp, is_guess });
            if is_guess && frames.iter().filter(|f| f.is_guess).count() > 40 {
                break;
            }
        }
        frames
    }

    /// Turns the state of a function into the one of its caller.
    #[allow(clippy::too_many_arguments)]
    fn caller(
        &self,
        state: &mut State,
        pc: u64,
        sp: u64,
        slide: u64,
        is_first: bool,
        code: &dyn Code,
        read: Read<'_>,
    ) -> Option<(u64, bool)> {
        let roles = &self.roles;
        let place = pc.wrapping_sub(slide);
        // A call may be the last instruction of its function.
        let inside = if is_first {
            place
        } else {
            place.wrapping_sub(1)
        };
        if self.entry.is_some() && code.function_start(inside) == self.entry {
            return None;
        }
        if let Some(caller) = self.described(state, inside, read) {
            return Some((self.clean(caller), false));
        }
        if let Some(table) = &self.windows
            && code.contains(place)
        {
            return table
                .caller(state, inside, sp, self, read)
                .map(|caller| (caller, false));
        }
        let is_code = |address: u64| code.is_return(self.clean(address).wrapping_sub(slide));
        let pointer = self.pointer as u64;
        // Nothing has been saved yet at the start of a function, or in a function that calls none.
        let starts = is_first && code.function_start(place) == Some(place);
        if is_first && roles.link.is_empty() && (starts || !code.contains(place)) {
            let back = self.word(read, sp)?;
            if starts || is_code(back) {
                state.set(roles.sp[0], Some(sp + pointer));
                return Some((back, false));
            }
        }
        let link = state.get(roles.link).filter(|_| is_first);
        if let Some(link) = link.filter(|_| starts || !code.contains(place)) {
            state.set(roles.link[0], None);
            return Some((self.clean(link), false));
        }
        let prologue = self.prologue(inside, slide, code, &mut *read);
        if is_first && let Prologue::Pushed = prologue {
            state.set(roles.fp[0], self.word(&mut *read, sp));
            state.set(roles.sp[0], Some(sp + 2 * pointer));
            return Some((self.word(read, sp + pointer)?, false));
        }
        // Without a frame of its own, the frame pointer is still the one of a caller.
        let is_borrowed = matches!(prologue, Prologue::None);
        if let Some(fp) = state
            .get(roles.fp)
            .filter(|_| !is_borrowed)
            .filter(|&fp| fp >= sp && fp.wrapping_sub(sp) < 8 << 20 && fp % pointer == 0)
        {
            // RISC-V keeps both words below the frame pointer.
            let at = match self.arch {
                ArchKind::Riscv32 | ArchKind::Riscv64 | ArchKind::LoongArch64 => {
                    fp.wrapping_sub(2 * pointer)
                }
                _ => fp,
            };
            let saved = read(at, self.pointer * 2);
            let next = self.number(&saved);
            let back = saved.get(self.pointer..).and_then(|rest| self.number(rest));
            if let (Some(next), Some(back)) = (next, back)
                && (is_code(back) || (back != 0 && next > fp && !code.contains(place)))
            {
                state.set(roles.fp[0], Some(next));
                state.set(roles.sp[0], Some(at + 2 * pointer));
                state.set(roles.link.first().unwrap_or(&""), None);
                return Some((self.clean(back), false));
            }
        }
        // A function without a frame still has its return address in the register.
        if let Some(link) = link.filter(|&link| {
            let caller = self.clean(link).wrapping_sub(slide);
            is_code(link) && code.function_start(caller) != code.function_start(place)
        }) {
            state.set(roles.link[0], None);
            return Some((self.clean(link), true));
        }
        let stack = read(sp, SEARCHED);
        let mut words = stack.chunks_exact(self.pointer).enumerate();
        words.find_map(|(n, bytes)| {
            let back = self.number(bytes).filter(|&word| is_code(word))?;
            state.set(roles.sp[0], Some(sp + (n as u64 + 1) * pointer));
            if !is_borrowed {
                state.set(roles.fp[0], None);
            }
            Some((self.clean(back), true))
        })
    }

    /// Reads how a function starts, to know whom the frame pointer belongs to.
    fn prologue(&self, place: u64, slide: u64, code: &dyn Code, read: Read<'_>) -> Prologue {
        let is_x86 = matches!(self.arch, ArchKind::X86 | ArchKind::X86_64);
        let Some(start) = code.function_start(place).filter(|_| is_x86) else {
            return Prologue::Unknown;
        };
        let bytes = read(start.wrapping_add(slide), 16);
        prologue(&bytes, place - start)
    }

    /// Goes by the tables that compilers leave for exceptions and debuggers.
    fn described(&self, state: &mut State, place: u64, read: Read<'_>) -> Option<u64> {
        let first = self.eh_frame.as_ref();
        let first = first.and_then(|frame| self.follow(frame, state, place, &mut *read));
        first.or_else(|| self.follow(self.debug_frame.as_ref()?, state, place, read))
    }

    fn follow<S: UnwindSection<Slice>>(
        &self,
        section: &S,
        state: &mut State,
        place: u64,
        read: Read<'_>,
    ) -> Option<u64>
    where
        S::Offset: gimli::UnwindOffset<usize>,
    {
        let entry = section
            .fde_for_address(&self.bases, place, S::cie_from_offset)
            .ok()?;
        let mut context = UnwindContext::new();
        let row = entry
            .unwind_info_for_address(section, &self.bases, &mut context, place)
            .ok()?;
        let of = |number: gimli::Register| machine::dwarf_name(self.arch, number.0);
        let CfaRule::RegisterAndOffset { register, offset } = row.cfa() else {
            return None;
        };
        let frame = state.get(&[of(*register)?])?.wrapping_add_signed(*offset);
        let before = state.clone();
        let mut back = None;
        let link = entry.cie().return_address_register();
        for (register, rule) in row.registers() {
            let value = match rule {
                RegisterRule::Offset(offset) => {
                    self.word(&mut *read, frame.wrapping_add_signed(*offset))
                }
                RegisterRule::ValOffset(offset) => Some(frame.wrapping_add_signed(*offset)),
                RegisterRule::Register(other) => of(*other).and_then(|name| before.get(&[name])),
                RegisterRule::SameValue => continue,
                _ => None,
            };
            if *register == link {
                back = value;
            }
            if let Some(name) = of(*register) {
                state.set(name, value);
            }
        }
        // Functions that call nothing leave it in its register.
        let back = back.or_else(|| before.get(&[of(link)?]));
        state.set(self.roles.sp[0], Some(frame));
        back
    }
}

#[derive(Debug, PartialEq)]
enum Prologue {
    Unknown,
    /// The function leaves the frame pointer alone.
    None,
    /// The old frame pointer is on the stack, the new one is not set.
    Pushed,
    Done,
}

/// What the first bytes of an x86 function have done once it has come as far as `reached`.
fn prologue(bytes: &[u8], reached: u64) -> Prologue {
    if bytes.is_empty() {
        return Prologue::Unknown;
    }
    let marks: [&[u8]; 3] = [
        &[0xf3, 0x0f, 0x1e, 0xfa],
        &[0xf3, 0x0f, 0x1e, 0xfb],
        &[0x8b, 0xff],
    ];
    let skipped = marks.iter().find(|mark| bytes.starts_with(mark));
    let push = skipped.map_or(0, |mark| mark.len());
    let moves: [&[u8]; 4] = [
        &[0x55, 0x89, 0xe5],
        &[0x55, 0x8b, 0xec],
        &[0x55, 0x48, 0x89, 0xe5],
        &[0x55, 0x48, 0x8b, 0xec],
    ];
    let Some(frame) = moves.iter().find(|frame| bytes[push..].starts_with(frame)) else {
        return Prologue::None;
    };
    match reached as usize {
        at if at <= push => Prologue::None,
        at if at < push + frame.len() => Prologue::Pushed,
        _ => Prologue::Done,
    }
}

/// The table of functions in 64-bit Windows programs, and how each sets up its stack.
struct WindowsTable {
    base: u64,
    functions: Vec<[u32; 3]>,
    sections: Vec<(Range<u32>, Vec<u8>)>,
}

impl WindowsTable {
    fn read(file: &object::File<'_>) -> Option<Self> {
        let object::File::Pe64(_) = file else {
            return None;
        };
        let base = file.relative_address_base();
        let table = file.section_by_name(".pdata")?;
        let word = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let functions = table
            .data()
            .ok()?
            .as_chunks::<12>()
            .0
            .iter()
            .map(|entry| [word(entry), word(&entry[4..]), word(&entry[8..])])
            .take_while(|entry| entry[0] != 0)
            .collect();
        let sections = file.sections().filter_map(|section| {
            let start = section.address().checked_sub(base)? as u32;
            let data = section.data().ok()?.to_vec();
            Some((start..start + data.len() as u32, data))
        });
        Some(Self {
            base,
            functions,
            sections: sections.collect(),
        })
    }

    fn bytes(&self, at: u32, len: usize) -> Option<&[u8]> {
        let (range, data) = self
            .sections
            .iter()
            .find(|(range, _)| range.contains(&at))?;
        let start = (at - range.start) as usize;
        data.get(start..start + len)
    }

    fn caller(
        &self,
        state: &mut State,
        place: u64,
        sp: u64,
        unwinder: &Unwinder,
        read: Read<'_>,
    ) -> Option<u64> {
        const REGISTERS: [&str; 16] = [
            "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11",
            "r12", "r13", "r14", "r15",
        ];
        let at = u32::try_from(place.checked_sub(self.base)?).ok()?;
        let next = self.functions.partition_point(|entry| entry[0] <= at);
        let entry = next.checked_sub(1).map(|n| self.functions[n]);
        let mut sp = sp;
        // Functions that are not listed do not touch the stack.
        let mut entry = entry.filter(|entry| at < entry[1]);
        let mut done = entry.map_or(0, |entry| at - entry[0]);
        let mut depth = 0;
        while let Some([_, _, info]) = entry.take().filter(|_| depth < 8) {
            depth += 1;
            let head = self.bytes(info, 4)?;
            let (is_chained, count) = (head[0] >> 3 & 4 != 0, usize::from(head[2]));
            let (frame, frame_offset) = (head[3] & 15, u64::from(head[3] >> 4) * 16);
            let codes = self.bytes(info + 4, count.div_ceil(2) * 4 + 12);
            let codes = codes.or_else(|| self.bytes(info + 4, count * 2))?;
            let half = |n: usize| {
                let bytes = codes.get(n * 2..n * 2 + 2)?;
                Some(u64::from(u16::from_le_bytes([bytes[0], bytes[1]])))
            };
            let wide = |n: usize| Some(half(n)? | half(n + 1)? << 16);
            // With a frame register the stack pointer may have moved on, and the register has not.
            let mut n = 0;
            while n < count && frame != 0 {
                let (when, code) = (u32::from(codes[n * 2]), codes[n * 2 + 1]);
                if code & 15 == 3 && done >= when {
                    sp = state.get(&[REGISTERS[usize::from(frame)]])? - frame_offset;
                }
                n += match (code & 15, code >> 4) {
                    (1, 0) | (4 | 8, _) => 2,
                    (1, _) | (5 | 9, _) => 3,
                    _ => 1,
                };
            }
            let mut n = 0;
            while n < count {
                let (when, code) = (u32::from(codes[n * 2]), codes[n * 2 + 1]);
                let (operation, detail) = (code & 15, code >> 4);
                // Later instructions of the prologue have not run yet.
                let has_run = done >= when;
                let mut used = 1;
                match operation {
                    0 => {
                        if has_run {
                            let saved = unwinder.word(&mut *read, sp);
                            state.set(REGISTERS[usize::from(detail)], saved);
                            sp += 8;
                        }
                    }
                    1 => {
                        let size = match detail {
                            0 => half(n + 1)? * 8,
                            _ => wide(n + 1)?,
                        };
                        used = if detail == 0 { 2 } else { 3 };
                        sp += if has_run { size } else { 0 };
                    }
                    2 => {
                        sp += if has_run {
                            u64::from(detail) * 8 + 8
                        } else {
                            0
                        }
                    }
                    4 | 5 => {
                        let offset = match operation {
                            4 => half(n + 1)? * 8,
                            _ => wide(n + 1)?,
                        };
                        used = if operation == 4 { 2 } else { 3 };
                        if has_run {
                            // Relative to the stack pointer after the prologue, which is here.
                            let saved = unwinder.word(&mut *read, sp + offset);
                            state.set(REGISTERS[usize::from(detail)], saved);
                        }
                    }
                    8 => used = 2,
                    9 => used = 3,
                    // The system called this function with its own frame.
                    10 => sp += if detail == 0 { 0 } else { 8 },
                    _ => {}
                }
                n += used;
            }
            if is_chained {
                let at = count.div_ceil(2) * 2;
                entry = Some([wide(at)? as u32, wide(at + 2)? as u32, wide(at + 4)? as u32]);
                done = u32::MAX;
            }
        }
        let back = unwinder.word(read, sp)?;
        state.set("rsp", Some(sp + 8));
        Some(back)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_whose_frame_pointer_it_is() {
        let framed = [0x55, 0x89, 0xe5, 0x56];
        let reached = [0, 1, 3].map(|at| prologue(&framed, at));
        assert_eq!(reached, [Prologue::None, Prologue::Pushed, Prologue::Done]);
        let marked = [0xf3, 0x0f, 0x1e, 0xfa, 0x55, 0x48, 0x89, 0xe5];
        let reached = [4, 5, 8].map(|at| prologue(&marked, at));
        assert_eq!(reached, [Prologue::None, Prologue::Pushed, Prologue::Done]);
        assert_eq!(prologue(&[0x83, 0xec, 0x1c], 9), Prologue::None);
        assert_eq!(prologue(&[], 9), Prologue::Unknown);
    }
}
