//! What registers a machine has, how a debug server sends them and what some of them are for.

use mirage_core::ArchKind;

use crate::{Group, Register};

/// A register in the server's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub bits: u16,
    pub number: usize,
    /// Place in the packet with all registers, or `None` when it has to be asked for.
    pub offset: Option<usize>,
    pub group: Group,
}

/// Registers with a purpose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Roles {
    pub pc: &'static [&'static str],
    pub sp: &'static [&'static str],
    pub fp: &'static [&'static str],
    /// Holds the return address at the start of a function.
    pub link: &'static [&'static str],
}

pub fn roles(arch: ArchKind) -> Roles {
    let (pc, sp, fp, link): (&[_], &[_], &[_], &[_]) = match arch {
        ArchKind::X86_64 => (&["rip"], &["rsp"], &["rbp"], &[]),
        ArchKind::X86 => (&["eip"], &["esp"], &["ebp"], &[]),
        ArchKind::Aarch64 => (&["pc"], &["sp"], &["x29", "fp"], &["x30", "lr"]),
        ArchKind::Arm => (
            &["pc", "r15"],
            &["sp", "r13"],
            &["r7", "r11"],
            &["lr", "r14"],
        ),
        ArchKind::Riscv32 | ArchKind::Riscv64 => {
            (&["pc"], &["sp", "x2"], &["fp", "s0", "x8"], &["ra", "x1"])
        }
        ArchKind::Mips | ArchKind::Mips64 => (
            &["pc"],
            &["sp", "r29"],
            &["fp", "s8", "r30"],
            &["ra", "r31"],
        ),
        ArchKind::PowerPc | ArchKind::PowerPc64 => (&["pc", "nip"], &["r1"], &["r31"], &["lr"]),
        ArchKind::Sparc | ArchKind::Sparc64 => (&["pc"], &["sp", "o6"], &["fp", "i6"], &["o7"]),
        ArchKind::LoongArch32 | ArchKind::LoongArch64 => {
            (&["pc"], &["sp", "r3"], &["fp", "r22"], &["ra", "r1"])
        }
        ArchKind::SuperH => (&["pc"], &["r15"], &["r14"], &["pr"]),
        ArchKind::Xtensa => (&["pc"], &["a1", "ar1"], &["a7"], &["a0", "ar0"]),
        ArchKind::M68k => (&["pc"], &["sp", "a7"], &["fp", "a6"], &[]),
        ArchKind::Avr => (&["PC", "PC2", "pc"], &["SP", "sp"], &["r28"], &[]),
        _ => (&["pc"], &["sp"], &["fp"], &["lr", "ra"]),
    };
    Roles { pc, sp, fp, link }
}

pub fn find<'a>(registers: &'a [Register], names: &[&str]) -> Option<&'a Register> {
    names
        .iter()
        .find_map(|name| registers.iter().find(|r| r.name == *name))
}

pub fn value(registers: &[Register], names: &[&str]) -> Option<u64> {
    find(registers, names).map(|r| r.value as u64)
}

/// Which register a number in unwind tables stands for.
pub fn dwarf_name(arch: ArchKind, number: u16) -> Option<&'static str> {
    const X64: [&str; 17] = [
        "rax", "rdx", "rcx", "rbx", "rsi", "rdi", "rbp", "rsp", "r8", "r9", "r10", "r11", "r12",
        "r13", "r14", "r15", "rip",
    ];
    const X86: [&str; 9] = [
        "eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "eip",
    ];
    const ARM64: [&str; 32] = [
        "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13",
        "x14", "x15", "x16", "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26",
        "x27", "x28", "x29", "x30", "sp",
    ];
    const ARM: [&str; 16] = [
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp",
        "lr", "pc",
    ];
    const RISCV: [&str; 32] = [
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "fp", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ];
    let names: &[&str] = match arch {
        ArchKind::X86_64 => &X64,
        ArchKind::X86 => &X86,
        ArchKind::Aarch64 => &ARM64,
        ArchKind::Arm => &ARM,
        ArchKind::Riscv32 | ArchKind::Riscv64 => &RISCV,
        _ => return None,
    };
    names.get(number as usize).copied()
}

/// The registers of servers that do not describe them, in the order GDB has always used.
pub fn usual_slots(arch: ArchKind, pointer: u8) -> Vec<Slot> {
    let word = u16::from(pointer) * 8;
    let numbered = |prefix: &str, count: usize| {
        (0..count)
            .map(|n| format!("{prefix}{n}"))
            .collect::<Vec<_>>()
    };
    let named = |names: &str| names.split(' ').map(String::from).collect::<Vec<_>>();
    // Names, and their size in bits.
    let mut groups: Vec<(Vec<String>, u16)> = Vec::new();
    match arch {
        ArchKind::X86_64 => {
            groups.push((
                named("rax rbx rcx rdx rsi rdi rbp rsp r8 r9 r10 r11 r12 r13 r14 r15 rip"),
                64,
            ));
            groups.push((named("eflags cs ss ds es fs gs"), 32));
        }
        ArchKind::X86 => groups.push((
            named("eax ecx edx ebx esp ebp esi edi eip eflags cs ss ds es fs gs"),
            32,
        )),
        ArchKind::Aarch64 => {
            groups.push((numbered("x", 31), 64));
            groups.push((named("sp pc"), 64));
            groups.push((named("cpsr"), 32));
        }
        ArchKind::Arm => {
            groups.push((numbered("r", 13), 32));
            groups.push((named("sp lr pc"), 32));
            // Room for floating point registers that no longer exist.
            groups.push((numbered("f", 8), 96));
            groups.push((named("fps cpsr"), 32));
        }
        ArchKind::Riscv32 | ArchKind::Riscv64 => {
            let names = "zero ra sp gp tp t0 t1 t2 fp s1 a0 a1 a2 a3 a4 a5 a6 a7 s2 s3 s4 s5 s6 s7 \
                         s8 s9 s10 s11 t3 t4 t5 t6 pc";
            groups.push((named(names), word));
        }
        ArchKind::Mips | ArchKind::Mips64 => {
            let names = "zero at v0 v1 a0 a1 a2 a3 t0 t1 t2 t3 t4 t5 t6 t7 s0 s1 s2 s3 s4 s5 s6 s7 \
                         t8 t9 k0 k1 gp sp fp ra sr lo hi bad cause pc";
            groups.push((named(names), word));
        }
        ArchKind::PowerPc | ArchKind::PowerPc64 => {
            groups.push((numbered("r", 32), word));
            groups.push((numbered("f", 32), 64));
            groups.push((named("pc msr"), word));
            groups.push((named("cr"), 32));
            groups.push((named("lr ctr"), word));
            groups.push((named("xer"), 32));
        }
        ArchKind::Sparc => {
            for prefix in ["g", "o", "l", "i"] {
                groups.push((numbered(prefix, 8), 32));
            }
            groups.push((numbered("f", 32), 32));
            groups.push((named("y psr wim tbr pc npc fsr csr"), 32));
        }
        ArchKind::M68k => {
            groups.push((numbered("d", 8), 32));
            groups.push((numbered("a", 6), 32));
            groups.push((named("fp sp ps pc"), 32));
        }
        ArchKind::SuperH => {
            groups.push((numbered("r", 16), 32));
            groups.push((named("pc pr gbr vbr mach macl sr"), 32));
        }
        ArchKind::Avr => {
            groups.push((numbered("r", 32), 8));
            groups.push((named("SREG"), 8));
            groups.push((named("SP"), 16));
            groups.push((named("PC"), 32));
        }
        _ => {}
    }
    let mut offset = 0;
    let mut out = Vec::new();
    for (names, bits) in groups {
        for name in names {
            out.push(Slot {
                group: group(&name, bits, None),
                number: out.len(),
                offset: Some(offset),
                name,
                bits,
            });
            offset += bits as usize / 8;
        }
    }
    out
}

fn group(name: &str, bits: u16, declared: Option<&str>) -> Group {
    const SYSTEM: [&str; 32] = [
        "eflags",
        "rflags",
        "cs",
        "ss",
        "ds",
        "es",
        "fs",
        "gs",
        "fs_base",
        "gs_base",
        "k_gs_base",
        "cpsr",
        "sr",
        "bad",
        "cause",
        "msr",
        "cr",
        "xer",
        "ctr",
        "fpscr",
        "psr",
        "xpsr",
        "ps",
        "SREG",
        "status",
        "badvaddr",
        "gbr",
        "vbr",
        "wim",
        "tbr",
        "tpidr",
        "tpidr2",
    ];
    if SYSTEM.contains(&name) {
        return Group::System;
    }
    match declared {
        Some("float" | "vector" | "fpu") => return Group::Vector,
        // LLDB's names for sets of registers.
        Some(text) if text.contains("Floating") || text.contains("Vector") => return Group::Vector,
        Some(text) if text.contains("Exception") => return Group::System,
        // The last two are what QEMU calls registers of coprocessors and of the system.
        Some("system" | "cp_regs" | "csr") => return Group::System,
        _ => {}
    }
    let digits = name.trim_start_matches(char::is_alphabetic);
    let prefix = &name[..name.len() - digits.len()];
    let is_numbered = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let is_vector = is_numbered
        && matches!(
            prefix,
            "f" | "xmm" | "ymm" | "zmm" | "st" | "v" | "d" | "q" | "mm" | "k" | "ft" | "fa" | "fs"
        );
    // Data registers of a 68000 are called `d0` too.
    if bits > 64 || (is_vector && !(prefix == "d" && bits == 32)) {
        return Group::Vector;
    }
    let float_state = [
        "fctrl", "fstat", "ftag", "fiseg", "fioff", "foseg", "fooff", "fop", "mxcsr", "fpsr",
        "fpcr", "fps",
    ];
    match float_state.contains(&name) {
        true => Group::Vector,
        false => Group::General,
    }
}

/// An attribute of an XML element, without its entities.
fn attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = element;
    loop {
        let at = rest.find(name)?;
        let before = rest[..at].chars().next_back();
        let tail = &rest[at + name.len()..];
        rest = tail;
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = tail.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        return value[1..].split_once(quote).map(|(value, _)| value);
    }
}

/// Elements with this name, as the text between `<name` and `>`.
pub fn elements<'a>(xml: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    xml.split('<').filter_map(move |part| {
        let rest = part.strip_prefix(name)?;
        let ends = rest.starts_with(|c: char| c.is_whitespace() || matches!(c, '/' | '>'));
        ends.then(|| rest.split('>').next().unwrap_or(rest))
    })
}

pub fn attributes<'a>(element: &'a str, names: &[&str]) -> Option<Vec<&'a str>> {
    names.iter().map(|name| attribute(element, name)).collect()
}

/// Reads a target description. `include` fetches the documents it is made of.
pub fn described_slots(
    document: &str,
    include: &mut dyn FnMut(&str) -> Option<String>,
) -> Vec<Slot> {
    let mut text = String::new();
    gather(document, include, 0, &mut text);
    let mut out: Vec<Slot> = Vec::new();
    let mut offset = 0;
    let mut next = 0;
    for register in elements(&text, "reg") {
        let Some(name) = attribute(register, "name") else {
            continue;
        };
        let bits = attribute(register, "bitsize").and_then(|b| b.parse().ok());
        let bits: u16 = bits.unwrap_or(32);
        let number = attribute(register, "regnum").and_then(|n| n.parse().ok());
        let number: usize = number.unwrap_or(next);
        next = number + 1;
        // Parts of other registers, such as `eax`, are not sent again.
        let is_part = attribute(register, "value_regnums").is_some();
        let given = attribute(register, "offset").and_then(|o| o.parse().ok());
        out.push(Slot {
            group: match is_part {
                true => Group::Vector,
                false => group(name, bits, attribute(register, "group")),
            },
            name: name.to_string(),
            bits,
            number,
            offset: (!is_part).then_some(given.unwrap_or(offset)),
        });
        if !is_part {
            offset += bits as usize / 8;
        }
    }
    // Registers are sent in the order of their numbers, whatever the order of the text.
    if out.windows(2).any(|pair| pair[0].number > pair[1].number) && !text.contains("offset=") {
        out.sort_by_key(|slot| slot.number);
        let mut offset = 0;
        for slot in out.iter_mut().filter(|slot| slot.offset.is_some()) {
            slot.offset = Some(offset);
            offset += slot.bits as usize / 8;
        }
    }
    out.retain(|slot| slot.offset.is_some());
    out
}

fn gather(
    document: &str,
    include: &mut dyn FnMut(&str) -> Option<String>,
    depth: usize,
    out: &mut String,
) {
    let mut rest = document;
    while let Some(at) = rest.find("<xi:include").filter(|_| depth < 4) {
        out.push_str(&rest[..at]);
        let (element, tail) = rest[at..].split_once('>').unwrap_or((&rest[at..], ""));
        if let Some(inner) = attribute(element, "href").and_then(&mut *include) {
            gather(&inner, include, depth + 1, out);
        }
        rest = tail;
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_target_descriptions() {
        let main = r#"<?xml version="1.0"?><target version="1.0">
            <architecture>arm</architecture><xi:include href="core.xml"/></target>"#;
        let core = r#"<feature name="org.gnu.gdb.arm.core">
            <reg name="r0" bitsize="32"/><reg name="pc" bitsize="32" type="code_ptr" regnum="15"/>
            <reg name="cpsr" bitsize="32" regnum="25"/><reg name="d0" bitsize="64" type="ieee_double"/>
            </feature>"#;
        let slots = described_slots(main, &mut |name| (name == "core.xml").then(|| core.into()));
        let slots: Vec<_> = slots
            .iter()
            .map(|s| (s.name.as_str(), s.number, s.offset, s.group))
            .collect();
        assert_eq!(
            slots,
            [
                ("r0", 0, Some(0), Group::General),
                ("pc", 15, Some(4), Group::General),
                ("cpsr", 25, Some(8), Group::System),
                ("d0", 26, Some(12), Group::Vector),
            ]
        );
    }

    #[test]
    fn knows_the_usual_layouts() {
        let at = |arch, pointer, name: &str| {
            let slots = usual_slots(arch, pointer);
            slots.iter().find(|s| s.name == name).unwrap().offset
        };
        assert_eq!(at(ArchKind::X86_64, 8, "rip"), Some(128));
        assert_eq!(at(ArchKind::Arm, 4, "cpsr"), Some(168 - 4));
        assert_eq!(at(ArchKind::Mips, 4, "pc"), Some(37 * 4));
        assert_eq!(at(ArchKind::PowerPc, 4, "pc"), Some(32 * 4 + 32 * 8));
    }
}
