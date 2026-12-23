//! Everything the object file itself says about a program: sections, symbols, imports, exports,
//! function tables and relocated pointers.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use mirage_core::{
    Address, ArchKind, BinaryFormat, BinaryInfo, CoreError, CoreResult, DataModel, ExportInfo,
    FunctionOrigin, ImportInfo, SectionInfo, sha256_hex,
};
use object::read::macho::{
    FatArch, LoadCommandVariant, MachHeader, MachOFatFile32, MachOFatFile64, MachOFile, Nlist,
    Section as _,
};
use object::read::pe::{ImageNtHeaders, ImageThunkData as _, Import, PeFile};
use object::{
    Architecture, Endianness, ExportTarget, File, NameOrOrdinal, Object, ObjectSection,
    ObjectSegment, ObjectSymbol, ObjectSymbolTable, RelocationTarget, SectionKind, SymbolKind,
};

use crate::demangle::readable;

/// A function start known before looking at any code.
#[derive(Clone, Debug)]
pub struct Seed {
    pub name: Option<String>,
    pub symbol: Option<String>,
    pub size: Option<u64>,
    pub origin: FunctionOrigin,
}

/// Bytes mapped at an address. Zero-filled memory has no bytes.
#[derive(Clone, Debug)]
pub struct Mapping {
    pub address: Range<Address>,
    pub file: Range<usize>,
}

pub struct Image {
    pub info: BinaryInfo,
    /// The file, or the preferred slice of a universal binary.
    pub bytes: Vec<u8>,
    pub mappings: Vec<Mapping>,
    pub code: Vec<Range<Address>>,
    pub seeds: BTreeMap<Address, Seed>,
    pub data: BTreeMap<Address, (String, u64)>,
    pub imports: Vec<ImportInfo>,
    pub exports: Vec<ExportInfo>,
    /// Pointers stored in data, decoded from relocations or fixups.
    pub pointers: Vec<(Address, Address)>,
    pub build_id: Option<Vec<u8>>,
}

impl Image {
    /// A placeholder that maps nothing.
    pub fn empty(info: BinaryInfo) -> Self {
        Self {
            info,
            bytes: Vec::new(),
            mappings: Vec::new(),
            code: Vec::new(),
            seeds: BTreeMap::new(),
            data: BTreeMap::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            pointers: Vec::new(),
            build_id: None,
        }
    }

    pub fn load(path: &Path) -> CoreResult<Self> {
        let raw = std::fs::read(path)?;
        let binary_hash = sha256_hex(&raw);
        let native = if cfg!(target_arch = "aarch64") {
            ArchKind::Aarch64
        } else {
            ArchKind::X86_64
        };
        let bytes = matching_slice(&raw, native).unwrap_or(raw);
        let mut image = {
            let file = File::parse(&bytes[..]).map_err(|err| {
                CoreError::LoadFailed(format!(
                    "'{}' is not a supported binary: {err}",
                    path.display()
                ))
            })?;
            Self::describe(path, binary_hash, &bytes, &file)
        };
        image.bytes = bytes;
        image.collect_plain_pointers();
        Ok(image)
    }

    pub fn is_macho(&self) -> bool {
        matches!(
            self.info.format,
            BinaryFormat::MachO32 | BinaryFormat::MachO64
        )
    }

    pub fn is_pe(&self) -> bool {
        matches!(self.info.format, BinaryFormat::Pe32 | BinaryFormat::Pe64)
    }

    /// Whether C symbols carry an extra leading underscore.
    pub fn strips_underscore(&self) -> bool {
        self.is_macho() || self.info.format == BinaryFormat::Pe32
    }

    pub fn data_model(&self) -> DataModel {
        match (self.info.format, self.pointer_size()) {
            (BinaryFormat::Pe64, _) => DataModel::LLP64,
            (BinaryFormat::Pe32, _) => DataModel::WIN32,
            (_, 4) => DataModel::ILP32,
            _ => DataModel::LP64,
        }
    }

    pub fn pointer_size(&self) -> usize {
        match self.info.format {
            BinaryFormat::Elf32 | BinaryFormat::Pe32 | BinaryFormat::MachO32 => 4,
            _ => 8,
        }
    }

    pub fn is_code(&self, address: Address) -> bool {
        self.code.iter().any(|range| range.contains(&address))
    }

    pub fn is_mapped(&self, address: Address) -> bool {
        self.info
            .sections
            .iter()
            .any(|s| address >= s.address && address - s.address < s.size)
    }

    /// Bytes from `address` to the end of its mapping.
    pub fn slice(&self, address: Address) -> &[u8] {
        self.mappings
            .iter()
            .find(|m| m.address.contains(&address))
            .and_then(|m| {
                let skip = usize::try_from(address - m.address.start).ok()?;
                self.bytes.get(m.file.start + skip..m.file.end)
            })
            .unwrap_or(&[])
    }

    fn describe(path: &Path, binary_hash: String, bytes: &[u8], file: &File<'_>) -> Self {
        let format = map_format(file);
        let mut image = Self {
            info: BinaryInfo {
                path: path.to_string_lossy().into_owned(),
                binary_hash,
                format,
                arch: map_arch(file.architecture()),
                language_id: String::new(),
                image_base: file.relative_address_base(),
                entry_point: Some(file.entry()).filter(|&entry| entry != 0),
                is_stripped: !file
                    .symbols()
                    .any(|sym| sym.kind() == SymbolKind::Text && sym.is_definition()),
                sections: Vec::new(),
                debug_info: None,
            },
            bytes: Vec::new(),
            mappings: Vec::new(),
            code: Vec::new(),
            seeds: BTreeMap::new(),
            data: BTreeMap::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            pointers: Vec::new(),
            build_id: file.build_id().ok().flatten().map(<[u8]>::to_vec),
        };
        image.add_sections(file);
        if image.is_macho() {
            image.resolve_macho_entry(file);
        }
        image.add_symbols(file);
        image.add_exports(file);
        match file {
            File::Pe32(pe) => image.add_pe(pe, bytes),
            File::Pe64(pe) => image.add_pe(pe, bytes),
            File::MachO32(macho) => image.add_macho(macho, bytes),
            File::MachO64(macho) => image.add_macho(macho, bytes),
            _ => image.add_elf(file),
        }
        if let Some(entry) = image.info.entry_point
            && image.is_code(entry)
        {
            image.seed(entry, FunctionOrigin::EntryFallback, None, None);
        }
        image
    }

    /// Records a function start. The first name wins; a size is added when it was missing.
    fn seed(
        &mut self,
        address: Address,
        origin: FunctionOrigin,
        symbol: Option<&str>,
        size: Option<u64>,
    ) {
        let strip = self.strips_underscore();
        let seed = self.seeds.entry(address).or_insert(Seed {
            name: None,
            symbol: None,
            size: None,
            origin,
        });
        seed.size = seed.size.or(size.filter(|&size| size > 0));
        if let Some(symbol) = symbol
            && seed.name.is_none()
        {
            let name = readable(symbol, strip);
            seed.symbol = (name != symbol).then(|| symbol.to_string());
            seed.name = Some(name);
            seed.origin = origin;
        }
    }

    fn add_sections(&mut self, file: &File<'_>) {
        for section in file.sections() {
            let kind = section.kind();
            let (address, size) = (section.address(), section.size());
            let is_executable = kind == SectionKind::Text;
            let is_writable = matches!(
                kind,
                SectionKind::Data
                    | SectionKind::UninitializedData
                    | SectionKind::Tls
                    | SectionKind::UninitializedTls
            );
            let is_readable = is_executable
                || is_writable
                || matches!(
                    kind,
                    SectionKind::ReadOnlyData
                        | SectionKind::ReadOnlyDataWithRel
                        | SectionKind::ReadOnlyString
                );
            // Sections that are not loaded, such as debug information, have no address.
            if address == 0 || size == 0 {
                continue;
            }
            {
                if is_executable {
                    self.code.push(address..address.saturating_add(size));
                }
                if let Some((offset, len)) = section.file_range()
                    && let (Ok(start), Ok(len)) = (usize::try_from(offset), usize::try_from(len))
                {
                    self.mappings.push(Mapping {
                        address: address..address.saturating_add(len as u64),
                        file: start..start.saturating_add(len),
                    });
                }
            }
            self.info.sections.push(SectionInfo {
                name: section.name().unwrap_or("<unnamed>").to_string(),
                address,
                size,
                is_executable,
                is_readable,
                is_writable,
            });
        }
        if self.info.sections.is_empty() {
            self.add_segments(file);
        }
        self.mappings.retain(|m| m.address.start < m.address.end);
    }

    /// Packed or sstripped files have program headers only.
    fn add_segments(&mut self, file: &File<'_>) {
        for (n, segment) in file.segments().enumerate() {
            let (address, size) = (segment.address(), segment.size());
            let (offset, len) = segment.file_range();
            let object::SegmentFlags::Elf { p_flags, .. } = segment.flags() else {
                continue;
            };
            let is_executable = p_flags.0 & 1 != 0;
            if is_executable {
                self.code.push(address..address.saturating_add(size));
            }
            if let (Ok(start), Ok(len)) = (usize::try_from(offset), usize::try_from(len)) {
                self.mappings.push(Mapping {
                    address: address..address.saturating_add(len as u64),
                    file: start..start.saturating_add(len),
                });
            }
            self.info.sections.push(SectionInfo {
                name: format!("segment{n}"),
                address,
                size,
                is_executable,
                is_readable: true,
                is_writable: p_flags.0 & 2 != 0,
            });
        }
    }

    /// `LC_MAIN` stores a file offset, and the image base is where `__TEXT` starts.
    fn resolve_macho_entry(&mut self, file: &File<'_>) {
        if self.info.image_base == 0
            && let Some(text) = file
                .segments()
                .find(|seg| seg.name().ok().flatten() == Some("__TEXT"))
        {
            self.info.image_base = text.address();
        }
        let Some(entry) = self.info.entry_point.filter(|&entry| !self.is_code(entry)) else {
            return;
        };
        let resolved = file.segments().find_map(|segment| {
            let (offset, size) = segment.file_range();
            let within = entry.checked_sub(offset).filter(|&delta| delta < size)?;
            Some(segment.address() + within).filter(|&address| self.is_code(address))
        });
        self.info.entry_point = resolved.or(self.info.entry_point);
    }

    fn add_symbols(&mut self, file: &File<'_>) {
        let is_arm = self.info.arch == ArchKind::Arm;
        // Global names first: they are what the program calls itself.
        let symbols: Vec<_> = file.symbols().chain(file.dynamic_symbols()).collect();
        for globals in [true, false] {
            for symbol in symbols.iter().filter(|s| s.is_global() == globals) {
                let Ok(name) = symbol.name() else { continue };
                if name.is_empty() || !symbol.is_definition() || symbol.address() == 0 {
                    continue;
                }
                let address = symbol.address();
                let is_label = name.starts_with(".L") || name.starts_with("ltmp");
                match symbol.kind() {
                    _ if is_label => {}
                    SymbolKind::Text => {
                        let address = if is_arm { address & !1 } else { address };
                        if self.is_code(address) {
                            self.seed(
                                address,
                                FunctionOrigin::SymbolTable,
                                Some(name),
                                Some(symbol.size()),
                            );
                        }
                    }
                    SymbolKind::Data | SymbolKind::Tls | SymbolKind::Unknown
                        if !self.is_code(address) && self.is_mapped(address) =>
                    {
                        let readable = readable(name, self.strips_underscore());
                        self.data
                            .entry(address)
                            .or_insert((readable, symbol.size()));
                    }
                    _ => {}
                }
            }
        }
    }

    fn add_exports(&mut self, file: &File<'_>) {
        let Ok(exports) = file.exports() else { return };
        for export in exports.flatten() {
            let ExportTarget::Address { address } = export.target() else {
                continue;
            };
            let name = match export.name() {
                NameOrOrdinal::Name(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                NameOrOrdinal::Ordinal(ordinal) => format!("ordinal_{ordinal}"),
            };
            if address == 0 || name.is_empty() {
                continue;
            }
            if self.is_code(address) {
                self.seed(address, FunctionOrigin::ExportTable, Some(&name), None);
            } else if self.is_mapped(address) {
                let readable = readable(&name, self.strips_underscore());
                self.data.entry(address).or_insert((readable, 0));
            }
            self.exports.push(ExportInfo {
                name: readable(&name, self.strips_underscore()),
                address,
            });
        }
        self.exports.sort_by(|a, b| a.name.cmp(&b.name));
        self.exports.dedup();
    }

    fn add_elf(&mut self, file: &File<'_>) {
        if let Some(symbols) = file.dynamic_symbol_table()
            && let Some(relocations) = file.dynamic_relocations()
        {
            for (slot, relocation) in relocations {
                match relocation.target() {
                    RelocationTarget::Symbol(index) => {
                        let Ok(symbol) = symbols.symbol_by_index(index) else {
                            continue;
                        };
                        if symbol.is_definition() {
                            let target = symbol.address().wrapping_add_signed(relocation.addend());
                            self.pointers.push((slot, target));
                        } else if let Ok(name) = symbol.name()
                            && !name.is_empty()
                        {
                            self.imports.push(ImportInfo {
                                name: readable(name, false),
                                library: None,
                                slot: Some(slot),
                                thunk: None,
                                signature: None,
                            });
                        }
                    }
                    // Position-independent images store the target in the relocation.
                    _ => self.pointers.push((slot, relocation.addend() as u64)),
                }
            }
        }
        self.add_eh_frame(file);
    }

    /// Unwind tables list every compiled function, even in stripped files.
    fn add_eh_frame(&mut self, file: &File<'_>) {
        use gimli::UnwindSection as _;
        let Some(section) = ["__eh_frame", ".eh_frame"]
            .iter()
            .find_map(|name| file.section_by_name(name))
        else {
            return;
        };
        let Ok(data) = section.data() else { return };
        let endian = if file.is_little_endian() {
            gimli::RunTimeEndian::Little
        } else {
            gimli::RunTimeEndian::Big
        };
        let mut frames = gimli::EhFrame::new(data, endian);
        frames.set_address_size(self.pointer_size() as u8);
        let mut bases = gimli::BaseAddresses::default().set_eh_frame(section.address());
        if let Some(text) = self.code.first() {
            bases = bases.set_text(text.start);
        }
        let mut entries = frames.entries(&bases);
        while let Ok(Some(entry)) = entries.next() {
            if let gimli::CieOrFde::Fde(partial) = entry
                && let Ok(fde) =
                    partial.parse(|section, bases, offset| section.cie_from_offset(bases, offset))
                && self.is_code(fde.initial_address())
            {
                let in_plt = self.info.sections.iter().any(|s| {
                    s.name.contains("plt")
                        && (s.address..s.address + s.size).contains(&fde.initial_address())
                });
                if !in_plt {
                    self.seed(
                        fde.initial_address(),
                        FunctionOrigin::Discovered,
                        None,
                        Some(fde.len()),
                    );
                }
            }
        }
    }

    fn add_pe<Pe: ImageNtHeaders>(&mut self, pe: &PeFile<'_, Pe>, bytes: &[u8]) {
        let base = self.info.image_base;
        let word = self.pointer_size() as u64;
        let clean = |name: &[u8]| String::from_utf8_lossy(name).into_owned();
        let mut found = Vec::new();
        let describe = |import: Import<'_>| match import {
            Import::Name(_, name) => clean(name),
            Import::Ordinal(ordinal) => format!("ordinal_{ordinal}"),
        };
        if let Ok(Some(table)) = pe.import_table()
            && let Ok(mut descriptors) = table.descriptors()
        {
            while let Ok(Some(entry)) = descriptors.next() {
                let library = table
                    .name(entry.name.get(object::LittleEndian))
                    .map(clean)
                    .ok();
                let slots = entry.first_thunk.get(object::LittleEndian);
                let names = entry.original_first_thunk.get(object::LittleEndian);
                let Ok(mut thunks) = table.thunks(if names != 0 { names } else { slots }) else {
                    continue;
                };
                let mut slot = base + u64::from(slots);
                while let Ok(Some(thunk)) = thunks.next::<Pe>() {
                    if thunk.raw() != 0
                        && let Ok(import) = table.import::<Pe>(thunk)
                    {
                        found.push((describe(import), library.clone(), slot));
                    }
                    slot += word;
                }
            }
        }
        if let Ok(Some(table)) = pe.delay_load_import_table()
            && let Ok(mut descriptors) = table.descriptors()
        {
            while let Ok(Some(entry)) = descriptors.next() {
                let library = table
                    .name(entry.dll_name_rva.get(object::LittleEndian))
                    .map(clean)
                    .ok();
                let mut slot =
                    base + u64::from(entry.import_address_table_rva.get(object::LittleEndian));
                let Ok(mut thunks) =
                    table.thunks(entry.import_name_table_rva.get(object::LittleEndian))
                else {
                    continue;
                };
                while let Ok(Some(thunk)) = thunks.next::<Pe>() {
                    if let Ok(import) = table.import::<Pe>(thunk) {
                        found.push((describe(import), library.clone(), slot));
                    }
                    slot += word;
                }
            }
        }
        for (name, library, slot) in found {
            self.imports.push(ImportInfo {
                name: readable(&name, false),
                library,
                slot: Some(slot),
                thunk: None,
                signature: None,
            });
        }

        // `.pdata` lists every x64 and ARM64 function that has unwind information.
        const EXCEPTION_DIRECTORY: usize = 3;
        let entry_size = match self.info.arch {
            ArchKind::X86_64 => 12,
            ArchKind::Aarch64 => 8,
            _ => return,
        };
        let Some(table) = pe
            .data_directory(EXCEPTION_DIRECTORY)
            .and_then(|dir| dir.data(bytes, &pe.section_table()).ok())
        else {
            return;
        };
        for entry in table.chunks_exact(entry_size) {
            let word = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap());
            let (start, second) = (word(0), word(4));
            if start == 0 {
                continue;
            }
            let size = match entry_size {
                12 => {
                    // Chained entries describe fragments of an earlier function.
                    let unwind = self.slice_in(bytes, base + u64::from(word(8) & !1));
                    if word(8) & 1 != 0 || unwind.first().is_some_and(|flags| flags >> 3 & 4 != 0) {
                        continue;
                    }
                    u64::from(second.saturating_sub(start))
                }
                _ if second & 3 != 0 => u64::from(second >> 2 & 0x7ff) * 4,
                _ => 0,
            };
            let address = base + u64::from(start);
            if self.is_code(address) {
                self.seed(address, FunctionOrigin::Discovered, None, Some(size));
            }
        }
    }

    fn slice_in<'a>(&self, bytes: &'a [u8], address: Address) -> &'a [u8] {
        self.mappings
            .iter()
            .find(|m| m.address.contains(&address))
            .and_then(|m| {
                bytes.get(m.file.start + (address - m.address.start) as usize..m.file.end)
            })
            .unwrap_or(&[])
    }

    fn add_macho<Mach: MachHeader<Endian = Endianness>>(
        &mut self,
        macho: &MachOFile<'_, Mach>,
        bytes: &[u8],
    ) {
        let endian = macho.endian();
        let mut libraries = Vec::new();
        let mut indirect: &[object::U32<Endianness>] = &[];
        let mut starts = Vec::new();
        if let Ok(mut commands) = macho.macho_load_commands() {
            while let Ok(Some(command)) = commands.next() {
                match command.variant() {
                    Ok(LoadCommandVariant::Dylib(dylib)) => {
                        if let Ok(name) = command.string(endian, dylib.dylib.name) {
                            let path = String::from_utf8_lossy(name).into_owned();
                            libraries.push(path.rsplit('/').next().unwrap_or(&path).to_string());
                        }
                    }
                    Ok(LoadCommandVariant::Dysymtab(dysymtab)) => {
                        let offset = dysymtab.indirectsymoff.get(endian) as usize;
                        let count = dysymtab.nindirectsyms.get(endian) as usize;
                        if let Some(table) = bytes.get(offset..offset + count * 4)
                            && let Ok((table, _)) = object::slice_from_bytes(table, count)
                        {
                            indirect = table;
                        }
                    }
                    Ok(LoadCommandVariant::LinkeditData(data))
                        if command.cmd() == object::macho::LC_FUNCTION_STARTS =>
                    {
                        let offset = data.dataoff.get(endian) as usize;
                        let size = data.datasize.get(endian) as usize;
                        starts = uleb_deltas(bytes.get(offset..offset + size).unwrap_or(&[]));
                    }
                    _ => {}
                }
            }
        }
        let mut address = self.info.image_base;
        for delta in starts {
            address += delta;
            if self.is_code(address) {
                self.seed(address, FunctionOrigin::Discovered, None, None);
            }
        }
        self.add_eh_frame(&File::parse(bytes).expect("parsed before"));

        // Stub and pointer sections name their entries through the indirect symbol table.
        let symbols = macho.macho_symbol_table();
        let mut found: BTreeMap<String, ImportInfo> = BTreeMap::new();
        for section in macho.sections() {
            let raw = section.macho_section();
            let kind = raw.flags(endian).0 & 0xff;
            let stride = match kind {
                6 | 7 => self.pointer_size() as u64,
                8 => u64::from(raw.reserved2(endian)),
                _ => continue,
            };
            if stride == 0 {
                continue;
            }
            let first = raw.reserved1(endian) as usize;
            for n in 0..section.size() / stride {
                let Some(index) = indirect.get(first + n as usize).map(|i| i.get(endian)) else {
                    break;
                };
                let address = section.address() + n * stride;
                let Ok(symbol) = symbols.symbol(object::SymbolIndex(index as usize)) else {
                    continue; // Local or absolute entries use sentinel values.
                };
                let Ok(name) = symbols.symbol_name(endian, symbol) else {
                    continue;
                };
                let name = readable(&String::from_utf8_lossy(name), true);
                if !symbol.is_undefined() {
                    continue;
                }
                let ordinal = usize::from(symbol.library_ordinal(endian).0);
                let import = found.entry(name.clone()).or_insert_with(|| ImportInfo {
                    name,
                    library: ordinal
                        .checked_sub(1)
                        .and_then(|n| libraries.get(n).cloned()),
                    slot: None,
                    thunk: None,
                    signature: None,
                });
                if kind == 8 {
                    import.thunk = Some(address);
                } else {
                    import.slot = import.slot.or(Some(address));
                }
            }
        }
        self.imports.extend(found.into_values());
    }

    /// Finds pointers in formats that store them as plain values.
    fn collect_plain_pointers(&mut self) {
        let word = self.pointer_size();
        let is_macho = self.is_macho();
        let base = self.info.image_base;
        let mut found = Vec::new();
        for section in self
            .info
            .sections
            .iter()
            .filter(|s| s.is_readable && !s.is_executable)
        {
            if is_macho && section.name.contains("string") {
                continue;
            }
            let data = self.slice(section.address);
            let len = usize::try_from(section.size).unwrap_or(0).min(data.len());
            for (n, chunk) in data[..len].chunks_exact(word).enumerate() {
                let Some(raw) = read_pointer(chunk, word).filter(|&raw| raw != 0) else {
                    continue;
                };
                let target = if is_macho && word == 8 {
                    macho_pointer(raw, base)
                } else {
                    Some(raw)
                };
                if let Some(target) = target
                    && self.is_mapped(target)
                {
                    found.push((section.address + (n * word) as u64, target));
                }
            }
        }
        self.pointers.extend(found);
        self.pointers.sort_unstable();
        self.pointers.dedup_by_key(|(slot, _)| *slot);
    }
}

fn read_pointer(bytes: &[u8], size: usize) -> Option<Address> {
    let bytes = bytes.get(..size)?;
    Some(match size {
        4 => u64::from(u32::from_le_bytes(bytes.try_into().ok()?)),
        _ => u64::from_le_bytes(bytes.try_into().ok()?),
    })
}

/// Decodes a chained fixup. Plain pointers pass through unchanged.
fn macho_pointer(raw: u64, base: Address) -> Option<Address> {
    if raw >> 63 != 0 {
        return None; // Bound to another image.
    }
    let target = raw & 0xf_ffff_ffff;
    Some(if target < base { base + target } else { target })
}

/// The offsets in `LC_FUNCTION_STARTS`.
fn uleb_deltas(bytes: &[u8]) -> Vec<u64> {
    let mut out = Vec::new();
    let (mut value, mut shift) = (0u64, 0);
    for &byte in bytes {
        value |= u64::from(byte & 0x7f).checked_shl(shift).unwrap_or(0);
        shift += 7;
        if byte & 0x80 == 0 {
            if value == 0 {
                break;
            }
            out.push(value);
            (value, shift) = (0, 0);
        }
    }
    out
}

/// The part of a universal binary for `arch`, or its first part. `None` for thin files.
pub fn matching_slice(bytes: &[u8], arch: ArchKind) -> Option<Vec<u8>> {
    if let Ok(fat) = MachOFatFile32::parse(bytes) {
        return pick_slice(fat.arches(), bytes, arch);
    }
    if let Ok(fat) = MachOFatFile64::parse(bytes) {
        return pick_slice(fat.arches(), bytes, arch);
    }
    None
}

fn pick_slice<F: FatArch>(arches: &[F], bytes: &[u8], arch: ArchKind) -> Option<Vec<u8>> {
    let chosen = arches
        .iter()
        .find(|slice| map_arch(slice.architecture()) == arch)
        .or_else(|| arches.first())?;
    chosen.data(bytes).ok().map(<[u8]>::to_vec)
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
