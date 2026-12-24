//! DWARF, from ELF, Mach-O (including `.dSYM`) and MinGW-built PE files.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use gimli::{
    AttributeValue, DebuggingInformationEntry, EndianSlice, Operation, RunTimeEndian, UnitOffset,
    constants as dw,
};
use mirage_core::{CType, CoreError, CoreResult, Field, FuncSig, Param, TypeKind};
use object::{File, Object, ObjectSection};

use crate::debug::{DebugFunction, DebugGlobal, DebugInfo, DebugLocal, Storage};
use crate::demangle::readable;
use crate::image::Image;

type Slice<'a> = EndianSlice<'a, RunTimeEndian>;
type Entry<'a> = DebuggingInformationEntry<Slice<'a>>;

pub fn from_image(image: &Image) -> Option<DebugInfo> {
    if image.flat.is_some() {
        return from_members(image);
    }
    let file = File::parse(&image.bytes[..]).ok()?;
    file.section_by_name(".debug_info")
        .or_else(|| file.section_by_name("__debug_info"))?;
    read(&file, image).ok()
}

/// Members of a library each have debug information of their own.
fn from_members(image: &Image) -> Option<DebugInfo> {
    let mut out = DebugInfo::default();
    for sections in &image.debug {
        let section = |name: &str| sections.get(name).map(|data| Cow::Borrowed(&data[..]));
        if section(".debug_info").is_none() {
            continue;
        }
        if let Ok(info) = read_sections(section, !image.info.big_endian, image) {
            out.merge(info);
        }
    }
    out.lines.sort_unstable();
    Some(out)
}

pub fn from_file(path: &Path, image: &Image) -> CoreResult<DebugInfo> {
    let bytes = std::fs::read(path)?;
    let failed =
        |message: String| CoreError::LoadFailed(format!("'{}': {message}", path.display()));
    let bytes = crate::image::matching_slice(&bytes, image.info.arch).unwrap_or(bytes);
    let file = File::parse(&bytes[..]).map_err(|err| failed(err.to_string()))?;
    let id = |file: &File<'_>| {
        file.mach_uuid()
            .ok()
            .flatten()
            .map(|uuid| uuid.to_vec())
            .or_else(|| file.build_id().ok().flatten().map(<[u8]>::to_vec))
    };
    let ours = File::parse(&image.bytes[..]).ok().as_ref().and_then(id);
    if let (Some(theirs), Some(ours)) = (id(&file), ours)
        && theirs != ours
    {
        return Err(failed("these symbols belong to a different build".into()));
    }
    read(&file, image).map_err(|err| failed(err.to_string()))
}

/// File name in `.gnu_debuglink`.
pub fn debug_link(image: &Image) -> Option<String> {
    let file = File::parse(&image.bytes[..]).ok()?;
    let (name, _) = file.gnu_debuglink().ok()??;
    Some(String::from_utf8_lossy(name).into_owned())
}

fn read(file: &File<'_>, image: &Image) -> gimli::Result<DebugInfo> {
    let section = |name: &str| file.section_by_name(name)?.uncompressed_data().ok();
    read_sections(section, file.is_little_endian(), image)
}

fn read_sections<'d>(
    section: impl Fn(&str) -> Option<Cow<'d, [u8]>>,
    is_little_endian: bool,
    image: &Image,
) -> gimli::Result<DebugInfo> {
    let endian = if is_little_endian {
        RunTimeEndian::Little
    } else {
        RunTimeEndian::Big
    };
    let sections = gimli::DwarfSections::load(|id| {
        let data = section(id.name()).unwrap_or(Cow::Borrowed(&[][..]));
        Ok::<_, gimli::Error>(data)
    })?;
    let dwarf = sections.borrow(|data| EndianSlice::new(data, endian));
    let mut out = DebugInfo {
        format: "DWARF",
        ..DebugInfo::default()
    };
    let mut file_ids = HashMap::new();
    let mut units = dwarf.units();
    while let Some(header) = units.next()? {
        // One unreadable unit should not hide the others.
        let Ok(unit) = dwarf.unit(header) else {
            continue;
        };
        let _ = read_lines(&dwarf, &unit, &mut file_ids, &mut out);
        if let Ok(unit) = Unit::new(&dwarf, &unit, image) {
            unit.read(&mut out);
        }
    }
    out.lines.sort_unstable();
    out.lines.dedup_by_key(|(address, ..)| *address);
    out.functions.retain(|&address, _| image.is_code(address));
    out.globals.retain(|&address, _| image.is_mapped(address));
    Ok(out)
}

fn read_lines(
    dwarf: &gimli::Dwarf<Slice<'_>>,
    unit: &gimli::Unit<Slice<'_>>,
    ids: &mut HashMap<String, u32>,
    out: &mut DebugInfo,
) -> gimli::Result<()> {
    let Some(program) = unit.line_program.clone() else {
        return Ok(());
    };
    let text = |value| {
        dwarf
            .attr_string(unit, value)
            .map(|s| s.to_string_lossy().into_owned())
    };
    let mut local: HashMap<u64, u32> = HashMap::new();
    let mut rows = program.rows();
    let mut last = None;
    while let Some((header, row)) = rows.next_row()? {
        if row.address() == 0 {
            continue;
        }
        if row.end_sequence() {
            out.lines.push((row.address(), 0, 0));
            last = None;
            continue;
        }
        let Some(line) = row.line() else { continue };
        let file = match local.get(&row.file_index()) {
            Some(&id) => id,
            None => {
                let mut path = String::new();
                if let Some(entry) = row.file(header) {
                    if let Some(folder) = entry.directory(header).and_then(|d| text(d).ok()) {
                        path = folder;
                    }
                    let name = text(entry.path_name())?;
                    if name.starts_with('/') || path.is_empty() {
                        path = name;
                    } else {
                        path = format!("{path}/{name}");
                    }
                }
                let next = out.files.len() as u32;
                let id = *ids.entry(path.clone()).or_insert_with(|| {
                    out.files.push(path);
                    next
                });
                local.insert(row.file_index(), id);
                id
            }
        };
        let line = u32::try_from(line.get()).unwrap_or(0);
        if last != Some((file, line)) {
            out.lines.push((row.address(), file, line));
            last = Some((file, line));
        }
    }
    Ok(())
}

struct Unit<'d, 'a> {
    dwarf: &'d gimli::Dwarf<Slice<'a>>,
    unit: &'d gimli::Unit<Slice<'a>>,
    image: &'d Image,
    dies: Vec<Entry<'a>>,
    parents: Vec<usize>,
    children: Vec<Vec<usize>>,
    index: HashMap<UnitOffset, usize>,
    /// Go passes arguments in registers of its own choosing.
    has_c_abi: bool,
}

impl<'d, 'a> Unit<'d, 'a> {
    fn new(
        dwarf: &'d gimli::Dwarf<Slice<'a>>,
        unit: &'d gimli::Unit<Slice<'a>>,
        image: &'d Image,
    ) -> gimli::Result<Self> {
        let mut out = Self {
            dwarf,
            unit,
            image,
            dies: Vec::new(),
            parents: Vec::new(),
            children: Vec::new(),
            index: HashMap::new(),
            has_c_abi: true,
        };
        let mut stack: Vec<(isize, usize)> = Vec::new();
        let mut entries = unit.entries();
        while let Some(entry) = entries.next_dfs()? {
            let depth = entry.depth();
            while stack.last().is_some_and(|&(d, _)| d >= depth) {
                stack.pop();
            }
            let at = out.dies.len();
            let parent = stack.last().map_or(0, |&(_, parent)| parent);
            if at > 0 {
                out.children[parent].push(at);
            }
            out.index.insert(entry.offset(), at);
            out.parents.push(parent);
            out.children.push(Vec::new());
            out.dies.push(entry.clone());
            stack.push((depth, at));
        }
        if let Some(root) = out.dies.first()
            && let Some(AttributeValue::Language(language)) = root.attr_value(dw::DW_AT_language)
        {
            out.has_c_abi = language != dw::DW_LANG_Go;
        }
        Ok(out)
    }

    fn read(&self, out: &mut DebugInfo) {
        for at in 0..self.dies.len() {
            match self.dies[at].tag {
                dw::DW_TAG_subprogram => self.function(at, out),
                dw::DW_TAG_variable => self.global(at, out),
                dw::DW_TAG_structure_type
                | dw::DW_TAG_class_type
                | dw::DW_TAG_union_type
                | dw::DW_TAG_enumeration_type
                | dw::DW_TAG_typedef
                    if self.dies[at].attr(dw::DW_AT_name).is_some() =>
                {
                    self.type_at(at, "", out, 0);
                }
                _ => {}
            }
        }
    }

    fn string(&self, at: usize, name: dw::DwAt) -> Option<String> {
        let value = self.dies[at].attr_value(name)?;
        let text = self.dwarf.attr_string(self.unit, value).ok()?;
        Some(text.to_string_lossy().into_owned()).filter(|text| !text.is_empty())
    }

    fn unsigned(&self, at: usize, name: dw::DwAt) -> Option<u64> {
        self.dies[at].attr_value(name)?.udata_value()
    }

    fn reference(&self, at: usize, name: dw::DwAt) -> Option<usize> {
        let offset = match self.dies[at].attr_value(name)? {
            AttributeValue::UnitRef(offset) => offset,
            AttributeValue::DebugInfoRef(offset) => offset.to_unit_offset(&self.unit.header)?,
            _ => return None,
        };
        self.index.get(&offset).copied()
    }

    /// The entry and the declarations it completes, most specific first.
    fn chain(&self, at: usize) -> impl Iterator<Item = usize> + '_ {
        let step = |at: &usize| {
            self.reference(*at, dw::DW_AT_abstract_origin)
                .or_else(|| self.reference(*at, dw::DW_AT_specification))
        };
        std::iter::successors(Some(at), step).take(8)
    }

    fn inherited_string(&self, at: usize, name: dw::DwAt) -> Option<String> {
        self.chain(at).find_map(|at| self.string(at, name))
    }

    fn inherited_type(&self, at: usize) -> Option<usize> {
        self.chain(at)
            .find_map(|at| self.reference(at, dw::DW_AT_type))
    }

    /// The name with its namespaces and classes.
    fn qualified(&self, at: usize) -> Option<String> {
        let mut name = self.string(at, dw::DW_AT_name)?;
        let mut parent = self.parents[at];
        while parent != 0 {
            if matches!(
                self.dies[parent].tag,
                dw::DW_TAG_namespace
                    | dw::DW_TAG_structure_type
                    | dw::DW_TAG_class_type
                    | dw::DW_TAG_union_type
            ) {
                let outer = self.string(parent, dw::DW_AT_name);
                name = format!("{}::{name}", outer.as_deref().unwrap_or("(anonymous)"));
            }
            parent = self.parents[parent];
        }
        if name.starts_with("std::") || name.contains("<std::") {
            name = mirage_core::cxx::shorten(&name);
        }
        Some(name)
    }

    fn range(&self, at: usize) -> Option<(u64, u64)> {
        let mut ranges = self.dwarf.die_ranges(self.unit, &self.dies[at]).ok()?;
        let first = ranges.next().ok()??;
        (first.begin != 0 && first.end > first.begin)
            .then_some((first.begin, first.end - first.begin))
    }

    fn function(&self, at: usize, out: &mut DebugInfo) {
        let Some((address, size)) = self.range(at) else {
            return;
        };
        let linkage = self
            .inherited_string(at, dw::DW_AT_linkage_name)
            .or_else(|| self.inherited_string(at, dw::DW_AT_MIPS_linkage_name));
        let name = linkage
            .map(|symbol| readable(&symbol, self.image.strips_underscore()))
            .or_else(|| {
                self.chain(at)
                    .last()
                    .and_then(|declared| self.qualified(declared))
            })
            .or_else(|| self.inherited_string(at, dw::DW_AT_name));
        let Some(name) = name else { return };

        let mut function = DebugFunction {
            name,
            size,
            ..DebugFunction::default()
        };
        if self.has_c_abi {
            let sig = self.signature(at, true, out);
            let base = self.frame_base(at);
            let mut names: HashSet<String> = sig.params.iter().map(|p| p.name.clone()).collect();
            self.locals(at, base, &mut names, &mut function.locals, out);
            function.sig = Some(sig);
        }
        out.functions.insert(address, function);
    }

    fn signature(&self, at: usize, is_definition: bool, out: &mut DebugInfo) -> FuncSig {
        let mut sig = FuncSig {
            ret: match self.inherited_type(at) {
                Some(ty) => self.type_at(ty, "", out, 0),
                None => CType::Void,
            },
            params: Vec::new(),
            variadic: false,
            noreturn: self
                .chain(at)
                .any(|at| self.dies[at].attr(dw::DW_AT_noreturn).is_some()),
        };
        for &child in &self.children[at] {
            match self.dies[child].tag {
                dw::DW_TAG_formal_parameter => sig.params.push(Param {
                    name: self
                        .inherited_string(child, dw::DW_AT_name)
                        .unwrap_or_default(),
                    ty: match self.inherited_type(child) {
                        Some(ty) => self.type_at(ty, "", out, 0),
                        None => CType::Unknown {
                            size: u64::from(self.image.data_model().pointer),
                        },
                    },
                }),
                dw::DW_TAG_unspecified_parameters => sig.variadic = true,
                _ => {}
            }
        }
        // Parameters that were optimized out stay listed, so positions remain right.
        if is_definition
            && sig.params.is_empty()
            && let Some(origin) = self.reference(at, dw::DW_AT_abstract_origin)
        {
            sig.params = self.signature(origin, false, out).params;
        }
        sig
    }

    /// What `DW_OP_fbreg` offsets are relative to.
    fn frame_base(&self, at: usize) -> Option<Storage> {
        let expression = self.dies[at]
            .attr_value(dw::DW_AT_frame_base)?
            .exprloc_value()?;
        match self.single_operation(expression)? {
            Operation::CallFrameCFA => Some(Storage::CallFrame(0)),
            Operation::Register { register } => self.register_storage(register, 0),
            Operation::RegisterOffset {
                register, offset, ..
            } => self.register_storage(register, offset),
            _ => None,
        }
    }

    fn register_storage(&self, register: gimli::Register, offset: i64) -> Option<Storage> {
        use mirage_core::ArchKind;
        match (self.image.info.arch, register.0) {
            (ArchKind::X86_64, 6)
            | (ArchKind::X86, 5)
            | (ArchKind::Aarch64, 29)
            | (ArchKind::Arm, 7 | 11)
            | (ArchKind::Mips | ArchKind::Mips64, 30)
            | (ArchKind::PowerPc | ArchKind::PowerPc64, 31)
            | (ArchKind::Riscv32 | ArchKind::Riscv64, 8)
            | (ArchKind::LoongArch32 | ArchKind::LoongArch64, 22) => {
                Some(Storage::FramePointer(offset))
            }
            (ArchKind::X86_64, 7)
            | (ArchKind::X86, 4)
            | (ArchKind::Aarch64, 31)
            | (ArchKind::Arm, 13)
            | (ArchKind::Mips | ArchKind::Mips64, 29)
            | (ArchKind::PowerPc | ArchKind::PowerPc64, 1)
            | (ArchKind::Riscv32 | ArchKind::Riscv64, 2)
            | (ArchKind::LoongArch32 | ArchKind::LoongArch64, 3) => {
                Some(Storage::StackPointer(offset))
            }
            _ => None,
        }
    }

    fn single_operation(
        &self,
        expression: gimli::Expression<Slice<'a>>,
    ) -> Option<Operation<Slice<'a>>> {
        let mut operations = expression.operations(self.unit.encoding());
        let first = operations.next().ok()??;
        operations.next().ok()?.is_none().then_some(first)
    }

    fn locals(
        &self,
        at: usize,
        base: Option<Storage>,
        names: &mut HashSet<String>,
        locals: &mut Vec<DebugLocal>,
        out: &mut DebugInfo,
    ) {
        for &child in &self.children[at] {
            let tag = self.dies[child].tag;
            if tag == dw::DW_TAG_lexical_block {
                self.locals(child, base, names, locals, out);
                continue;
            }
            if tag != dw::DW_TAG_variable && tag != dw::DW_TAG_formal_parameter {
                continue;
            }
            let Some(name) = self.inherited_string(child, dw::DW_AT_name) else {
                continue;
            };
            let Some(ty) = self.inherited_type(child) else {
                continue;
            };
            let Some(expression) = self.dies[child]
                .attr_value(dw::DW_AT_location)
                .and_then(|value| value.exprloc_value())
            else {
                continue;
            };
            let storage = match self.single_operation(expression) {
                Some(Operation::FrameOffset { offset }) => match base {
                    Some(Storage::CallFrame(base)) => Storage::CallFrame(base + offset),
                    Some(Storage::FramePointer(base)) => Storage::FramePointer(base + offset),
                    Some(Storage::StackPointer(base)) => Storage::StackPointer(base + offset),
                    None => continue,
                },
                Some(Operation::RegisterOffset {
                    register, offset, ..
                }) => match self.register_storage(register, offset) {
                    Some(storage) => storage,
                    None => continue,
                },
                _ => continue,
            };
            // Unoptimized code copies arguments to the stack, and scopes can shadow names.
            let mut unique = name.clone();
            let mut n = 1;
            while !names.insert(unique.clone()) {
                unique = format!("{name}_{n}");
                n += 1;
            }
            let ty = self.type_at(ty, "", out, 0);
            locals.push(DebugLocal {
                name: unique,
                ty,
                storage,
            });
        }
    }

    fn global(&self, at: usize, out: &mut DebugInfo) {
        let Some(expression) = self.dies[at]
            .attr_value(dw::DW_AT_location)
            .and_then(|value| value.exprloc_value())
        else {
            return;
        };
        let address = match self.single_operation(expression) {
            Some(Operation::Address { address }) => address,
            Some(Operation::AddressIndex { index }) => match self.dwarf.address(self.unit, index) {
                Ok(address) => address,
                Err(_) => return,
            },
            _ => return,
        };
        let declared = self.chain(at).last().unwrap_or(at);
        let Some(name) = self.qualified(declared) else {
            return;
        };
        let ty = self
            .inherited_type(at)
            .map(|ty| self.type_at(ty, "", out, 0));
        out.globals
            .entry(address)
            .or_insert(DebugGlobal { name, ty });
    }

    /// Converts a type. Named types are added to the library and referred to by name.
    /// `context` names anonymous types after the place that uses them.
    fn type_at(&self, at: usize, context: &str, out: &mut DebugInfo, depth: u8) -> CType {
        let pointer = u64::from(self.image.data_model().pointer);
        let size = self.unsigned(at, dw::DW_AT_byte_size);
        if depth > 48 {
            return CType::Unknown {
                size: size.unwrap_or(pointer),
            };
        }
        let target = |out: &mut DebugInfo, context: &str| {
            self.reference(at, dw::DW_AT_type)
                .map(|ty| self.type_at(ty, context, out, depth + 1))
        };
        match self.dies[at].tag {
            dw::DW_TAG_base_type => self.base_type(at),
            dw::DW_TAG_pointer_type
            | dw::DW_TAG_reference_type
            | dw::DW_TAG_rvalue_reference_type
            | dw::DW_TAG_ptr_to_member_type => {
                target(out, context).unwrap_or(CType::Void).pointer_to()
            }
            dw::DW_TAG_const_type
            | dw::DW_TAG_volatile_type
            | dw::DW_TAG_restrict_type
            | dw::DW_TAG_atomic_type
            | dw::DW_TAG_immutable_type
            | dw::DW_TAG_packed_type => target(out, context).unwrap_or(CType::Void),
            dw::DW_TAG_subroutine_type => CType::Function(Box::new(self.signature(at, false, out))),
            dw::DW_TAG_array_type => {
                let mut ty = target(out, context).unwrap_or(CType::Unknown { size: 1 });
                let lengths: Vec<u64> = self.children[at]
                    .iter()
                    .filter(|&&child| self.dies[child].tag == dw::DW_TAG_subrange_type)
                    .map(|&child| {
                        self.unsigned(child, dw::DW_AT_count).unwrap_or_else(|| {
                            // C arrays of unknown length have neither attribute.
                            self.unsigned(child, dw::DW_AT_upper_bound)
                                .map_or(0, |last| last.wrapping_add(1))
                        })
                    })
                    .collect();
                for len in lengths.into_iter().rev() {
                    ty = CType::Array(Box::new(ty), len);
                }
                ty
            }
            dw::DW_TAG_typedef => {
                let Some(name) = self.qualified(at) else {
                    return CType::Void;
                };
                if !out.types.types.contains_key(&name) {
                    // Reserve the name, as the target may lead back here.
                    out.types.insert(&name, TypeKind::Opaque);
                    let ty = target(out, &name).unwrap_or(CType::Void);
                    if ty != CType::named(name.as_str()) {
                        out.types.insert(&name, TypeKind::Typedef(ty));
                    }
                }
                CType::Named(name)
            }
            dw::DW_TAG_structure_type | dw::DW_TAG_class_type | dw::DW_TAG_union_type => {
                self.aggregate(at, context, out, depth)
            }
            dw::DW_TAG_enumeration_type => {
                let name = self.qualified(at).unwrap_or_else(|| match context {
                    "" => format!("enum_{:x}", self.dies[at].offset().0),
                    context => context.to_string(),
                });
                let underlying = target(out, "");
                let signed = matches!(
                    underlying.as_ref().map(|ty| out.types.resolve(ty)),
                    Some(CType::Int { signed: true, .. })
                );
                let variants = self.children[at]
                    .iter()
                    .filter(|&&child| self.dies[child].tag == dw::DW_TAG_enumerator)
                    .filter_map(|&child| {
                        let value = self.dies[child].attr_value(dw::DW_AT_const_value)?;
                        let value = value
                            .sdata_value()
                            .or_else(|| value.udata_value().map(|v| v as i64))?;
                        Some((self.string(child, dw::DW_AT_name)?, value))
                    })
                    .collect();
                let size = size.unwrap_or(4).clamp(1, 8) as u8;
                out.types.insert(
                    &name,
                    TypeKind::Enum {
                        size,
                        signed,
                        variants,
                    },
                );
                CType::Named(name)
            }
            _ => match size {
                Some(size) => CType::Unknown { size },
                None => CType::Void,
            },
        }
    }

    fn base_type(&self, at: usize) -> CType {
        let size = self.unsigned(at, dw::DW_AT_byte_size).unwrap_or(0);
        let encoding = match self.dies[at].attr_value(dw::DW_AT_encoding) {
            Some(AttributeValue::Encoding(encoding)) => encoding,
            _ => return CType::Unknown { size },
        };
        let small = u8::try_from(size).unwrap_or(0);
        match encoding {
            dw::DW_ATE_boolean => CType::Bool,
            dw::DW_ATE_signed_char if size == 1 => CType::Char,
            dw::DW_ATE_unsigned_char if size == 1 => CType::Int {
                size: 1,
                signed: false,
            },
            dw::DW_ATE_UTF if size == 1 => CType::Char,
            dw::DW_ATE_UTF => CType::WChar { size: small },
            dw::DW_ATE_signed | dw::DW_ATE_unsigned if matches!(size, 1 | 2 | 4 | 8) => {
                let is_wide = self.string(at, dw::DW_AT_name).as_deref() == Some("wchar_t");
                if is_wide {
                    CType::WChar { size: small }
                } else {
                    CType::Int {
                        size: small,
                        signed: encoding == dw::DW_ATE_signed,
                    }
                }
            }
            // x87 values are padded to 12 or 16 bytes.
            dw::DW_ATE_float => match (size, self.image.info.arch) {
                (4 | 8, _) => CType::Float { size: small },
                (_, mirage_core::ArchKind::X86 | mirage_core::ArchKind::X86_64) => {
                    CType::Unknown { size }
                }
                (16, _) => CType::Float { size: 16 },
                _ => CType::Unknown { size },
            },
            _ => CType::Unknown { size },
        }
    }

    fn aggregate(&self, at: usize, context: &str, out: &mut DebugInfo, depth: u8) -> CType {
        let name = self.qualified(at).unwrap_or_else(|| match context {
            "" => format!("anon_{:x}", self.dies[at].offset().0),
            context => context.to_string(),
        });
        let is_union = self.dies[at].tag == dw::DW_TAG_union_type;
        if self.dies[at].attr(dw::DW_AT_declaration).is_some() {
            if !out.types.types.contains_key(&name) {
                out.types.insert(&name, TypeKind::Opaque);
            }
            return CType::Named(name);
        }
        let is_complete = out
            .types
            .types
            .get(&name)
            .is_some_and(|def| def.kind != TypeKind::Opaque);
        if is_complete {
            return CType::Named(name);
        }
        let size = self.unsigned(at, dw::DW_AT_byte_size).unwrap_or(0);
        let build = |fields| match is_union {
            true => TypeKind::Union { size, fields },
            false => TypeKind::Struct { size, fields },
        };
        // Members can point back to this type, so it has to exist before they are read.
        out.types.insert(&name, build(Vec::new()));
        let mut fields = Vec::new();
        for &child in &self.children[at] {
            let tag = self.dies[child].tag;
            if tag != dw::DW_TAG_member && tag != dw::DW_TAG_inheritance {
                continue;
            }
            let Some(member) = self.reference(child, dw::DW_AT_type) else {
                continue;
            };
            let bits = self
                .unsigned(child, dw::DW_AT_bit_size)
                .map(|bits| bits as u32);
            let offset = self
                .unsigned(child, dw::DW_AT_data_member_location)
                .or_else(|| {
                    // DWARF 5 bit-fields give a position in bits. Round down to their unit.
                    let bit = self.unsigned(child, dw::DW_AT_data_bit_offset)?;
                    let unit = self
                        .unsigned(member, dw::DW_AT_byte_size)
                        .unwrap_or(4)
                        .max(1);
                    Some(bit / 8 / unit * unit)
                });
            // Static members have no offset and are not part of the layout.
            let Some(offset) = offset.or(is_union.then_some(0)) else {
                continue;
            };
            let field = match self.string(child, dw::DW_AT_name) {
                Some(name) => name,
                None if tag == dw::DW_TAG_inheritance => "base".to_string(),
                None => format!("field_{offset:x}"),
            };
            let ty = self.type_at(member, &format!("{name}_{field}"), out, depth + 1);
            fields.push(Field {
                name: field,
                offset,
                ty,
                bits,
            });
        }
        fields.sort_by_key(|field| field.offset);
        out.types.insert(&name, build(fields));
        CType::Named(name)
    }
}
