//! Which of the decompiler's processors a file is for, and the list of all of them.

use std::sync::OnceLock;

use ghidra_decompiler::sleigh_arch::LanguageRegistry;
use mirage_core::{ArchKind, ProcessorInfo};
use object::{Architecture, File, Object};

/// The processor and compiler the decompiler should assume, such as `ARM:LE:32:v8:default`.
pub fn language(file: &File<'_>, bytes: &[u8]) -> Option<String> {
    let little = file.is_little_endian();
    let order = if little { "LE" } else { "BE" };
    let is_windows = matches!(file, File::Pe32(_) | File::Pe64(_) | File::Coff(_));
    let is_macho = matches!(file, File::MachO32(_) | File::MachO64(_));
    let compiler = if is_windows { "windows" } else { "default" };
    let x86 = if is_windows { "windows" } else { "gcc" };
    Some(match file.architecture() {
        Architecture::X86_64 => format!("x86:LE:64:default:{x86}"),
        Architecture::X86_64_X32 => "x86:LE:64:compat32:gcc".into(),
        Architecture::I386 => format!("x86:LE:32:default:{x86}"),
        Architecture::Aarch64 if is_macho => "AARCH64:LE:64:AppleSilicon:default".into(),
        Architecture::Aarch64 => format!("AARCH64:{order}:64:v8A:{compiler}"),
        Architecture::Aarch64_Ilp32 => format!("AARCH64:{order}:32:ilp32:default"),
        Architecture::Arm => format!("ARM:{order}:32:v8:{compiler}"),
        Architecture::Mips => format!("MIPS:{order}:32:default:default"),
        Architecture::Mips64 => format!("MIPS:{order}:64:default:default"),
        Architecture::Mips64_N32 => format!("MIPS:{order}:64:64-32addr:n32"),
        Architecture::PowerPc => format!("PowerPC:{order}:32:default:default"),
        Architecture::PowerPc64 => format!("PowerPC:{order}:64:A2ALT:default"),
        Architecture::Riscv32 => "RISCV:LE:32:default:gcc".into(),
        Architecture::Riscv64 => "RISCV:LE:64:default:gcc".into(),
        Architecture::Sparc | Architecture::Sparc32Plus => "sparc:BE:32:default:default".into(),
        Architecture::Sparc64 => "sparc:BE:64:default:default".into(),
        Architecture::LoongArch32 => "Loongarch:LE:32:ilp32d:default".into(),
        Architecture::LoongArch64 => "Loongarch:LE:64:lp64d:default".into(),
        Architecture::M68k => "68000:BE:32:default:default".into(),
        Architecture::SuperH => format!("SuperH4:{order}:32:default:default"),
        Architecture::Xtensa => format!("Xtensa:{order}:32:default:default"),
        Architecture::Hexagon => "Hexagon:LE:32:default:default".into(),
        Architecture::TriCore => "tricore:LE:32:default:default".into(),
        Architecture::Hppa => "pa-risc:BE:32:default:default".into(),
        Architecture::Avr => "avr8:LE:16:extended:gcc".into(),
        Architecture::Msp430 => "TI_MSP430:LE:16:default:default".into(),
        Architecture::Bpf => format!("eBPF:{order}:64:default:default"),
        // Machines that the file parser has no name for.
        _ => match machine(file, bytes)? {
            87 | 0x9080 => "V850:LE:32:default:default".into(),
            167 => format!("NDS32:{order}:32:default:default"),
            185 => "avr32:BE:32:default:default".into(),
            _ => return None,
        },
    })
}

/// `e_machine` of an ELF file.
fn machine(file: &File<'_>, bytes: &[u8]) -> Option<u16> {
    let field = *bytes.get(18..)?.first_chunk::<2>()?;
    matches!(file, File::Elf32(_) | File::Elf64(_)).then(|| {
        if file.is_little_endian() {
            u16::from_le_bytes(field)
        } else {
            u16::from_be_bytes(field)
        }
    })
}

/// What a language identifier is called in the interface.
pub fn arch(language: &str) -> ArchKind {
    let mut parts = language.split(':');
    let (name, _, size) = (parts.next(), parts.next(), parts.next());
    let wide = size == Some("64");
    let pick = |narrow, large| if wide { large } else { narrow };
    match name.unwrap_or("") {
        "x86" => pick(ArchKind::X86, ArchKind::X86_64),
        "ARM" => ArchKind::Arm,
        "AARCH64" => ArchKind::Aarch64,
        "MIPS" => pick(ArchKind::Mips, ArchKind::Mips64),
        "PowerPC" => pick(ArchKind::PowerPc, ArchKind::PowerPc64),
        "RISCV" => pick(ArchKind::Riscv32, ArchKind::Riscv64),
        "sparc" => pick(ArchKind::Sparc, ArchKind::Sparc64),
        "Loongarch" => pick(ArchKind::LoongArch32, ArchKind::LoongArch64),
        "68000" => ArchKind::M68k,
        "SuperH" | "SuperH4" => ArchKind::SuperH,
        "Xtensa" => ArchKind::Xtensa,
        "Hexagon" => ArchKind::Hexagon,
        "tricore" => ArchKind::TriCore,
        "pa-risc" => ArchKind::PaRisc,
        "avr8" => ArchKind::Avr,
        "TI_MSP430" | "TI_MSP430X" => ArchKind::Msp430,
        "BPF" | "eBPF" => ArchKind::Bpf,
        _ => ArchKind::Other,
    }
}

/// Every processor that a file without a header can be read as.
pub fn all() -> &'static [ProcessorInfo] {
    static ALL: OnceLock<Vec<ProcessorInfo>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out: Vec<ProcessorInfo> = LanguageRegistry::embedded()
            .get_descriptions()
            .iter()
            .filter(|l| {
                let skipped = ["Toy", "DATA", "Dalvik", "JVM"];
                !l.is_deprecated() && !skipped.contains(&l.get_processor())
            })
            .filter_map(|l| {
                let compiler = l.get_compilers().first()?;
                Some(ProcessorInfo {
                    id: format!("{}:{}", l.get_id(), compiler.get_id()),
                    description: l.get_description().to_string(),
                    bits: l.get_size() as u8,
                    big_endian: l.is_big_endian(),
                })
            })
            .collect();
        out.sort_by_key(|p| p.description.to_lowercase());
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_processors() {
        let all = all();
        assert!(all.len() > 120, "{}", all.len());
        for id in ["ARM:LE:32:Cortex:default", "z80:LE:16:default:default"] {
            assert!(all.iter().any(|p| p.id == id), "{id}");
        }
        assert_eq!(arch("MIPS:BE:64:default:default"), ArchKind::Mips64);
    }
}
