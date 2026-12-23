//! Lays out object files and static libraries as if they were one linked program.
//!
//! Every member of a library ends up in the same address space, so calls between members lead
//! somewhere. What no member defines gets an address of its own at the end.

use std::collections::{BTreeMap, HashMap};

use mirage_core::{Address, CoreError, CoreResult};
use object::read::archive::ArchiveFile;
use object::read::coff::{ImportFile, ImportName};
use object::{
    Architecture, File, Object, ObjectSection, ObjectSymbol, Relocation, RelocationFlags,
    RelocationKind, RelocationTarget, SectionIndex, SectionKind, SymbolIndex, SymbolKind,
};

/// Where the first byte goes. Far enough from zero that small numbers are no addresses.
const BASE: Address = 0x10_0000;
/// The same for processors that can only count to 65535.
const SMALL_BASE: Address = 0x1000;
/// AVR keeps data in a memory of its own, which files put here.
const AVR_DATA: Address = 0x80_0100;
/// Room for each symbol that is defined elsewhere.
const EXTERN_SIZE: u64 = 16;
/// Libraries larger than this are not something to open in one piece.
const LARGEST: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Code,
    Constants,
    Data,
    Zeros,
    Table,
    Extern,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Self::Code => ".text",
            Self::Constants => ".rodata",
            Self::Data => ".data",
            Self::Zeros => ".bss",
            Self::Table => ".got",
            Self::Extern => "extern",
        }
    }
}

#[derive(Debug)]
pub struct Symbol {
    pub name: String,
    pub address: Address,
    pub size: u64,
    pub is_function: bool,
    pub is_global: bool,
    /// The library member that defines it.
    pub member: usize,
}

#[derive(Debug)]
pub struct Extern {
    pub name: String,
    pub address: Address,
    pub library: Option<String>,
    /// Windows code reaches imports through a pointer named `__imp_…`.
    pub is_pointer: bool,
}

#[derive(Default)]
pub struct Linked {
    /// Address of the first byte.
    pub base: Address,
    pub bytes: Vec<u8>,
    pub parts: Vec<(Part, Address, u64)>,
    pub symbols: Vec<Symbol>,
    pub externs: Vec<Extern>,
    /// Pointers in data, and where they lead.
    pub pointers: Vec<(Address, Address)>,
    pub members: Vec<String>,
    /// Registers with one value in all of the code.
    pub fixed: Vec<(&'static str, u64)>,
    /// Places in code that relocations changed, for making library signatures.
    pub patched: Vec<std::ops::Range<Address>>,
    /// Debug sections of each member, with relocations applied.
    pub debug: Vec<HashMap<String, Vec<u8>>>,
}

struct Placed {
    address: Address,
    old: Address,
}

struct Member<'a> {
    file: File<'a>,
    sections: HashMap<SectionIndex, Placed>,
    common: HashMap<SymbolIndex, Address>,
}

pub fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The files inside a library, as names and contents.
pub fn members(bytes: &[u8]) -> CoreResult<Vec<(String, &[u8])>> {
    let failed = |err: object::Error| CoreError::LoadFailed(format!("damaged library: {err}"));
    let archive = ArchiveFile::parse(bytes).map_err(failed)?;
    if archive.is_thin() {
        return Err(CoreError::LoadFailed(
            "This library only lists other files. Open those instead.".into(),
        ));
    }
    let mut out = Vec::new();
    for member in archive.members() {
        let member = member.map_err(failed)?;
        let name = String::from_utf8_lossy(member.name()).into_owned();
        let short = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
        out.push((short, member.data(bytes).map_err(failed)?));
    }
    Ok(out)
}

pub fn link(inputs: &[(String, &[u8])]) -> CoreResult<Linked> {
    let mut out = Linked::default();
    let mut found = Vec::new();
    let mut imports: BTreeMap<String, String> = BTreeMap::new();
    let mut wanted = None;
    for (name, bytes) in inputs {
        if let Ok(import) = ImportFile::parse(*bytes) {
            let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
            let function = match import.import() {
                ImportName::Name(name) => text(name),
                ImportName::Ordinal(_) => text(import.symbol()),
            };
            imports.insert(function, text(import.dll()));
            continue;
        }
        // Libraries also hold indexes, version files and members for link-time optimization.
        let Ok(file) = File::parse(*bytes) else {
            continue;
        };
        if *wanted.get_or_insert(file.architecture()) != file.architecture() {
            continue;
        }
        out.members.push(name.clone());
        found.push(Member {
            file,
            sections: HashMap::new(),
            common: HashMap::new(),
        });
    }
    if found.is_empty() && imports.is_empty() {
        return Err(CoreError::LoadFailed(
            "There is no machine code in this library".into(),
        ));
    }
    out.base = match wanted {
        Some(Architecture::Avr | Architecture::Msp430) => SMALL_BASE,
        _ => BASE,
    };
    Linker {
        members: found,
        imports,
        arch: wanted.unwrap_or(Architecture::Unknown),
        globals: HashMap::new(),
        externs: BTreeMap::new(),
        table: BTreeMap::new(),
        table_base: 0,
        out,
    }
    .run()
}

struct Linker<'a> {
    members: Vec<Member<'a>>,
    imports: BTreeMap<String, String>,
    arch: Architecture,
    globals: HashMap<String, Address>,
    externs: BTreeMap<String, Address>,
    table_base: Address,
    /// Address to the slot in the global offset table that holds it.
    table: BTreeMap<Address, Address>,
    out: Linked,
}

fn part(kind: SectionKind) -> Option<Part> {
    Some(match kind {
        SectionKind::Text => Part::Code,
        SectionKind::ReadOnlyData
        | SectionKind::ReadOnlyDataWithRel
        | SectionKind::ReadOnlyString => Part::Constants,
        SectionKind::Data | SectionKind::Tls | SectionKind::TlsVariables => Part::Data,
        SectionKind::UninitializedData | SectionKind::UninitializedTls => Part::Zeros,
        _ => return None,
    })
}

fn part_of<'d>(section: &impl ObjectSection<'d>) -> Option<Part> {
    match section.name().unwrap_or("") {
        // Tables of addresses that only the loader writes.
        ".got2" | ".toc" => Some(Part::Constants),
        name if name.starts_with(".data.rel.ro") => Some(Part::Constants),
        _ => part(section.kind()),
    }
}

/// Global pointers point this far into their table, so that both directions are in reach.
const MIPS_BIAS: u64 = 0x7ff0;
const TOC_BIAS: u64 = 0x8000;
/// Names that the linker itself gives a meaning to.
const LINKER_NAMES: [&str; 3] = [".TOC.", "_GLOBAL_OFFSET_TABLE_", "_gp_disp"];

fn align(value: u64, to: u64) -> u64 {
    value.next_multiple_of(to.clamp(1, 1 << 16))
}

fn return_instruction(arch: Architecture, big: bool) -> &'static [u8] {
    match arch {
        Architecture::I386 | Architecture::X86_64 => &[0xc3],
        Architecture::Aarch64 => &[0xc0, 0x03, 0x5f, 0xd6],
        Architecture::Arm => &[0x1e, 0xff, 0x2f, 0xe1],
        Architecture::Mips | Architecture::Mips64 if big => &[0x03, 0xe0, 0, 8, 0, 0, 0, 0],
        Architecture::Mips | Architecture::Mips64 => &[8, 0, 0xe0, 0x03, 0, 0, 0, 0],
        Architecture::PowerPc | Architecture::PowerPc64 if big => &[0x4e, 0x80, 0, 0x20],
        Architecture::PowerPc | Architecture::PowerPc64 => &[0x20, 0, 0x80, 0x4e],
        Architecture::Riscv32 | Architecture::Riscv64 => &[0x67, 0x80, 0, 0],
        Architecture::LoongArch32 | Architecture::LoongArch64 => &[0x20, 0, 0, 0x4c],
        _ => &[],
    }
}

impl Linker<'_> {
    fn run(mut self) -> CoreResult<Linked> {
        let word = self.word();
        let mut at = self.out.base;
        let page = if self.word() == 2 { 0x100 } else { 0x1000 };
        let is_avr = self.arch == Architecture::Avr;
        let start_of = |part: Part, at: u64, out: &mut Linked| {
            let start = match part {
                Part::Constants if is_avr => AVR_DATA,
                _ => align(at, page),
            };
            out.parts.push((part, start, 0));
            start
        };
        for part_ in [Part::Code, Part::Constants, Part::Data, Part::Zeros] {
            at = start_of(part_, at, &mut self.out);
            for member in &mut self.members {
                for section in member.file.sections() {
                    if part_of(&section) != Some(part_) || section.size() == 0 {
                        continue;
                    }
                    at = align(at, section.align());
                    let placed = Placed {
                        address: at,
                        old: section.address(),
                    };
                    member.sections.insert(section.index(), placed);
                    at += section.size();
                }
                if part_ == Part::Zeros {
                    for symbol in member.file.symbols().filter(|s| s.is_common()) {
                        at = align(at, word);
                        member.common.insert(symbol.index(), at);
                        at += symbol.size().max(1);
                    }
                }
            }
            self.close(at);
            if at - self.out.base > LARGEST {
                return Err(CoreError::LoadFailed("This library is too large".into()));
            }
        }
        self.collect_symbols();

        // Half of the relocations may want a slot in the table. Only then is its size known.
        at = start_of(Part::Table, at, &mut self.out);
        self.table_base = at;
        self.settle_linker_names();
        for address in self.table_targets() {
            self.table.insert(address, at);
            at += word;
        }
        self.close(at);
        let externs = start_of(Part::Extern, at, &mut self.out);
        debug_assert_eq!(externs, self.extern_base(self.table.len()));
        self.settle_externs(externs);
        self.close(externs + self.externs.len() as u64 * EXTERN_SIZE);

        let end = externs + self.externs.len() as u64 * EXTERN_SIZE;
        self.out.bytes = vec![0; (end - self.out.base) as usize];
        self.copy_sections();
        for &address in self.externs.values() {
            // Code that jumps there conditionally needs something to end at.
            let at = self.offset(address);
            let code = return_instruction(self.arch, self.is_big_endian());
            self.out.bytes[at..at + code.len()].copy_from_slice(code);
        }
        for (&target, &slot) in &self.table.clone() {
            self.write(slot, target, word as u8);
            self.out.pointers.push((slot, target));
        }
        self.relocate();
        self.out.parts.retain(|part| part.2 > 0);
        self.out.pointers.sort_unstable();
        self.out.pointers.dedup_by_key(|p| p.0);
        self.out.patched.sort_unstable_by_key(|r| r.start);
        Ok(self.out)
    }

    fn close(&mut self, end: Address) {
        let last = self.out.parts.last_mut().expect("a part was started");
        last.2 = end - last.1;
    }

    fn word(&self) -> u64 {
        if self.out.base == SMALL_BASE {
            return 2;
        }
        let wide = self.members.first().is_none_or(|m| m.file.is_64());
        if wide { 8 } else { 4 }
    }

    fn is_big_endian(&self) -> bool {
        self.members
            .first()
            .is_some_and(|m| !m.file.is_little_endian())
    }

    fn offset(&self, address: Address) -> usize {
        (address - self.out.base) as usize
    }

    fn write(&mut self, address: Address, value: u64, size: u8) {
        let big = self.is_big_endian();
        let size = usize::from(size);
        let at = self.offset(address);
        if let Some(place) = self.out.bytes.get_mut(at..at + size) {
            put(place, value, big);
        }
    }

    fn collect_symbols(&mut self) {
        for (n, member) in self.members.iter().enumerate() {
            for symbol in member.file.symbols() {
                let Ok(name) = symbol.name() else { continue };
                if name.is_empty() || symbol.is_undefined() {
                    continue;
                }
                let Some(address) = member.address_of(&symbol) else {
                    continue;
                };
                if symbol.is_global() {
                    let known = self.globals.entry(name.to_string()).or_insert(address);
                    if !symbol.is_weak() && symbol.kind() != SymbolKind::Section {
                        *known = address;
                    }
                }
                let in_code = symbol
                    .section_index()
                    .and_then(|index| member.file.section_by_index(index).ok())
                    .is_some_and(|section| section.kind() == SectionKind::Text);
                let is_marker = (name.starts_with(['$', '.']) && !name.starts_with(".refptr"))
                    || crate::image::is_unnamed_text(name)
                    || name.starts_with("ltmp");
                let is_label = symbol.kind() == SymbolKind::Label && !in_code;
                if is_marker
                    || is_label
                    || matches!(symbol.kind(), SymbolKind::Section | SymbolKind::File)
                {
                    continue;
                }
                self.out.symbols.push(Symbol {
                    name: name.to_string(),
                    address,
                    size: symbol.size(),
                    is_function: in_code,
                    is_global: symbol.is_global(),
                    member: n,
                });
            }
            for symbol in member.file.symbols().filter(|s| s.is_undefined()) {
                if let Ok(name) = symbol.name()
                    && !name.is_empty()
                {
                    self.externs.insert(name.to_string(), 0);
                }
            }
        }
        for name in self.imports.keys() {
            self.externs.insert(name.clone(), 0);
        }
        self.externs.retain(|name, _| {
            !self.globals.contains_key(name) && !LINKER_NAMES.contains(&name.as_str())
        });
    }

    fn settle_linker_names(&mut self) {
        self.globals
            .insert("_GLOBAL_OFFSET_TABLE_".into(), self.table_base);
        match self.arch {
            Architecture::Mips | Architecture::Mips64 => {
                self.out.fixed.push(("gp", self.table_base + MIPS_BIAS));
            }
            Architecture::PowerPc64 => {
                let start = self
                    .members
                    .iter()
                    .flat_map(|member| {
                        let section = member.file.section_by_name(".toc")?;
                        Some(member.sections.get(&section.index())?.address)
                    })
                    .min();
                let toc = start.unwrap_or(self.table_base) + TOC_BIAS;
                self.globals.insert(".TOC.".into(), toc);
                self.out.fixed.push(("r2", toc));
            }
            _ => {}
        }
    }

    /// What the table holds for a symbol. MIPS code reaches its own data through entries for the
    /// 64 KB page it is in.
    fn entry_for<'d>(&self, symbol: &impl ObjectSymbol<'d>, address: Address) -> Address {
        let is_mips = matches!(self.arch, Architecture::Mips | Architecture::Mips64);
        match is_mips && !symbol.is_global() {
            true => address.wrapping_add(0x8000) & !0xffff,
            false => address,
        }
    }

    fn extern_base(&self, slots: usize) -> Address {
        let table = self
            .out
            .parts
            .iter()
            .find(|p| p.0 == Part::Table)
            .map_or(BASE, |p| p.1);
        let page = if self.word() == 2 { 0x100 } else { 0x1000 };
        align(table + slots as u64 * self.word(), page)
    }

    fn settle_externs(&mut self, base: Address) {
        for (n, (name, address)) in self.externs.iter_mut().enumerate() {
            *address = base + n as u64 * EXTERN_SIZE;
            let bare = name.strip_prefix("__imp_");
            let library = self
                .imports
                .get(bare.unwrap_or(name))
                .or_else(|| self.imports.get(name.trim_start_matches('_')));
            self.out.externs.push(Extern {
                name: bare.unwrap_or(name).to_string(),
                address: *address,
                library: library.cloned(),
                is_pointer: bare.is_some(),
            });
        }
    }

    /// Everything reached through the global offset table. Addresses of externs depend on how
    /// large the table gets, so the count comes first.
    fn table_targets(&self) -> Vec<Address> {
        let mut names = Vec::new();
        for (n, member) in self.members.iter().enumerate() {
            for section in member.file.sections() {
                if !member.sections.contains_key(&section.index()) {
                    continue;
                }
                for (_, relocation) in section.relocations() {
                    if needs_table(self.arch, &relocation)
                        && let RelocationTarget::Symbol(index) = relocation.target()
                    {
                        names.push((n, index));
                    }
                }
            }
        }
        let mut slots: std::collections::BTreeSet<Result<Address, String>> = Default::default();
        for &(n, index) in &names {
            let member = &self.members[n];
            let Ok(symbol) = member.file.symbol_by_index(index) else {
                continue;
            };
            let name = symbol.name().unwrap_or("");
            slots.insert(match self.externs.contains_key(name) {
                true if symbol.is_undefined() => Err(name.to_string()),
                _ => {
                    let address = self.symbol(member, index).unwrap_or(0);
                    Ok(self.entry_for(&symbol, address))
                }
            });
        }
        let base = self.extern_base(slots.len());
        let order: Vec<String> = self.externs.keys().cloned().collect();
        slots
            .into_iter()
            .map(|slot| match slot {
                Ok(address) => address,
                Err(name) => {
                    let n = order.binary_search(&name).unwrap_or(0);
                    base + n as u64 * EXTERN_SIZE
                }
            })
            .collect()
    }

    fn symbol(&self, member: &Member<'_>, index: SymbolIndex) -> Option<Address> {
        let symbol = member.file.symbol_by_index(index).ok()?;
        if !symbol.is_undefined()
            && let Some(address) = member.address_of(&symbol)
        {
            // A strong definition in another member replaces a weak one.
            let name = symbol.name().unwrap_or("");
            return Some(match self.globals.get(name) {
                Some(&global) if symbol.is_weak() => global,
                _ => address,
            });
        }
        let name = symbol.name().ok()?;
        if name == "_gp_disp" {
            return Some(0);
        }
        self.globals
            .get(name)
            .or_else(|| self.externs.get(name))
            .copied()
    }

    fn copy_sections(&mut self) {
        for member in &self.members {
            for (index, placed) in &member.sections {
                let Ok(section) = member.file.section_by_index(*index) else {
                    continue;
                };
                if let Ok(data) = section.uncompressed_data() {
                    let at = self.offset(placed.address);
                    if let Some(place) = self.out.bytes.get_mut(at..at + data.len()) {
                        place.copy_from_slice(&data);
                    }
                }
            }
        }
    }

    fn relocate(&mut self) {
        let word = self.word();
        let is_macho = self
            .members
            .first()
            .is_some_and(|m| matches!(m.file, File::MachO32(_) | File::MachO64(_)));
        for n in 0..self.members.len() {
            let mut debug = HashMap::new();
            let member = &self.members[n];
            for section in member.file.sections() {
                let name = section.name().unwrap_or("").to_string();
                let placed = member.sections.get(&section.index());
                let is_debug = name.starts_with(".debug") || name.starts_with("__debug");
                if placed.is_none() && !is_debug {
                    continue;
                }
                let mut data = match placed {
                    Some(_) if part_of(&section) == Some(Part::Zeros) => continue,
                    _ => match section.uncompressed_data() {
                        Ok(data) => data.into_owned(),
                        Err(_) => continue,
                    },
                };
                let base = placed.map_or(0, |p| p.address);
                let is_code = section.kind() == SectionKind::Text;
                let mut high = HashMap::new();
                for (offset, relocation) in section.relocations() {
                    let target = match relocation.target() {
                        RelocationTarget::Symbol(index) => self.symbol(member, index),
                        // Mach-O addends of sections are addresses in the object file.
                        RelocationTarget::Section(index) => {
                            Some(match member.sections.get(&index) {
                                Some(p) if is_macho => p.address.wrapping_sub(p.old),
                                Some(p) => p.address,
                                None => 0,
                            })
                        }
                        _ => Some(0),
                    };
                    // Debug sections point into each other. They stay where they are.
                    let target = target.or_else(|| match relocation.target() {
                        RelocationTarget::Symbol(index) if is_debug => {
                            let symbol = member.file.symbol_by_index(index).ok()?;
                            Some(symbol.address())
                        }
                        _ => None,
                    });
                    let Some(mut target) = target else { continue };
                    let symbol = match relocation.target() {
                        RelocationTarget::Symbol(index) => member.file.symbol_by_index(index).ok(),
                        _ => None,
                    };
                    let is_low = matches!(types(&relocation).0, Some(6));
                    if symbol.as_ref().is_some_and(|s| s.name() == Ok("_gp_disp")) {
                        let from = (base + offset).wrapping_sub(if is_low { 4 } else { 0 });
                        target = (self.table_base + MIPS_BIAS).wrapping_sub(from);
                    }
                    if is_macho
                        && self.arch == Architecture::X86_64
                        && matches!(relocation.target(), RelocationTarget::Section(_))
                        && relocation.kind() == RelocationKind::Relative
                    {
                        // The stored distance counts from where the code was before.
                        let old = section.address() + offset;
                        target = target
                            .wrapping_add(old)
                            .wrapping_add_signed(-relocation.addend());
                    }
                    let entry = symbol
                        .as_ref()
                        .map_or(target, |symbol| self.entry_for(symbol, target));
                    let subtracted = relocation
                        .subtractor()
                        .map_or(0, |index| self.symbol(member, index).unwrap_or(0));
                    let mut place = Site {
                        arch: self.arch,
                        big: self.is_big_endian(),
                        data: &mut data,
                        offset: offset as usize,
                        address: base + offset,
                        target,
                        subtracted,
                        slot: self.table.get(&entry).copied(),
                        table: self.table_base,
                        toc: self.globals.get(".TOC.").copied().unwrap_or(0),
                        base: self.out.base,
                        high: &mut high,
                    };
                    let done = place.apply(&relocation);
                    if let Some(size) = done
                        && placed.is_some()
                    {
                        let at = base + offset;
                        if is_code {
                            let (before, after) = rewritten(self.arch, &relocation);
                            let end = at + size as u64 + after;
                            self.out.patched.push(at - before..end);
                        } else if size as u64 == word && relocation.subtractor().is_none() {
                            let value = take(
                                data.get(offset as usize..offset as usize + size)
                                    .unwrap_or(&[]),
                                self.is_big_endian(),
                            );
                            self.out.pointers.push((at, value));
                        }
                    }
                }
                match placed {
                    Some(_) => {
                        let at = self.offset(base);
                        if let Some(place) = self.out.bytes.get_mut(at..at + data.len()) {
                            place.copy_from_slice(&data);
                        }
                    }
                    None => {
                        let name = name.replacen("__", ".", 1);
                        debug.insert(name, data);
                    }
                }
            }
            self.out.debug.push(debug);
        }
    }
}

impl Member<'_> {
    fn address_of<'d>(&self, symbol: &impl ObjectSymbol<'d>) -> Option<Address> {
        if let Some(&address) = self.common.get(&symbol.index()) {
            return Some(address);
        }
        let placed = self.sections.get(&symbol.section_index()?)?;
        Some(placed.address + symbol.address().wrapping_sub(placed.old))
    }
}

fn needs_table(arch: Architecture, relocation: &Relocation) -> bool {
    if matches!(
        relocation.kind(),
        RelocationKind::Got | RelocationKind::GotRelative
    ) {
        return true;
    }
    let (elf, macho) = types(relocation);
    match arch {
        Architecture::Aarch64 => matches!(elf, Some(311 | 312)) || matches!(macho, Some(5 | 6)),
        Architecture::Riscv32 | Architecture::Riscv64 => elf == Some(20),
        Architecture::LoongArch32 | Architecture::LoongArch64 => matches!(elf, Some(75 | 76)),
        Architecture::Arm => elf == Some(96),
        Architecture::Mips | Architecture::Mips64 => matches!(elf, Some(9 | 11)),
        Architecture::I386 => matches!(elf, Some(3 | 43)),
        _ => false,
    }
}

/// Linkers also replace instructions around some places: loads from the table by the address
/// itself, and empty instructions after calls. Bytes before and after the place.
fn rewritten(arch: Architecture, relocation: &Relocation) -> (u64, u64) {
    match (arch, types(relocation).0) {
        (Architecture::X86_64, Some(42)) => (3, 0),
        (Architecture::X86_64, Some(41)) | (Architecture::I386, Some(43)) => (2, 0),
        (Architecture::PowerPc64, Some(10)) => (0, 4),
        _ => (0, 0),
    }
}

/// The raw relocation type, for ELF and for Mach-O.
fn types(relocation: &Relocation) -> (Option<u32>, Option<u32>) {
    match relocation.flags() {
        RelocationFlags::Elf { r_type } => (Some(r_type.0), None),
        RelocationFlags::MachO { r_type, .. } => (None, Some(u32::from(r_type.0))),
        _ => (None, None),
    }
}

fn put(place: &mut [u8], value: u64, big: bool) {
    let size = place.len().min(8);
    if big {
        place.copy_from_slice(&value.to_be_bytes()[8 - size..]);
    } else {
        place.copy_from_slice(&value.to_le_bytes()[..size]);
    }
}

fn take(place: &[u8], big: bool) -> u64 {
    let fold = |value: u64, byte: &u8| value << 8 | u64::from(*byte);
    if big {
        place.iter().fold(0, fold)
    } else {
        place.iter().rev().fold(0, fold)
    }
}

fn sign(value: u64, bits: u32) -> i64 {
    ((value << (64 - bits)) as i64) >> (64 - bits)
}

/// Loads and stores scale their offset by the size of what they move.
fn arm64_scale(word: u32) -> u32 {
    if word & 0x3b00_0000 != 0x3900_0000 {
        return 0;
    }
    match word >> 30 {
        0 if word & 0x0480_0000 == 0x0480_0000 => 4,
        scale => scale,
    }
}

/// One place that a relocation changes.
struct Site<'a> {
    arch: Architecture,
    big: bool,
    data: &'a mut [u8],
    offset: usize,
    address: Address,
    target: Address,
    subtracted: Address,
    /// Slot in the global offset table that holds the target.
    slot: Option<Address>,
    /// Start of that table.
    table: Address,
    /// What PowerPC code counts its data from.
    toc: Address,
    /// Address of the whole image.
    base: Address,
    /// Upper halves that a later relocation completes, by address.
    high: &'a mut HashMap<Address, u64>,
}

impl Site<'_> {
    fn get(&self, size: usize) -> Option<u64> {
        self.data
            .get(self.offset..self.offset + size)
            .map(|place| take(place, self.big))
    }

    fn set(&mut self, size: usize, value: u64) -> Option<usize> {
        let place = self.data.get_mut(self.offset..self.offset + size)?;
        put(place, value, self.big);
        Some(size)
    }

    /// Replaces the masked bits of a 32-bit instruction.
    fn bits(&mut self, mask: u32, value: u32) -> Option<usize> {
        let old = self.get(4)? as u32;
        self.set(4, u64::from(old & !mask | value & mask))
    }

    /// Returns how many bytes changed.
    fn apply(&mut self, relocation: &Relocation) -> Option<usize> {
        let (elf, macho) = types(relocation);
        if let Some(kind) = elf {
            let done = match self.arch {
                Architecture::Aarch64 => self.arm64(kind, relocation.addend()),
                Architecture::Arm => self.arm(kind, relocation),
                Architecture::Riscv32 | Architecture::Riscv64 => {
                    self.riscv(kind, relocation.addend())
                }
                Architecture::Mips => self.mips(kind, relocation),
                Architecture::PowerPc | Architecture::PowerPc64 => {
                    self.powerpc(kind, relocation.addend())
                }
                Architecture::LoongArch32 | Architecture::LoongArch64 => {
                    self.loongarch(kind, relocation.addend())
                }
                Architecture::I386 if matches!(kind, 3 | 9 | 10 | 43) => {
                    let addend = sign(self.get(4)?, 32) + relocation.addend();
                    let from = match kind {
                        9 => self.target.wrapping_sub(self.table),
                        10 => self.table.wrapping_sub(self.address),
                        _ => self.slot?.wrapping_sub(self.table),
                    };
                    self.set(4, from.wrapping_add_signed(addend))
                }
                Architecture::Avr => self.avr(kind, relocation.addend()),
                Architecture::Msp430 => {
                    let value = self.target.wrapping_add_signed(relocation.addend());
                    let distance = value.wrapping_sub(self.address) as i64;
                    match kind {
                        1 => self.set(4, value),
                        // Jumps count words from the next instruction.
                        2 => {
                            let old = self.get(2)?;
                            self.set(2, old & !0x3ff | (((distance - 2) >> 1) as u64 & 0x3ff))
                        }
                        4 | 6 => self.set(2, distance as u64),
                        3 | 5 => self.set(2, value),
                        _ => None,
                    }
                }
                Architecture::Bpf if kind == 1 => {
                    // A 64-bit immediate split over two instruction slots.
                    let value = self.target.wrapping_add_signed(relocation.addend());
                    let at = self.offset;
                    put(
                        self.data.get_mut(at + 4..at + 8)?,
                        value & 0xffff_ffff,
                        self.big,
                    );
                    put(self.data.get_mut(at + 12..at + 16)?, value >> 32, self.big);
                    Some(16)
                }
                _ => None,
            };
            if done.is_some() {
                return done;
            }
        }
        if let (Architecture::Aarch64, Some(kind)) = (self.arch, macho) {
            let addend = relocation.addend();
            match kind {
                2 => return self.arm64(283, addend),
                3 => return self.arm64(275, addend),
                4 => return self.arm64_low(self.target.wrapping_add_signed(addend)),
                5 => return self.arm64(311, addend),
                6 => return self.arm64(312, addend),
                _ => {}
            }
        }
        if let RelocationFlags::Coff { typ } = relocation.flags()
            && self.arch == Architecture::Aarch64
        {
            // The instructions hold the distance from the symbol until then.
            let word = self.get(4)? as u32;
            let within = match typ.0 {
                4 => sign(u64::from((word >> 5 & 0x7_ffff) << 2 | word >> 29 & 3), 21),
                6 | 7 => i64::from(word >> 10 & 0xfff) << arm64_scale(word),
                _ => 0,
            };
            match typ.0 {
                3 => return self.arm64(283, 0),
                4 => return self.arm64(275, within),
                6 | 7 => return self.arm64_low(self.target.wrapping_add_signed(within)),
                _ => {}
            }
        }
        self.plain(relocation)
    }

    /// Whole numbers, as every format has them in data and x86 has them everywhere.
    fn plain(&mut self, relocation: &Relocation) -> Option<usize> {
        let size = usize::from(relocation.size()) / 8;
        if !matches!(size, 1 | 2 | 4 | 8) {
            return None;
        }
        let implicit = if relocation.has_implicit_addend() {
            sign(self.get(size)?, size as u32 * 8)
        } else {
            0
        };
        let addend = relocation.addend().wrapping_add(implicit);
        let value = match relocation.kind() {
            RelocationKind::Absolute => self
                .target
                .wrapping_sub(self.subtracted)
                .wrapping_add_signed(addend),
            RelocationKind::Relative | RelocationKind::PltRelative => self
                .target
                .wrapping_add_signed(addend)
                .wrapping_sub(self.address),
            RelocationKind::GotRelative => self
                .slot?
                .wrapping_add_signed(addend)
                .wrapping_sub(self.address),
            RelocationKind::ImageOffset => self
                .target
                .wrapping_add_signed(addend)
                .wrapping_sub(self.base),
            RelocationKind::SectionOffset => addend as u64,
            _ => return None,
        };
        self.set(size, value)
    }

    fn arm64_low(&mut self, value: u64) -> Option<usize> {
        let word = self.get(4)? as u32;
        let scale = arm64_scale(word);
        self.bits(0xfff << 10, (((value & 0xfff) >> scale) as u32) << 10)
    }

    fn arm64(&mut self, kind: u32, addend: i64) -> Option<usize> {
        let value = self.target.wrapping_add_signed(addend);
        let distance = |to: u64| to.wrapping_sub(self.address);
        let page = |to: u64| (to & !0xfff).wrapping_sub(self.address & !0xfff) >> 12;
        let split = |pages: u64| ((pages & 3) << 29 | (pages >> 2 & 0x7_ffff) << 5) as u32;
        match kind {
            // ADR, ADRP and the low half of an address.
            274 => self.bits(0x60ff_ffe0, split(distance(value))),
            275 | 276 => self.bits(0x60ff_ffe0, split(page(value))),
            277 | 278 | 284 | 285 | 286 | 299 => self.arm64_low(value),
            // Branches.
            279 => self.bits(0x3fff << 5, ((distance(value) >> 2) as u32) << 5),
            280 => self.bits(0x7_ffff << 5, ((distance(value) >> 2) as u32) << 5),
            282 | 283 => self.bits(0x3ff_ffff, (distance(value) >> 2) as u32),
            // Through the table.
            311 => self.bits(0x60ff_ffe0, split(page(self.slot?))),
            312 => self.arm64_low(self.slot?),
            _ => None,
        }
    }

    fn avr(&mut self, kind: u32, addend: i64) -> Option<usize> {
        let value = self.target.wrapping_add_signed(addend);
        let distance = value.wrapping_sub(self.address) as i64 - 2;
        // Immediates are split around the register number.
        let mut immediate = |value: u64| {
            let old = self.get(2)?;
            self.set(2, old & !0x0f0f | (value & 0xf0) << 4 | value & 0x0f)
        };
        match kind {
            1 | 4 | 20 => self.set(if kind == 1 { 4 } else { 2 }, value),
            2 | 3 => {
                let (mask, shift) = if kind == 2 { (0x7f, 3) } else { (0xfff, 0) };
                let old = self.get(2)?;
                let words = (distance >> 1) as u64 & mask;
                self.set(2, old & !(mask << shift) | words << shift)
            }
            5 => self.set(2, value >> 1),
            6 => immediate(value),
            7 => immediate(value >> 8),
            8 => immediate(value >> 16),
            9 => immediate(value.wrapping_neg()),
            10 => immediate(value.wrapping_neg() >> 8),
            12 | 24 => immediate(value >> 1),
            13 | 25 => immediate(value >> 9),
            18 => {
                self.offset += 2;
                self.set(2, value >> 1)?;
                Some(4)
            }
            _ => None,
        }
    }

    fn arm(&mut self, kind: u32, relocation: &Relocation) -> Option<usize> {
        let implicit = relocation.has_implicit_addend();
        let given = relocation.addend();
        let word = self.get(4)? as u32;
        let to = |addend: i64| self.target.wrapping_add_signed(addend) as u32;
        let here = self.address as u32;
        // Thumb instructions are pairs of halfwords.
        let halves = self.big;
        let pair = |word: u32| if halves { word } else { word.rotate_left(16) };
        match kind {
            2 | 38 => self.set(
                4,
                u64::from(to(given + if implicit { i64::from(word as i32) } else { 0 })),
            ),
            3 | 96 => {
                let addend = given + if implicit { i64::from(word as i32) } else { 0 };
                let value = if kind == 96 {
                    (self.slot? as u32).wrapping_add(addend as u32)
                } else {
                    to(addend)
                };
                self.set(4, u64::from(value.wrapping_sub(here)))
            }
            42 => {
                let addend = given + if implicit { sign(word.into(), 31) } else { 0 };
                self.bits(0x7fff_ffff, to(addend).wrapping_sub(here))
            }
            1 | 27 | 28 | 29 => {
                let addend = given
                    + if implicit {
                        sign(word.into(), 24) << 2
                    } else {
                        0
                    };
                self.bits(0xff_ffff, to(addend).wrapping_sub(here) >> 2)
            }
            43..=46 => {
                let old = (word >> 4 & 0xf000) | (word & 0xfff);
                let mut value = to(given + if implicit { sign(old.into(), 16) } else { 0 });
                if kind >= 45 {
                    value = value.wrapping_sub(here);
                }
                if kind.is_multiple_of(2) {
                    value >>= 16;
                }
                self.bits(0xf_0fff, (value & 0xf000) << 4 | value & 0xfff)
            }
            47..=50 => {
                let word = pair(word);
                let old = (word >> 4 & 0xf000)
                    | (word >> 15 & 0x800)
                    | (word >> 4 & 0x700)
                    | (word & 0xff);
                let mut value = to(given + if implicit { sign(old.into(), 16) } else { 0 });
                if kind >= 49 {
                    value = value.wrapping_sub(here);
                }
                if kind.is_multiple_of(2) {
                    value >>= 16;
                }
                let bits = (value & 0xf000) << 4
                    | (value & 0x800) << 15
                    | (value & 0x700) << 4
                    | value & 0xff;
                self.set(4, u64::from(pair(word & !0x040f_70ff | bits)))
            }
            10 | 30 => {
                let word = pair(word);
                let s = word >> 26 & 1;
                let (i1, i2) = (!(word >> 13 ^ s) & 1, !(word >> 11 ^ s) & 1);
                let old = s << 24
                    | i1 << 23
                    | i2 << 22
                    | (word >> 16 & 0x3ff) << 12
                    | (word & 0x7ff) << 1;
                let addend = given + if implicit { sign(old.into(), 25) } else { 0 };
                let value = to(addend).wrapping_sub(here);
                let s = value >> 24 & 1;
                let (j1, j2) = (!(value >> 23 ^ s) & 1, !(value >> 22 ^ s) & 1);
                let bits = s << 26
                    | j1 << 13
                    | j2 << 11
                    | (value >> 12 & 0x3ff) << 16
                    | value >> 1 & 0x7ff;
                self.set(4, u64::from(pair(word & !0x07ff_2fff | bits)))
            }
            _ => None,
        }
    }

    fn riscv(&mut self, kind: u32, addend: i64) -> Option<usize> {
        let value = self.target.wrapping_add_signed(addend);
        let distance = value.wrapping_sub(self.address);
        let upper = |v: u64| (v.wrapping_add(0x800) as u32) & 0xffff_f000;
        let store = |v: u64| ((v as u32 >> 5 & 0x7f) << 25) | ((v as u32 & 0x1f) << 7);
        match kind {
            // Calls: AUIPC and JALR.
            18 | 19 => {
                self.bits(0xffff_f000, upper(distance))?;
                self.offset += 4;
                self.bits(0xfff0_0000, (distance as u32) << 20)?;
                self.offset -= 4;
                Some(8)
            }
            20 | 23 => {
                let to = if kind == 20 { self.slot? } else { value };
                let distance = to.wrapping_sub(self.address);
                self.high.insert(self.address, distance);
                self.bits(0xffff_f000, upper(distance))
            }
            // The low half refers to the instruction with the high half.
            24 | 25 => {
                let distance = *self.high.get(&self.target)?;
                match kind {
                    24 => self.bits(0xfff0_0000, (distance as u32) << 20),
                    _ => self.bits(0xfe00_0f80, store(distance)),
                }
            }
            26 => self.bits(0xffff_f000, upper(value)),
            27 => self.bits(0xfff0_0000, (value as u32) << 20),
            28 => self.bits(0xfe00_0f80, store(value)),
            16 => {
                let d = distance as u32;
                let bits = (d >> 12 & 1) << 31
                    | (d >> 5 & 0x3f) << 25
                    | (d >> 1 & 0xf) << 8
                    | (d >> 11 & 1) << 7;
                self.bits(0xfe00_0f80, bits)
            }
            17 => {
                let d = distance as u32;
                let bits = (d >> 20 & 1) << 31
                    | (d >> 1 & 0x3ff) << 21
                    | (d >> 11 & 1) << 20
                    | (d >> 12 & 0xff) << 12;
                self.bits(0xffff_f000, bits)
            }
            44 => {
                let d = distance as u32;
                let bits = (d >> 8 & 1) << 12
                    | (d >> 3 & 3) << 10
                    | (d >> 6 & 3) << 5
                    | (d >> 1 & 3) << 3
                    | (d >> 5 & 1) << 2;
                let old = self.get(2)? as u32;
                self.set(2, u64::from(old & !0x1c7c | bits))
            }
            45 => {
                let d = distance as u32;
                let bits = (d >> 11 & 1) << 12
                    | (d >> 4 & 1) << 11
                    | (d >> 8 & 3) << 9
                    | (d >> 10 & 1) << 8
                    | (d >> 6 & 1) << 7
                    | (d >> 7 & 1) << 6
                    | (d >> 1 & 7) << 3
                    | (d >> 5 & 1) << 2;
                let old = self.get(2)? as u32;
                self.set(2, u64::from(old & !0x1ffc | bits))
            }
            _ => None,
        }
    }

    fn mips(&mut self, kind: u32, relocation: &Relocation) -> Option<usize> {
        let implicit = relocation.has_implicit_addend();
        let given = relocation.addend();
        let word = self.get(4)? as u32;
        match kind {
            9 | 11 => {
                // The low half that follows belongs to this one, not to an earlier upper half.
                self.high.clear();
                let gp = self.table + MIPS_BIAS;
                self.bits(0xffff, self.slot?.wrapping_sub(gp) as u32)
            }
            4 => {
                let old = if implicit {
                    i64::from(word & 0x3ff_ffff) << 2
                } else {
                    0
                };
                let value = self.target.wrapping_add_signed(given + old);
                self.bits(0x3ff_ffff, (value >> 2) as u32)
            }
            5 => {
                // The low half carries the rest of the addend, so finish this one there.
                let old = if implicit {
                    u64::from(word & 0xffff) << 16
                } else {
                    given as u64
                };
                self.high.clear();
                self.high.insert(self.offset as u64, old);
                let value = self.target.wrapping_add(old).wrapping_add(0x8000);
                self.bits(0xffff, (value >> 16) as u32)
            }
            6 => {
                let old = if implicit {
                    sign((word & 0xffff).into(), 16)
                } else {
                    given
                };
                let value = self.target.wrapping_add_signed(old);
                if implicit && let Some((&offset, &high)) = self.high.iter().next() {
                    let whole = value.wrapping_add(high).wrapping_add(0x8000);
                    let here = std::mem::replace(&mut self.offset, offset as usize);
                    self.bits(0xffff, (whole >> 16) as u32);
                    self.offset = here;
                }
                self.bits(0xffff, value as u32)
            }
            _ => None,
        }
    }

    fn powerpc(&mut self, kind: u32, addend: i64) -> Option<usize> {
        let value = self.target.wrapping_add_signed(addend);
        let distance = value.wrapping_sub(self.address);
        let is_wide = self.arch == Architecture::PowerPc64;
        let from_toc = value.wrapping_sub(self.toc);
        match kind {
            47 | 48 if is_wide => self.set(2, from_toc),
            49 if is_wide => self.set(2, from_toc >> 16),
            50 if is_wide => self.set(2, from_toc.wrapping_add(0x8000) >> 16),
            // The low bits of these say which load it is.
            63 | 64 if is_wide => {
                let old = self.get(2)?;
                self.set(2, from_toc & 0xfffc | old & 3)
            }
            4 => self.set(2, value & 0xffff),
            5 => self.set(2, value >> 16 & 0xffff),
            6 => self.set(2, value.wrapping_add(0x8000) >> 16 & 0xffff),
            10 | 18 => self.bits(0x03ff_fffc, distance as u32),
            11 => self.bits(0xfffc, distance as u32),
            26 => self.set(4, distance),
            44 if self.arch == Architecture::PowerPc64 => self.set(8, distance),
            249 | 250 => self.set(2, distance),
            251 => self.set(2, distance >> 16),
            252 => self.set(2, distance.wrapping_add(0x8000) >> 16),
            _ => None,
        }
    }

    fn loongarch(&mut self, kind: u32, addend: i64) -> Option<usize> {
        let value = self.target.wrapping_add_signed(addend);
        let distance = value.wrapping_sub(self.address);
        let pages =
            |to: u64| (to.wrapping_add(0x800) & !0xfff).wrapping_sub(self.address & !0xfff) >> 12;
        match kind {
            66 => self.bits(0x03ff_ffff, {
                let words = (distance >> 2) as u32;
                (words & 0xffff) << 10 | words >> 16 & 0x3ff
            }),
            71 => self.bits(0x1ff_ffe0, (pages(value) as u32) << 5),
            72 => self.bits(0x3f_fc00, (value as u32) << 10),
            75 => self.bits(0x1ff_ffe0, (pages(self.slot?) as u32) << 5),
            76 => self.bits(0x3f_fc00, (self.slot? as u32) << 10),
            110 => {
                self.bits(
                    0x1ff_ffe0,
                    ((distance.wrapping_add(0x2_0000) >> 18) as u32) << 5,
                )?;
                self.offset += 4;
                self.bits(0x03ff_fc00, ((distance >> 2) as u32) << 10)?;
                self.offset -= 4;
                Some(8)
            }
            _ => None,
        }
    }
}
