//! Microsoft PDB files.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use mirage_core::{
    ArchKind, CType, CoreError, CoreResult, Field, FuncSig, Param, TypeKind, TypeLibrary,
};
use object::{File, Object};
use pdb2::{
    AddressMap, ClassKind, FallibleIterator, PDB, PrimitiveKind, RawString, SymbolData, TypeData,
    TypeFinder, TypeIndex, Variant,
};

use crate::debug::{DebugFunction, DebugGlobal, DebugInfo, DebugLocal, Storage};
use crate::demangle::readable;
use crate::image::Image;

/// Path of the PDB that the linker wrote into the image.
pub fn recorded_path(image: &Image) -> Option<String> {
    let file = File::parse(&image.bytes[..]).ok()?;
    let info = file.pdb_info().ok()??;
    Some(String::from_utf8_lossy(info.path()).into_owned()).filter(|path| !path.is_empty())
}

pub fn load(path: &Path, image: &Image) -> CoreResult<DebugInfo> {
    let failed =
        |message: String| CoreError::LoadFailed(format!("'{}': {message}", path.display()));
    if !image.is_pe() {
        return Err(failed("PDB files describe Windows programs only".into()));
    }
    let mut pdb = PDB::open(std::fs::File::open(path)?).map_err(|err| failed(err.to_string()))?;
    let theirs = pdb
        .pdb_information()
        .map_err(|err| failed(err.to_string()))?
        .guid;
    let file = File::parse(&image.bytes[..]).ok();
    if let Some(ours) = file
        .as_ref()
        .and_then(|file| file.pdb_info().ok().flatten())
        && guid_fields(ours.guid()) != *theirs.as_bytes()
    {
        return Err(failed("these symbols belong to a different build".into()));
    }
    read(&mut pdb, image).map_err(|err| failed(err.to_string()))
}

/// Images store the first three GUID fields little-endian.
fn guid_fields(mut guid: [u8; 16]) -> [u8; 16] {
    guid[..4].reverse();
    guid[4..6].reverse();
    guid[6..8].reverse();
    guid
}

fn read(pdb: &mut PDB<'_, std::fs::File>, image: &Image) -> pdb2::Result<DebugInfo> {
    let mut out = DebugInfo {
        format: "PDB",
        ..DebugInfo::default()
    };
    let map = pdb.address_map()?;
    let type_info = pdb.type_information()?;
    let mut finder = type_info.finder();
    let mut definitions = HashMap::new();
    let mut types = type_info.iter();
    let mut named = Vec::new();
    while let Some(item) = types.next()? {
        finder.update(&types);
        let Ok(data) = item.parse() else { continue };
        let (name, is_forward) = match &data {
            TypeData::Class(class) => (class.name, class.properties.forward_reference()),
            TypeData::Union(union) => (union.name, union.properties.forward_reference()),
            TypeData::Enumeration(e) => (e.name, e.properties.forward_reference()),
            _ => continue,
        };
        if !is_forward {
            definitions.insert(text(name), item.index());
            named.push(item.index());
        }
    }
    let mut reader = Reader {
        finder,
        definitions,
        library: TypeLibrary::default(),
        pointer: image.data_model().pointer,
    };
    for index in named {
        reader.convert(index, 0);
    }

    let base = image.info.image_base;
    let strings = pdb.string_table().ok();
    let mut file_ids: HashMap<String, u32> = HashMap::new();
    let modules_info = pdb.debug_information()?;
    let mut modules = modules_info.modules()?;
    while let Some(module) = modules.next()? {
        let Ok(Some(info)) = pdb.module_info(&module) else {
            continue;
        };
        if let Ok(symbols) = info.symbols() {
            // A malformed module only costs its own symbols.
            let _ = read_module(symbols, &map, image, &mut reader, &mut out);
        }
        let (Ok(program), Some(strings)) = (info.line_program(), strings.as_ref()) else {
            continue;
        };
        let mut lines = program.lines();
        while let Ok(Some(line)) = lines.next() {
            let Some(rva) = line.offset.to_rva(&map) else {
                continue;
            };
            let Ok(file) = program.get_file_info(line.file_index) else {
                continue;
            };
            let Ok(name) = file.name.to_string_lossy(strings) else {
                continue;
            };
            let name = name.into_owned();
            let next = out.files.len() as u32;
            let file = *file_ids.entry(name.clone()).or_insert_with(|| {
                out.files.push(name);
                next
            });
            // Compilers mark hidden code with these line numbers.
            let hidden = matches!(line.line_start, 0xf00f00 | 0xfeefee);
            let number = if hidden { 0 } else { line.line_start };
            out.lines.push((base + u64::from(rva.0), file, number));
        }
    }

    let globals = pdb.global_symbols()?;
    let mut symbols = globals.iter();
    while let Some(symbol) = symbols.next()? {
        match symbol.parse() {
            Ok(SymbolData::Public(public)) => {
                let Some(rva) = public.offset.to_rva(&map) else {
                    continue;
                };
                let address = base + u64::from(rva.0);
                let raw = text(public.name);
                // 32-bit C names are decorated as `_name` or `_name@8`.
                let raw = raw
                    .rsplit_once('@')
                    .filter(|(_, n)| n.parse::<u32>().is_ok() && !raw.starts_with('?'))
                    .map_or(raw.as_str(), |(name, _)| name);
                let name = readable(raw, image.strips_underscore());
                if image.is_code(address) {
                    out.functions
                        .entry(address)
                        .or_insert_with(|| DebugFunction {
                            name,
                            ..DebugFunction::default()
                        });
                } else if !name.starts_with('`') {
                    out.globals
                        .entry(address)
                        .or_insert(DebugGlobal { name, ty: None });
                }
            }
            Ok(SymbolData::Data(data)) => add_global(&data, &map, base, &mut reader, &mut out),
            Ok(SymbolData::UserDefinedType(alias)) => {
                let name = text(alias.name);
                let target = reader.convert(alias.type_index, 0);
                let is_same = matches!(&target, CType::Named(target) if *target == name);
                if !is_same && !reader.library.types.contains_key(&name) {
                    reader.library.insert(&name, TypeKind::Typedef(target));
                }
            }
            _ => {}
        }
    }
    out.lines.sort_unstable();
    out.lines.dedup_by_key(|(address, ..)| *address);
    out.types = reader.library;
    out.functions.retain(|&address, _| image.is_code(address));
    out.globals.retain(|&address, _| image.is_mapped(address));
    Ok(out)
}

fn text(name: RawString<'_>) -> String {
    name.to_string().into_owned()
}

fn add_global(
    data: &pdb2::DataSymbol<'_>,
    map: &AddressMap<'_>,
    base: u64,
    reader: &mut Reader<'_>,
    out: &mut DebugInfo,
) {
    let Some(rva) = data.offset.to_rva(map) else {
        return;
    };
    let ty = reader.convert(data.type_index, 0);
    // Typed symbols are better than the public ones read earlier.
    let global = out
        .globals
        .entry(base + u64::from(rva.0))
        .or_insert(DebugGlobal {
            name: text(data.name),
            ty: None,
        });
    if global.ty.is_none() {
        *global = DebugGlobal {
            name: text(data.name),
            ty: Some(ty),
        };
    }
}

struct Open {
    address: u64,
    function: DebugFunction,
    names: HashSet<String>,
    /// Stack slots seen without a parameter flag. The first ones belong to the parameters.
    homes: usize,
    /// Variable waiting for the record that says where it lives.
    pending: Option<(String, CType, bool)>,
    frame_register: u8,
    params: usize,
}

impl Open {
    fn place(&mut self, name: String, ty: CType, storage: Storage) {
        let mut unique = name.clone();
        let mut n = 1;
        while !self.names.insert(unique.clone()) {
            unique = format!("{name}_{n}");
            n += 1;
        }
        self.function.locals.push(DebugLocal {
            name: unique,
            ty,
            storage,
        });
    }

    fn name_param(&mut self, name: &str) {
        let at = self.params;
        self.params += 1;
        if let Some(param) = self
            .function
            .sig
            .as_mut()
            .and_then(|sig| sig.params.get_mut(at))
        {
            param.name = name.to_string();
            self.names.insert(name.to_string());
        }
    }
}

fn read_module(
    mut symbols: pdb2::SymbolIter<'_>,
    map: &AddressMap<'_>,
    image: &Image,
    reader: &mut Reader<'_>,
    out: &mut DebugInfo,
) -> pdb2::Result<()> {
    let base = image.info.image_base;
    let arch = image.info.arch;
    let mut open: Option<Open> = None;
    let mut depth = 0u32;
    while let Some(symbol) = symbols.next()? {
        let Ok(data) = symbol.parse() else { continue };
        match data {
            SymbolData::Procedure(procedure) => {
                depth = 0;
                let Some(rva) = procedure.offset.to_rva(map) else {
                    continue;
                };
                open = Some(Open {
                    address: base + u64::from(rva.0),
                    function: DebugFunction {
                        name: text(procedure.name),
                        size: u64::from(procedure.len),
                        sig: reader.signature(procedure.type_index, 0),
                        locals: Vec::new(),
                    },
                    names: HashSet::new(),
                    homes: 0,
                    pending: None,
                    frame_register: 0,
                    params: 0,
                });
            }
            SymbolData::Block(_) | SymbolData::InlineSite(_) | SymbolData::Thunk(_) => depth += 1,
            SymbolData::ScopeEnd | SymbolData::ProcedureEnd | SymbolData::InlineSiteEnd => {
                if depth > 0 {
                    depth -= 1;
                } else if let Some(done) = open.take() {
                    out.functions.insert(done.address, done.function);
                }
            }
            SymbolData::Data(data) => add_global(&data, map, base, reader, out),
            SymbolData::FrameProcedure(frame) => {
                if let Some(open) = &mut open {
                    open.frame_register = frame.flags.encoded_local_base_pointer;
                }
            }
            SymbolData::RegisterRelative(variable) => {
                let Some(open) = &mut open else { continue };
                let offset = i64::from(variable.offset);
                let Some(storage) = register_storage(arch, variable.register.0, offset) else {
                    continue;
                };
                let name = text(variable.name);
                let expected = open.function.sig.as_ref().map_or(0, |sig| sig.params.len());
                if open.homes < expected {
                    open.name_param(&name);
                }
                open.homes += 1;
                let ty = reader.convert(variable.type_index, 0);
                open.place(name, ty, storage);
            }
            SymbolData::BasePointerRelative(variable) => {
                let Some(open) = &mut open else { continue };
                let name = text(variable.name);
                let ty = reader.convert(variable.type_index, 0);
                if variable.offset > 0 {
                    open.name_param(&name); // Above the frame: passed by the caller.
                } else {
                    open.place(name, ty, Storage::FramePointer(i64::from(variable.offset)));
                }
            }
            SymbolData::Local(variable) => {
                let Some(open) = &mut open else { continue };
                // Variables of inlined functions would collide with those of this one.
                if depth > 0 && variable.flags.isparam {
                    open.pending = None;
                    continue;
                }
                let name = text(variable.name);
                if variable.flags.isparam {
                    open.name_param(&name);
                }
                let ty = reader.convert(variable.type_index, 0);
                open.pending = Some((name, ty, variable.flags.isparam));
            }
            SymbolData::DefRangeFramePointerRelative(range) => {
                let Some(open) = &mut open else { continue };
                let offset = i64::from(range.offset);
                let storage = frame_storage(open.frame_register, offset);
                if let (Some(storage), Some((name, ty, _))) = (storage, open.pending.take()) {
                    open.place(name, ty, storage);
                }
            }
            SymbolData::DefRangeFramePointerRelativeFullScope(range) => {
                let Some(open) = &mut open else { continue };
                let storage = frame_storage(open.frame_register, i64::from(range.offset));
                if let (Some(storage), Some((name, ty, _))) = (storage, open.pending.take()) {
                    open.place(name, ty, storage);
                }
            }
            SymbolData::DefRangeRegisterRelative(range) if range.offset_parent == 0 => {
                let Some(open) = &mut open else { continue };
                let offset = i64::from(range.offset_base_pointer);
                let storage = register_storage(arch, range.base_register.0, offset);
                if let (Some(storage), Some((name, ty, _))) = (storage, open.pending.take()) {
                    open.place(name, ty, storage);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn frame_storage(encoded: u8, offset: i64) -> Option<Storage> {
    match encoded {
        1 => Some(Storage::StackPointer(offset)),
        2 => Some(Storage::FramePointer(offset)),
        _ => None,
    }
}

fn register_storage(arch: ArchKind, register: u16, offset: i64) -> Option<Storage> {
    match (arch, register) {
        (ArchKind::X86_64, 335) | (ArchKind::X86, 21) | (ArchKind::Aarch64, 81) => {
            Some(Storage::StackPointer(offset))
        }
        (ArchKind::X86_64, 334) | (ArchKind::X86, 22) | (ArchKind::Aarch64, 79) => {
            Some(Storage::FramePointer(offset))
        }
        _ => None,
    }
}

struct Reader<'t> {
    finder: TypeFinder<'t>,
    /// Complete definitions by name, since most references go through forward declarations.
    definitions: HashMap<String, TypeIndex>,
    library: TypeLibrary,
    pointer: u8,
}

impl Reader<'_> {
    fn data(&self, index: TypeIndex) -> Option<TypeData<'_>> {
        self.finder.find(index).ok()?.parse().ok()
    }

    fn model(&self) -> mirage_core::DataModel {
        if self.pointer == 4 {
            mirage_core::DataModel::WIN32
        } else {
            mirage_core::DataModel::LLP64
        }
    }

    fn signature(&mut self, index: TypeIndex, depth: u8) -> Option<FuncSig> {
        let (ret, arguments, this) = match self.data(index)? {
            TypeData::Procedure(ty) => (ty.return_type, ty.argument_list, None),
            TypeData::MemberFunction(ty) => {
                (Some(ty.return_type), ty.argument_list, ty.this_pointer_type)
            }
            _ => return None,
        };
        let arguments = match self.data(arguments)? {
            TypeData::ArgumentList(list) => list.arguments,
            _ => return None,
        };
        let mut sig = FuncSig {
            ret: ret.map_or(CType::Void, |ty| self.convert(ty, depth + 1)),
            params: Vec::new(),
            variadic: false,
            noreturn: false,
        };
        if let Some(this) = this {
            let ty = self.convert(this, depth + 1);
            sig.params.push(Param {
                name: "this".into(),
                ty,
            });
        }
        let last = arguments.len().wrapping_sub(1);
        for (n, argument) in arguments.into_iter().enumerate() {
            // An argument without a type stands for `...`.
            if argument.0 == 0 && n == last {
                sig.variadic = true;
                break;
            }
            let ty = self.convert(argument, depth + 1);
            sig.params.push(Param {
                name: String::new(),
                ty,
            });
        }
        Some(sig)
    }

    fn convert(&mut self, index: TypeIndex, depth: u8) -> CType {
        let unknown = CType::Unknown {
            size: u64::from(self.pointer),
        };
        if depth > 48 {
            return unknown;
        }
        let Some(data) = self.data(index) else {
            return unknown;
        };
        match data {
            TypeData::Primitive(primitive) => {
                let ty = primitive_type(primitive.kind);
                match primitive.indirection {
                    Some(_) => ty.pointer_to(),
                    None => ty,
                }
            }
            TypeData::Pointer(pointer) => {
                let size = pointer.attributes.size();
                let target = pointer.underlying_type;
                if pointer.containing_class.is_some() {
                    return CType::Unknown {
                        size: u64::from(size),
                    };
                }
                self.convert(target, depth + 1).pointer_to()
            }
            TypeData::Modifier(modifier) => {
                let target = modifier.underlying_type;
                self.convert(target, depth + 1)
            }
            TypeData::Bitfield(field) => {
                let target = field.underlying_type;
                self.convert(target, depth + 1)
            }
            TypeData::Array(array) => {
                let (element, dimensions) = (array.element_type, array.dimensions);
                let mut ty = self.convert(element, depth + 1);
                let mut size = self
                    .library
                    .layout(&ty, self.model())
                    .map_or(1, |(size, _)| size.max(1));
                for bytes in dimensions {
                    ty = CType::Array(Box::new(ty), u64::from(bytes) / size);
                    size = u64::from(bytes).max(1);
                }
                ty
            }
            TypeData::Procedure(_) | TypeData::MemberFunction(_) => {
                match self.signature(index, depth + 1) {
                    Some(sig) => CType::Function(Box::new(sig)),
                    None => CType::Void,
                }
            }
            TypeData::Class(class) => {
                let name = text(class.name);
                let (fields, size) = (class.fields, class.size);
                let is_interface = class.kind == ClassKind::Interface;
                let is_forward = class.properties.forward_reference();
                self.named(
                    name,
                    index,
                    is_forward || is_interface,
                    depth,
                    |this, name, depth| {
                        let fields = this.fields(name, fields, depth);
                        TypeKind::Struct { size, fields }
                    },
                )
            }
            TypeData::Union(union) => {
                let name = text(union.name);
                let (fields, size) = (union.fields, union.size);
                let is_forward = union.properties.forward_reference();
                self.named(name, index, is_forward, depth, |this, name, depth| {
                    let fields = this.fields(name, Some(fields), depth);
                    TypeKind::Union { size, fields }
                })
            }
            TypeData::Enumeration(enumeration) => {
                let name = text(enumeration.name);
                let (fields, underlying) = (enumeration.fields, enumeration.underlying_type);
                let is_forward = enumeration.properties.forward_reference();
                self.named(name, index, is_forward, depth, |this, _, depth| {
                    let (size, signed) = match this.convert(underlying, depth) {
                        CType::Int { size, signed } => (size, signed),
                        CType::Char | CType::Bool => (1, true),
                        _ => (4, true),
                    };
                    TypeKind::Enum {
                        size,
                        signed,
                        variants: this.variants(fields),
                    }
                })
            }
            _ => unknown,
        }
    }

    fn named(
        &mut self,
        name: String,
        index: TypeIndex,
        is_forward: bool,
        depth: u8,
        build: impl FnOnce(&mut Self, &str, u8) -> TypeKind,
    ) -> CType {
        let name = if name.contains("<unnamed") || name.contains("<anonymous") || name.is_empty() {
            format!("anon_{:x}", index.0)
        } else {
            name
        };
        if is_forward {
            if !self.library.types.contains_key(&name) {
                match self
                    .definitions
                    .get(&name)
                    .copied()
                    .filter(|&found| found != index)
                {
                    Some(found) => return self.convert(found, depth + 1),
                    None => self.library.insert(&name, TypeKind::Opaque),
                }
            }
            return CType::Named(name);
        }
        let is_known = self
            .library
            .types
            .get(&name)
            .is_some_and(|def| def.kind != TypeKind::Opaque);
        if !is_known {
            // Members can lead back here, so the name has to exist first.
            self.library.insert(
                &name,
                TypeKind::Struct {
                    size: 0,
                    fields: Vec::new(),
                },
            );
            let kind = build(self, &name, depth + 1);
            self.library.insert(&name, kind);
        }
        CType::Named(name)
    }

    fn fields(&mut self, _owner: &str, list: Option<TypeIndex>, depth: u8) -> Vec<Field> {
        let mut out = Vec::new();
        let mut next = list;
        while let Some(index) = next {
            let Some(TypeData::FieldList(list)) = self.data(index) else {
                break;
            };
            next = list.continuation;
            // Copy what is needed before converting, which needs the reader mutably.
            let members: Vec<(String, TypeIndex, u64)> = list
                .fields
                .iter()
                .filter_map(|field| match field {
                    TypeData::Member(m) => Some((text(m.name), m.field_type, m.offset)),
                    TypeData::BaseClass(b) => {
                        Some(("base".into(), b.base_class, u64::from(b.offset)))
                    }
                    TypeData::VirtualFunctionTablePointer(v) => Some(("vtable".into(), v.table, 0)),
                    _ => None,
                })
                .collect();
            for (name, ty, offset) in members {
                let bits = match self.data(ty) {
                    Some(TypeData::Bitfield(field)) => Some(u32::from(field.length)),
                    _ => None,
                };
                let ty = self.convert(ty, depth + 1);
                out.push(Field {
                    name,
                    offset,
                    ty,
                    bits,
                });
            }
        }
        out.sort_by_key(|field| field.offset);
        out
    }

    fn variants(&self, list: TypeIndex) -> Vec<(String, i64)> {
        let mut out = Vec::new();
        let mut next = Some(list);
        while let Some(TypeData::FieldList(list)) = next.and_then(|index| self.data(index)) {
            for field in &list.fields {
                if let TypeData::Enumerate(variant) = field {
                    let value = match variant.value {
                        Variant::U8(v) => i64::from(v),
                        Variant::U16(v) => i64::from(v),
                        Variant::U32(v) => i64::from(v),
                        Variant::U64(v) => v as i64,
                        Variant::I8(v) => i64::from(v),
                        Variant::I16(v) => i64::from(v),
                        Variant::I32(v) => i64::from(v),
                        Variant::I64(v) => v,
                    };
                    out.push((text(variant.name), value));
                }
            }
            next = list.continuation;
        }
        out
    }
}

fn primitive_type(kind: PrimitiveKind) -> CType {
    use PrimitiveKind as P;
    let int = |size, signed| CType::Int { size, signed };
    match kind {
        P::NoType | P::Void => CType::Void,
        P::Char | P::RChar | P::Char8 => CType::Char,
        P::UChar | P::U8 => int(1, false),
        P::I8 => int(1, true),
        P::WChar | P::RChar16 => CType::WChar { size: 2 },
        P::RChar32 => CType::WChar { size: 4 },
        P::Short | P::I16 => int(2, true),
        P::UShort | P::U16 => int(2, false),
        P::Long | P::I32 | P::HRESULT => int(4, true),
        P::ULong | P::U32 => int(4, false),
        P::Quad | P::I64 => int(8, true),
        P::UQuad | P::U64 => int(8, false),
        P::Octa | P::UOcta | P::I128 | P::U128 => CType::Unknown { size: 16 },
        P::F32 | P::F32PP => CType::Float { size: 4 },
        P::F64 => CType::Float { size: 8 },
        P::F80 => CType::Float { size: 10 },
        P::Bool8 => CType::Bool,
        P::Bool16 => int(2, false),
        P::Bool32 => int(4, false),
        P::Bool64 => int(8, false),
        _ => CType::Unknown { size: 4 },
    }
}
