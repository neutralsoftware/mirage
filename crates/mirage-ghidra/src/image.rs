//! Everything the object file itself says about a program: sections, symbols, imports, exports,
//! function tables and relocated pointers.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

use mirage_core::{
    Address, ArchKind, BinaryFormat, BinaryInfo, CoreError, CoreResult, DataModel, ExportInfo,
    FunctionOrigin, ImportInfo, LoadOptions, SectionInfo, sha256_hex,
};
use object::read::macho::{
    FatArch, LoadCommandVariant, MachHeader, MachOFatFile32, MachOFatFile64, MachOFile, Nlist,
    Section as _, Segment as _,
};
use object::read::pe::{ImageNtHeaders, ImageThunkData as _, Import, PeFile};
use object::{
    Architecture, Endianness, ExportTarget, File, NameOrOrdinal, Object, ObjectSection,
    ObjectSegment, ObjectSymbol, ObjectSymbolTable, RelocationTarget, SectionKind, SymbolKind,
};

use crate::demangle::readable;
use crate::link::{self, Linked, Part};
use crate::{firmware, processor};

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

/// A symbol of another library.
#[derive(Clone, Debug, PartialEq)]
pub struct Bound {
    pub symbol: String,
    pub library: Option<String>,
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
    /// Places that the loader of macOS fills with the address of a symbol in another library.
    pub bound: BTreeMap<Address, Bound>,
    pub build_id: Option<Vec<u8>>,
    /// Set when `bytes` is memory as it is, starting here, instead of an executable file.
    pub flat: Option<Address>,
    pub is_windows: bool,
    /// Where ARM code changes between its two instruction sets. The flag says Thumb.
    pub thumb: BTreeMap<Address, bool>,
    /// Data between instructions that the file marks as such.
    pub literals: Vec<Range<Address>>,
    /// Registers with a fixed value throughout the program.
    pub fixed: Vec<(&'static str, Address)>,
    /// Debug sections of object files, by member.
    pub debug: Vec<std::collections::HashMap<String, Vec<u8>>>,
    /// Library member of each function.
    pub members: BTreeMap<Address, String>,
    /// Bytes of code that depend on where other things are.
    pub patched: Vec<Range<Address>>,
    /// Whether the file says where its pointers are.
    pub uses_fixups: bool,
    /// Whether the file lists where every function begins.
    pub lists_functions: bool,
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
            bound: BTreeMap::new(),
            build_id: None,
            flat: None,
            is_windows: false,
            thumb: BTreeMap::new(),
            literals: Vec::new(),
            fixed: Vec::new(),
            debug: Vec::new(),
            members: BTreeMap::new(),
            patched: Vec::new(),
            uses_fixups: false,
            lists_functions: false,
        }
    }

    pub fn load(path: &Path, options: &LoadOptions) -> CoreResult<Self> {
        let raw = std::fs::read(path)?;
        let hash = sha256_hex(&raw);
        let native = options.slice.unwrap_or(if cfg!(target_arch = "aarch64") {
            ArchKind::Aarch64
        } else {
            ArchKind::X86_64
        });
        let slices = slices(&raw);
        let bytes = matching_slice(&raw, native).unwrap_or(raw);
        let name = path.to_string_lossy().into_owned();
        let mut image = if let Some(language) = &options.processor {
            Self::from_memory(name, language, firmware::read(&bytes, options.base))
        } else if bytes.starts_with(b"!<arch>\n") || bytes.starts_with(b"!<thin>\n") {
            let members = link::members(&bytes)?;
            Self::from_linked(name, BinaryFormat::Archive, &members, link::link(&members)?)?
        } else {
            let file = File::parse(&bytes[..]).map_err(|_| CoreError::UnknownFormat {
                path: name.clone(),
                has_addresses: firmware::has_addresses(&bytes),
            })?;
            if file.kind() == object::ObjectKind::Relocatable {
                let member = [(crate::link::file_name(path), &bytes[..])];
                Self::from_linked(name, BinaryFormat::Object, &member, link::link(&member)?)?
            } else {
                let mut image = Self::describe(path, String::new(), &bytes, &file)?;
                drop(file);
                image.bytes = bytes;
                image
            }
        };
        image.info.binary_hash = hash;
        image.info.slices = slices;
        image.collect_plain_pointers();
        if image.info.arch == ArchKind::Arm {
            image.find_thumb();
        }
        Ok(image)
    }

    fn for_language(path: String, format: BinaryFormat, language: &str) -> Self {
        let mut parts = language.split(':');
        let big_endian = parts.nth(1).is_some_and(|order| order.starts_with("BE"));
        let bits: u8 = parts
            .next()
            .and_then(|bits| bits.parse().ok())
            .unwrap_or(32);
        Self::empty(BinaryInfo {
            path,
            binary_hash: String::new(),
            format,
            arch: processor::arch(language),
            language_id: language.to_string(),
            pointer_size: match bits {
                0..=16 => 2,
                17..=32 => 4,
                _ => 8,
            },
            big_endian,
            image_base: 0,
            entry_point: None,
            is_stripped: true,
            sections: Vec::new(),
            debug_info: None,
            slices: Vec::new(),
        })
    }

    /// Memory without any description, such as firmware. All of it may be code.
    fn from_memory(path: String, language: &str, memory: firmware::Memory) -> Self {
        let mut image = Self::for_language(path, BinaryFormat::Raw, language);
        let base = memory.base;
        image.info.image_base = base;
        image.flat = Some(base);
        let blocks = memory.blocks.len();
        for (n, block) in memory.blocks.into_iter().enumerate() {
            image.info.sections.push(SectionInfo {
                name: match blocks {
                    1 => "memory".into(),
                    _ => format!("memory{n}"),
                },
                address: block.start,
                size: block.end - block.start,
                is_executable: true,
                is_readable: true,
                is_writable: false,
            });
            image.mappings.push(Mapping {
                file: (block.start - base) as usize..(block.end - base) as usize,
                address: block.clone(),
            });
            image.code.push(block);
        }
        image.bytes = memory.bytes;
        let entry = memory.entry.or_else(|| {
            let vectors = firmware::vectors(&image);
            for &vector in &vectors {
                let address = image.code_address(vector);
                image.seed(address, FunctionOrigin::EntryFallback, None, None);
            }
            vectors.first().map(|vector| vector & !1)
        });
        let entry = entry.unwrap_or(base);
        image.info.entry_point = Some(entry);
        image.seed(entry, FunctionOrigin::EntryFallback, None, None);
        image
    }

    fn from_linked(
        path: String,
        format: BinaryFormat,
        members: &[(String, &[u8])],
        linked: Linked,
    ) -> CoreResult<Self> {
        let first = members.iter().find_map(|(_, bytes)| {
            let file = File::parse(*bytes).ok()?;
            Some((
                processor::language(&file, bytes)?,
                matches!(file, File::Coff(_) | File::CoffBig(_)),
                matches!(file, File::MachO32(_) | File::MachO64(_)),
            ))
        });
        let (language, is_windows, is_macho) = match first {
            Some(first) => first,
            // Import libraries describe a DLL and have no code of their own.
            None if !linked.externs.is_empty() => ("x86:LE:64:default:windows".into(), true, false),
            None => return Err(unsupported()),
        };
        let mut image = Self::for_language(path, format, &language);
        image.is_windows = is_windows;
        let base = linked.base;
        image.info.image_base = base;
        image.flat = Some(base);
        let strip = is_macho || (is_windows && image.info.arch == ArchKind::X86);
        for &(part, address, size) in &linked.parts {
            let range = address..address + size;
            if part == Part::Code {
                image.code.push(range.clone());
            }
            if part != Part::Extern {
                image.mappings.push(Mapping {
                    file: (address - base) as usize..(range.end - base) as usize,
                    address: range,
                });
            }
            image.info.sections.push(SectionInfo {
                name: part.name().into(),
                address,
                size,
                is_executable: part == Part::Code,
                is_readable: true,
                is_writable: matches!(part, Part::Data | Part::Zeros),
            });
        }
        let mut symbols = linked.symbols;
        symbols.sort_by_key(|symbol| !symbol.is_global);
        for symbol in &symbols {
            if symbol.is_function {
                let address = image.code_address(symbol.address);
                let origin = FunctionOrigin::SymbolTable;
                image.seed_as(
                    address,
                    origin,
                    Some(&symbol.name),
                    Some(symbol.size),
                    strip,
                );
                if members.len() > 1 {
                    let member = linked.members[symbol.member].clone();
                    image.members.entry(address).or_insert(member);
                }
                if symbol.is_global {
                    image.exports.push(ExportInfo {
                        name: readable(&symbol.name, strip),
                        address,
                    });
                }
            } else {
                image
                    .data
                    .entry(symbol.address)
                    .or_insert((readable(&symbol.name, strip), symbol.size));
            }
        }
        image.info.is_stripped = image.seeds.is_empty();
        image.exports.sort_by(|a, b| a.name.cmp(&b.name));
        image.exports.dedup();
        for symbol in linked.externs {
            image.imports.push(ImportInfo {
                name: readable(&symbol.name, strip),
                symbol: Some(symbol.name),
                library: symbol.library,
                slot: symbol.is_pointer.then_some(symbol.address),
                thunk: (!symbol.is_pointer).then_some(symbol.address),
                signature: None,
            });
        }
        image.pointers = linked.pointers;
        image.bytes = linked.bytes;
        image.debug = linked.debug;
        image.patched = linked.patched;
        image.fixed = linked.fixed;
        Ok(image)
    }

    /// Code addresses of ARM carry the instruction set in their lowest bit.
    pub fn code_address(&mut self, address: Address) -> Address {
        if self.info.arch != ArchKind::Arm {
            return address;
        }
        if address & 1 == 1 {
            self.thumb.insert(address & !1, true);
        }
        address & !1
    }

    pub fn is_thumb(&self, address: Address) -> bool {
        self.thumb
            .range(..=address)
            .next_back()
            .is_some_and(|(_, &thumb)| thumb)
    }

    pub fn is_literal(&self, address: Address) -> bool {
        let at = self.literals.partition_point(|r| r.start <= address);
        at > 0 && self.literals[at - 1].contains(&address)
    }

    /// Reads a number in the byte order of the program.
    pub fn number(&self, address: Address, size: usize) -> Option<u64> {
        let bytes = self.slice(address).get(..size)?;
        let fold = |value: u64, byte: &u8| value << 8 | u64::from(*byte);
        Some(if self.info.big_endian {
            bytes.iter().fold(0, fold)
        } else {
            bytes.iter().rev().fold(0, fold)
        })
    }

    /// Whether pointers here never change once the program runs.
    pub fn is_table(&self, address: Address) -> bool {
        self.info.sections.iter().any(|s| {
            let is_fixed = !s.is_writable && !s.is_executable;
            let is_table = s.name.contains("got") || [".toc", ".plt"].contains(&s.name.as_str());
            (is_fixed || is_table) && (s.address..s.address + s.size).contains(&address)
        })
    }

    /// Whether this is where linkers put the code that jumps to imported functions.
    pub fn is_stub(&self, address: Address) -> bool {
        self.info.sections.iter().any(|s| {
            (s.name.contains("plt") || s.name.contains("stubs"))
                && (s.address..s.address + s.size).contains(&address)
        })
    }

    /// PowerPC functions start by finding their data from their own address. Callers that share
    /// the data skip those two instructions.
    pub fn local_entry(&self, address: Address) -> Option<Address> {
        if self.info.arch != ArchKind::PowerPc64 {
            return None;
        }
        let (first, second) = (self.number(address, 4)?, self.number(address + 4, 4)?);
        let is_setup = matches!(first >> 16, 0x3c4c | 0x3c40) && second >> 16 == 0x3842;
        is_setup.then_some(address + 8)
    }

    /// The start of the function that a call to `address` means.
    pub fn global_entry(&self, address: Address) -> Address {
        let before = address.wrapping_sub(8);
        match self.local_entry(before) {
            Some(local) if local == address => before,
            _ => address,
        }
    }

    /// The pointer stored here, relocated.
    pub fn pointer_at(&self, address: Address) -> Option<Address> {
        match self.pointers.binary_search_by_key(&address, |p| p.0) {
            Ok(n) => Some(self.pointers[n].1),
            Err(_) => self.number(address, self.pointer_size()),
        }
    }

    /// Without symbols nothing says which instruction set is where, but the two look different:
    /// most ARM instructions start with the condition "always", and few pairs of Thumb ones do.
    fn find_thumb(&mut self) {
        const WINDOW: u64 = 0x400;
        let only_thumb = ["Cortex", "v8-m", "v8T"];
        if only_thumb
            .iter()
            .any(|name| self.info.language_id.contains(name))
        {
            self.thumb = self.code.iter().map(|r| (r.start, true)).collect();
            return;
        }
        let mut marks: Vec<Address> = self.seeds.keys().copied().collect();
        for range in &self.code {
            marks.push(range.start);
            marks.extend((range.start..range.end).step_by(WINDOW as usize).skip(1));
            marks.push(range.end);
        }
        marks.sort_unstable();
        marks.dedup();
        let known = std::mem::take(&mut self.thumb);
        let mut out = BTreeMap::new();
        let mut last = known.values().next().copied().unwrap_or(false);
        for pair in marks.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if !self.is_code(start) {
                continue;
            }
            // Thumb functions may start halfway a word.
            let first = start.next_multiple_of(4);
            let words = (first..end.min(first + WINDOW))
                .step_by(4)
                .filter_map(|at| self.number(at, 4))
                .collect::<Vec<_>>();
            let always = words.iter().filter(|&&word| word >> 28 == 0xe).count();
            let is_seed = self.seeds.contains_key(&start);
            let known_here = if is_seed {
                known.get(&start).copied()
            } else {
                // The middle of something continues what came before.
                known.range(..=start).next_back().map(|(_, &thumb)| thumb)
            };
            let is_thumb = known_here.unwrap_or_else(|| match words.len() {
                0 => start % 4 != 0 || last,
                len => start % 4 != 0 || always * 2 < len,
            });
            out.insert(start, is_thumb);
            last = is_thumb;
        }
        out.extend(known);
        self.thumb = out;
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
        match (self.is_windows, self.pointer_size()) {
            (true, 8) => DataModel::LLP64,
            (true, _) => DataModel::WIN32,
            (_, 8) => DataModel::LP64,
            (_, 4) => DataModel::ILP32,
            (_, pointer) => DataModel {
                pointer: pointer as u8,
                ..DataModel::ILP32
            },
        }
    }

    pub fn pointer_size(&self) -> usize {
        usize::from(self.info.pointer_size)
    }

    pub fn is_code(&self, address: Address) -> bool {
        self.code.iter().any(|range| range.contains(&address))
    }

    /// Whether a call can lead here. Functions of other libraries have an address but no code.
    pub fn is_callable(&self, address: Address) -> bool {
        self.is_code(address)
            || self.info.sections.iter().any(|s| {
                s.name == Part::Extern.name() && (s.address..s.address + s.size).contains(&address)
            })
    }

    pub fn is_mapped(&self, address: Address) -> bool {
        self.info
            .sections
            .iter()
            .any(|s| address >= s.address && address - s.address < s.size)
    }

    /// Whether an instruction can reach something in the program from here. MIPS programs keep
    /// the starts of 64 KB pages in their tables, which may lie outside of all sections.
    pub fn is_near(&self, address: Address) -> bool {
        const REACH: u64 = 0x8000;
        let is_mips = matches!(self.info.arch, ArchKind::Mips | ArchKind::Mips64);
        self.is_mapped(address)
            || is_mips
                && self.info.sections.iter().any(|s| {
                    address.saturating_add(REACH) > s.address
                        && address < s.address.saturating_add(s.size).saturating_add(REACH)
                })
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

    /// Where the byte at an address is in `bytes`, unless it only exists in memory.
    pub fn offset(&self, address: Address) -> Option<usize> {
        let mapping = self
            .mappings
            .iter()
            .find(|m| m.address.contains(&address))?;
        let at = mapping.file.start + usize::try_from(address - mapping.address.start).ok()?;
        (at < mapping.file.end.min(self.bytes.len())).then_some(at)
    }

    fn describe(
        path: &Path,
        binary_hash: String,
        bytes: &[u8],
        file: &File<'_>,
    ) -> CoreResult<Self> {
        let format = map_format(file);
        let language = processor::language(file, bytes).ok_or_else(unsupported)?;
        let mut image = Self {
            info: BinaryInfo {
                path: path.to_string_lossy().into_owned(),
                binary_hash,
                format,
                arch: processor::arch(&language),
                language_id: language,
                pointer_size: if file.is_64() { 8 } else { 4 },
                big_endian: !file.is_little_endian(),
                image_base: file.relative_address_base(),
                entry_point: Some(file.entry()).filter(|&entry| entry != 0),
                is_stripped: !file
                    .symbols()
                    .any(|sym| sym.kind() == SymbolKind::Text && sym.is_definition()),
                sections: Vec::new(),
                debug_info: None,
                slices: Vec::new(),
            },
            build_id: file.build_id().ok().flatten().map(<[u8]>::to_vec),
            is_windows: matches!(file, File::Pe32(_) | File::Pe64(_)),
            ..Self::empty(BinaryInfo::default())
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
        if let Some(entry) = image.info.entry_point {
            image.info.entry_point = Some(image.code_address(entry));
        }
        if let Some(entry) = image.info.entry_point
            && image.is_code(entry)
        {
            image.seed(entry, FunctionOrigin::EntryFallback, None, None);
        }
        Ok(image)
    }

    /// Records a function start. The first name wins; a size is added when it was missing.
    fn seed(
        &mut self,
        address: Address,
        origin: FunctionOrigin,
        symbol: Option<&str>,
        size: Option<u64>,
    ) {
        self.seed_as(address, origin, symbol, size, self.strips_underscore());
    }

    fn seed_as(
        &mut self,
        address: Address,
        origin: FunctionOrigin,
        symbol: Option<&str>,
        size: Option<u64>,
        strip: bool,
    ) {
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
            // Debug information is not loaded. Firmware may well be, at the address zero.
            let is_loaded = match section.flags() {
                object::SectionFlags::Elf { sh_flags, .. } => {
                    sh_flags.contains(object::elf::SHF_ALLOC)
                }
                _ => address != 0,
            };
            if !is_loaded || size == 0 {
                continue;
            }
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
        if is_arm {
            self.add_mapping_symbols(file);
        }
        // Global names first: they are what the program calls itself.
        let symbols: Vec<_> = file.symbols().chain(file.dynamic_symbols()).collect();
        for globals in [true, false] {
            for symbol in symbols.iter().filter(|s| s.is_global() == globals) {
                let Ok(name) = symbol.name() else { continue };
                if name.is_empty() || !symbol.is_definition() || symbol.address() == 0 {
                    continue;
                }
                let address = self.through_descriptor(file, symbol.address());
                let is_label = name.starts_with(".L")
                    || is_unnamed_text(name)
                    || name.starts_with("ltmp")
                    || (is_arm && name.starts_with('$'));
                match symbol.kind() {
                    _ if is_label => {}
                    SymbolKind::Text => {
                        let address = self.code_address(address);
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

    /// `$a`, `$t` and `$d` mark where ARM code, Thumb code and data start.
    fn add_mapping_symbols(&mut self, file: &File<'_>) {
        let mut marks: Vec<(Address, u8)> = file
            .symbols()
            .filter_map(|symbol| {
                let name = symbol.name().ok()?.as_bytes();
                let is_mark = name.first() == Some(&b'$')
                    && matches!(name.get(1), Some(b'a' | b't' | b'd'))
                    && matches!(name.get(2), None | Some(b'.'));
                is_mark.then(|| (symbol.address(), name[1]))
            })
            .collect();
        marks.sort_unstable();
        for (n, &(start, kind)) in marks.iter().enumerate() {
            if kind != b'd' {
                self.thumb.insert(start, kind == b't');
            } else if let Some(section) = self.code.iter().find(|r| r.contains(&start)) {
                let end = marks
                    .get(n + 1)
                    .map_or(section.end, |m| m.0.min(section.end));
                self.literals.push(start..end);
            }
        }
    }

    /// Function symbols of older PowerPC programs point to a record that holds the address.
    fn through_descriptor(&self, file: &File<'_>, address: Address) -> Address {
        if self.info.arch != ArchKind::PowerPc64 || !self.info.big_endian {
            return address;
        }
        file.section_by_name(".opd")
            .filter(|s| (s.address()..s.address() + s.size()).contains(&address))
            .and_then(|s| {
                let at = usize::try_from(address - s.address()).ok()?;
                let bytes = *s.data().ok()?.get(at..)?.first_chunk::<8>()?;
                Some(u64::from_be_bytes(bytes))
            })
            .unwrap_or(address)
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
            let address = self.through_descriptor(file, address);
            let address = match self.is_code(address & !1) {
                true => self.code_address(address),
                false => address,
            };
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
                                symbol: Some(name.into()),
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
        match file {
            File::Elf32(elf) => self.add_elf_details(elf, file),
            File::Elf64(elf) => self.add_elf_details(elf, file),
            _ => {}
        }
    }

    /// Conventions of single processors: where their global pointer points and what is behind it.
    fn add_elf_details<Elf: object::read::elf::FileHeader<Endian = Endianness>>(
        &mut self,
        elf: &object::read::elf::ElfFile<'_, Elf>,
        file: &File<'_>,
    ) {
        use object::read::elf::{Dyn as _, Sym as _};
        let endian = elf.endian();
        let word = self.pointer_size() as u64;
        let section = |name: &str| file.section_by_name(name).map(|s| s.address());
        let symbol = |name: &str| {
            file.symbols()
                .find(|s| s.name() == Ok(name))
                .map(|s| s.address())
        };
        match self.info.arch {
            ArchKind::Riscv32 | ArchKind::Riscv64 => {
                self.fixed
                    .extend(symbol("__global_pointer$").map(|value| ("gp", value)));
            }
            ArchKind::PowerPc64 => {
                let table = section(".got").or_else(|| section(".toc"));
                self.fixed.extend(table.map(|value| ("r2", value + 0x8000)));
            }
            ArchKind::Arm => self.add_exception_index(file),
            ArchKind::Mips | ArchKind::Mips64 => {
                let table = elf.elf_section_table();
                let Ok(Some((entries, _))) = table.dynamic(endian, elf.data()) else {
                    self.fixed.extend(symbol("_gp").map(|value| ("gp", value)));
                    return;
                };
                let tag = |wanted: u32| {
                    entries
                        .iter()
                        .find(|e| e.d_tag(endian).0 == i64::from(wanted))
                        .map(|e| e.d_val(endian).into())
                };
                const PLTGOT: u32 = 3;
                const LOCAL_COUNT: u32 = 0x7000_000a;
                const FIRST_SYMBOL: u32 = 0x7000_0013;
                let (Some(got), Some(locals), Some(first)) =
                    (tag(PLTGOT), tag(LOCAL_COUNT), tag(FIRST_SYMBOL))
                else {
                    return;
                };
                self.fixed.push(("gp", got + 0x7ff0));
                // The rest of the table has one slot for each of the last symbols, in order.
                let symbols = elf.elf_dynamic_symbol_table();
                for (n, symbol) in symbols.iter().enumerate().skip(first as usize) {
                    let slot = got + (locals + n as u64 - first) * word;
                    let value: u64 = symbol.st_value(endian).into();
                    if !symbol.is_undefined(endian) {
                        self.pointers.push((slot, value));
                        continue;
                    }
                    let Ok(name) = symbols.symbol_name(endian, symbol) else {
                        continue;
                    };
                    if name.is_empty() {
                        continue;
                    }
                    self.imports.push(ImportInfo {
                        name: readable(&String::from_utf8_lossy(name), false),
                        symbol: Some(String::from_utf8_lossy(name).into_owned()),
                        library: None,
                        slot: Some(slot),
                        thunk: Some(value).filter(|&value| value != 0),
                        signature: None,
                    });
                }
            }
            _ => {}
        }
    }

    /// ARM's unwind index has an entry for every function.
    fn add_exception_index(&mut self, file: &File<'_>) {
        let Some(section) = file.section_by_name(".ARM.exidx") else {
            return;
        };
        let Ok(data) = section.data() else { return };
        for (n, entry) in data.as_chunks::<8>().0.iter().enumerate() {
            let word = u32::from_le_bytes(*entry.first_chunk().expect("eight bytes"));
            let distance = i64::from((word << 1) as i32 >> 1);
            let place = section.address() + n as u64 * 8;
            let address = place.wrapping_add_signed(distance) & !1;
            if self.is_code(address) {
                self.seed(address, FunctionOrigin::Discovered, None, None);
            }
        }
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
                symbol: Some(name),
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
        let mut fixups = Fixups::default();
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
                    Ok(LoadCommandVariant::LinkeditData(data))
                        if command.cmd() == object::macho::LC_DYLD_CHAINED_FIXUPS =>
                    {
                        self.uses_fixups = true;
                        // Whatever can be read of a damaged table is better than nothing.
                        let _ = fixups.read_chains(macho, data, bytes);
                    }
                    Ok(LoadCommandVariant::DyldInfo(info)) => {
                        let _ = fixups.read_binds(macho, info, bytes);
                    }
                    _ => {}
                }
            }
        }
        self.apply_fixups(fixups, macho, &libraries);
        let mut address = self.info.image_base;
        self.lists_functions = starts.len() > 1;
        for delta in starts {
            address += delta;
            if self.is_code(address) {
                self.seed(address, FunctionOrigin::Discovered, None, None);
            }
        }
        self.add_eh_frame(&File::parse(bytes).expect("parsed before"));

        // Stub and pointer sections name their entries through the indirect symbol table.
        let symbols = macho.macho_symbol_table();
        let mut found: BTreeMap<String, ImportInfo> = BTreeMap::new(); // By symbol: overloads share a name.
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
                let name = String::from_utf8_lossy(name).into_owned();
                if !symbol.is_undefined() {
                    continue;
                }
                let ordinal = usize::from(symbol.library_ordinal(endian).0);
                let import = found.entry(name.clone()).or_insert_with(|| ImportInfo {
                    name: readable(&name, true),
                    symbol: Some(name),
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

    fn apply_fixups<Mach: MachHeader<Endian = Endianness>>(
        &mut self,
        fixups: Fixups,
        macho: &MachOFile<'_, Mach>,
        libraries: &[String],
    ) {
        self.pointers.extend(fixups.pointers);
        // The program can have its own version of what it asks for.
        let own: HashMap<&str, Address> = macho
            .symbols()
            .filter(|symbol| symbol.is_definition())
            .filter_map(|symbol| Some((symbol.name().ok()?, symbol.address())))
            .collect();
        for (slot, symbol, library) in fixups.binds {
            if let Some(&target) = own.get(symbol.as_str()) {
                self.pointers.push((slot, target));
                continue;
            }
            let library = library.and_then(|n| libraries.get(n).cloned());
            self.bound.insert(slot, Bound { symbol, library });
        }
    }

    /// Finds pointers in formats that store them as plain values.
    fn collect_plain_pointers(&mut self) {
        let word = self.pointer_size();
        if word < 4 || !self.debug.is_empty() || !self.patched.is_empty() || self.uses_fixups {
            // Too many numbers look like addresses, or relocations told already.
            self.pointers.sort_unstable();
            self.pointers.dedup_by_key(|(slot, _)| *slot);
            return;
        }
        let is_arm = self.info.arch == ArchKind::Arm;
        let big = self.info.big_endian;
        let is_macho = self.is_macho();
        let base = self.info.image_base;
        let mut found = Vec::new();
        for section in self
            .info
            .sections
            .iter()
            .filter(|s| s.is_readable && !s.is_executable)
        {
            // Tables for the loader and for unwinding hold distances, which look like addresses.
            const OFFSETS: [&str; 9] = [
                ".eh_frame",
                ".gcc_except",
                ".gnu",
                ".dyn",
                ".rel",
                ".note",
                ".hash",
                ".ARM",
                ".MIPS",
            ];
            let is_offsets = OFFSETS.iter().any(|name| section.name.starts_with(name))
                && section.name != ".dynamic";
            if is_offsets || (is_macho && section.name.contains("string")) {
                continue;
            }
            let data = self.slice(section.address);
            let len = usize::try_from(section.size).unwrap_or(0).min(data.len());
            for (n, chunk) in data[..len].chunks_exact(word).enumerate() {
                let Some(raw) = read_pointer(chunk, word, big).filter(|&raw| raw != 0) else {
                    continue;
                };
                let target = if is_macho && word == 8 {
                    macho_pointer(raw, base)
                } else {
                    Some(raw)
                };
                let slot = section.address + (n * word) as u64;
                if let Some(target) = target
                    && !self.bound.contains_key(&slot)
                    && !(is_arm && target % 2 == 1 && !self.is_code(target))
                    && self.is_mapped(target)
                {
                    found.push((slot, target));
                }
            }
        }
        self.pointers.extend(found);
        if is_arm {
            let pointers = std::mem::take(&mut self.pointers);
            self.pointers = pointers
                .into_iter()
                .map(|(slot, target)| match self.is_code(target) {
                    // An odd pointer into code is a Thumb function.
                    true => (slot, target & !1),
                    false => (slot, target),
                })
                .collect();
        }
        self.pointers.sort_unstable();
        self.pointers.dedup_by_key(|(slot, _)| *slot);
    }
}

/// What the loader of macOS does to a file before it runs.
#[derive(Default)]
struct Fixups {
    pointers: Vec<(Address, Address)>,
    /// Place, symbol and the position of its library.
    binds: Vec<(Address, String, Option<usize>)>,
}

impl Fixups {
    fn library(dylib: object::macho::BindDylib) -> Option<usize> {
        usize::try_from(dylib.0).ok()?.checked_sub(1)
    }

    fn segments<Mach: MachHeader<Endian = Endianness>>(
        macho: &MachOFile<'_, Mach>,
    ) -> Vec<(Address, Range<u64>, Vec<u8>)> {
        let endian = macho.endian();
        let segments = macho.segments().map(|segment| {
            let raw = segment.macho_segment();
            let name = raw.name().to_vec();
            let start: u64 = raw.vmaddr(endian).into();
            let (offset, size): (u64, u64) =
                (raw.fileoff(endian).into(), raw.filesize(endian).into());
            (start, offset..offset + size, name)
        });
        segments.collect()
    }

    fn read_chains<Mach: MachHeader<Endian = Endianness>>(
        &mut self,
        macho: &MachOFile<'_, Mach>,
        data: &object::macho::LinkeditDataCommand<Endianness>,
        bytes: &[u8],
    ) -> object::read::Result<()> {
        use object::read::macho::Fixup;
        let endian = macho.endian();
        let segments = Self::segments(macho);
        let text = segments.iter().find(|(_, _, name)| name == b"__TEXT");
        let base = text.map_or(0, |(address, _, _)| *address);
        let chains = data.chained_fixups(endian, bytes)?;
        let mut imports = Vec::new();
        let mut iterator = chains.imports(endian)?;
        while let Some(import) = iterator.next()? {
            let name = String::from_utf8_lossy(import.name).into_owned();
            imports.push((name, Self::library(import.dylib)));
        }
        let mut iterator = chains.segments(endian)?;
        while let Some(chain) = iterator.next()? {
            let Some((start, file, _)) = segments.get(chain.index() as usize) else {
                continue;
            };
            let data = bytes.get(file.start as usize..file.end as usize);
            let mut fixups = chain.fixups(endian, base, data.unwrap_or_default());
            while let Some((offset, fixup)) = fixups.next()? {
                match fixup {
                    Fixup::Rebase(to) => {
                        // The top byte is a tag.
                        let target = to.target_offset & 0x00ff_ffff_ffff_ffff;
                        self.pointers
                            .push((start + offset, base.wrapping_add(target)));
                    }
                    Fixup::Bind(to) => {
                        if let Some((name, library)) = imports.get(to.ordinal as usize) {
                            self.binds.push((start + offset, name.clone(), *library));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn read_binds<Mach: MachHeader<Endian = Endianness>>(
        &mut self,
        macho: &MachOFile<'_, Mach>,
        info: &object::macho::DyldInfoCommand<Endianness>,
        bytes: &[u8],
    ) -> object::read::Result<()> {
        let endian = macho.endian();
        let segments = Self::segments(macho);
        let word = if macho.is_64() { 8 } else { 4 };
        let tables = [
            info.binds(endian, bytes, word),
            info.lazy_binds(endian, bytes, word),
            info.weak_binds(endian, bytes, word),
        ];
        for mut table in tables.into_iter().flatten() {
            while let Some(bind) = table.next()? {
                let Some((start, _, _)) = segments.get(usize::from(bind.segment_index)) else {
                    continue;
                };
                let name = String::from_utf8_lossy(bind.symbol).into_owned();
                let place = start.wrapping_add(bind.segment_offset);
                self.binds.push((place, name, Self::library(bind.dylib)));
            }
        }
        Ok(())
    }
}

fn unsupported() -> CoreError {
    CoreError::LoadFailed("Mirage cannot read programs for this processor yet".into())
}

fn read_pointer(bytes: &[u8], size: usize, big: bool) -> Option<Address> {
    let bytes = bytes.get(..size)?;
    Some(match size {
        4 if big => u64::from(u32::from_be_bytes(bytes.try_into().ok()?)),
        _ if big => u64::from_be_bytes(bytes.try_into().ok()?),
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
/// Compilers number string literals: `$.str.1`, `l_.str`, `.L.str.2`.
pub fn is_unnamed_text(name: &str) -> bool {
    name.trim_start_matches(['$', '.', 'L', 'l', '_'])
        .strip_prefix("str")
        .is_some_and(|rest| rest.bytes().all(|b| b == b'.' || b.is_ascii_digit()))
        && name.contains(".str")
}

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

/// The processors a universal binary has code for. Empty for other files.
fn slices(bytes: &[u8]) -> Vec<ArchKind> {
    fn kinds<F: FatArch>(arches: &[F]) -> Vec<ArchKind> {
        arches.iter().map(|a| map_arch(a.architecture())).collect()
    }
    if let Ok(fat) = MachOFatFile32::parse(bytes) {
        kinds(fat.arches())
    } else if let Ok(fat) = MachOFatFile64::parse(bytes) {
        kinds(fat.arches())
    } else {
        Vec::new()
    }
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
