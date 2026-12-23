use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use mirage_core::{ArchKind, BinaryFormat, BinaryInfo, CoreError, CoreResult, SectionInfo, sha256_hex};
use object::read::macho::{FatArch, MachOFatFile32, MachOFatFile64};
use object::{
    Architecture, ExportTarget, File, NameOrOrdinal, Object, ObjectSection, ObjectSegment,
    ObjectSymbol, SectionKind, SymbolKind,
};

pub struct ParsedObjectMetadata {
    pub info: BinaryInfo,
    pub image_bytes: Vec<u8>,
    pub code_ranges: Vec<Range<u64>>,
    pub object_symbols: BTreeMap<u64, String>,
    pub export_functions: Vec<(u64, String)>,
}

pub fn parse_binary(path: &Path) -> CoreResult<ParsedObjectMetadata> {
    let raw_bytes = std::fs::read(path)?;
    let binary_hash = sha256_hex(&raw_bytes);
    let image_bytes = extract_thin_image(&raw_bytes).unwrap_or(raw_bytes);

    let file = File::parse(&image_bytes[..]).map_err(|err| {
        CoreError::LoadFailed(format!(
            "object failed to parse '{}': {err}",
            path.display()
        ))
    })?;

    let format = map_format(&file);
    let arch = map_arch(file.architecture());
    let mut image_base = file.relative_address_base();
    let mut entry_point = Some(file.entry()).filter(|&entry| entry != 0);

    let mut sections = Vec::new();
    let mut code_ranges = Vec::new();
    for section in file.sections() {
        let kind = section.kind();
        let addr = section.address();
        let size = section.size();
        let is_executable = kind == SectionKind::Text;
        let is_readable = matches!(
            kind,
            SectionKind::Text
                | SectionKind::Data
                | SectionKind::ReadOnlyData
                | SectionKind::ReadOnlyDataWithRel
                | SectionKind::ReadOnlyString
                | SectionKind::UninitializedData
                | SectionKind::Tls
                | SectionKind::UninitializedTls
        );
        let is_writable = matches!(
            kind,
            SectionKind::Data
                | SectionKind::UninitializedData
                | SectionKind::Tls
                | SectionKind::UninitializedTls
        );
        if is_executable && size > 0 {
            code_ranges.push(addr..addr.saturating_add(size));
        }
        sections.push(SectionInfo {
            name: section.name().unwrap_or("<unnamed>").to_string(),
            address: addr,
            size,
            is_executable,
            is_readable,
            is_writable,
        });
    }

    // `object::File::entry()` returns Mach-O `LC_MAIN`'s raw `entryoff` (file offset)
    // and `relative_address_base()` returns 0; resolve both against `__TEXT` / segments.
    if matches!(format, BinaryFormat::MachO32 | BinaryFormat::MachO64) {
        if image_base == 0
            && let Some(text_seg) = file
                .segments()
                .find(|seg| seg.name().ok().flatten() == Some("__TEXT"))
        {
            image_base = text_seg.address();
        }
        if let Some(ep) = entry_point
            && !code_ranges.iter().any(|range| range.contains(&ep))
        {
            let resolved = file.segments().find_map(|seg| {
                let (off, size) = seg.file_range();
                if ep >= off && ep < off.saturating_add(size) {
                    let candidate = seg.address().saturating_add(ep - off);
                    code_ranges
                        .iter()
                        .any(|range| range.contains(&candidate))
                        .then_some(candidate)
                } else {
                    None
                }
            });
            if let Some(addr) = resolved {
                entry_point = Some(addr);
            }
        }
    }

    let has_defined_text_symbols = file
        .symbols()
        .any(|sym| sym.kind() == SymbolKind::Text && sym.is_definition());
    let is_stripped = !has_defined_text_symbols;

    let mut object_symbols = BTreeMap::new();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        if sym.kind() == SymbolKind::Text && sym.is_definition() && sym.address() != 0 {
            if let Ok(name) = sym.name()
                && !name.is_empty()
            {
                object_symbols
                    .entry(sym.address())
                    .or_insert_with(|| name.to_string());
            }
        }
    }

    let mut export_functions = Vec::new();
    if let Ok(exports) = file.exports() {
        for export in exports.flatten() {
            let ExportTarget::Address { address } = export.target() else {
                continue;
            };
            if address == 0 {
                continue;
            }
            let name = match export.name() {
                NameOrOrdinal::Name(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                NameOrOrdinal::Ordinal(ord) => format!("ordinal_{ord}"),
            };
            if !name.is_empty() {
                object_symbols
                    .entry(address)
                    .or_insert_with(|| name.clone());
                export_functions.push((address, name));
            }
        }
    }

    let info = BinaryInfo {
        path: path.to_string_lossy().into_owned(),
        binary_hash,
        format,
        arch,
        language_id: String::new(),
        image_base,
        entry_point,
        is_stripped,
        sections,
    };

    Ok(ParsedObjectMetadata {
        info,
        image_bytes,
        code_ranges,
        object_symbols,
        export_functions,
    })
}

fn extract_thin_image(bytes: &[u8]) -> Option<Vec<u8>> {
    if let Ok(fat) = MachOFatFile32::parse(bytes) {
        return pick_fat_slice(fat.arches(), bytes);
    }
    if let Ok(fat) = MachOFatFile64::parse(bytes) {
        return pick_fat_slice(fat.arches(), bytes);
    }
    None
}

fn pick_fat_slice<F: FatArch>(arches: &[F], bytes: &[u8]) -> Option<Vec<u8>> {
    let preferred = if cfg!(target_arch = "aarch64") {
        Architecture::Aarch64
    } else if cfg!(target_arch = "x86_64") {
        Architecture::X86_64
    } else {
        Architecture::Unknown
    };
    let chosen = arches
        .iter()
        .find(|arch| arch.architecture() == preferred)
        .or_else(|| arches.first())?;
    chosen.data(bytes).ok().map(|slice| slice.to_vec())
}

fn map_format(file: &File<'_>) -> BinaryFormat {
    match file {
        File::Elf32(_) => BinaryFormat::Elf32,
        File::Elf64(_) => BinaryFormat::Elf64,
        File::Pe32(_) => BinaryFormat::Pe32,
        File::Pe64(_) => BinaryFormat::Pe64,
        File::MachO32(_) => BinaryFormat::MachO32,
        File::MachO64(_) => BinaryFormat::MachO64,
        _ => BinaryFormat::Unknown,
    }
}

fn map_arch(arch: Architecture) -> ArchKind {
    match arch {
        Architecture::I386 => ArchKind::X86,
        Architecture::X86_64 | Architecture::X86_64_X32 => ArchKind::X86_64,
        Architecture::Arm => ArchKind::Arm,
        Architecture::Aarch64 | Architecture::Aarch64_Ilp32 => ArchKind::Aarch64,
        Architecture::Mips | Architecture::Mips64 | Architecture::Mips64_N32 => ArchKind::Mips,
        Architecture::PowerPc | Architecture::PowerPc64 => ArchKind::PowerPc,
        Architecture::Riscv32 => ArchKind::Riscv32,
        Architecture::Riscv64 => ArchKind::Riscv64,
        _ => ArchKind::Unknown,
    }
}
