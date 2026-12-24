//! Drives the decompiler: hands it names, types and prototypes, and turns its markup into tokens.
//!
//! Symbols are declared lazily. Before a function is decompiled, everything it refers to is
//! looked up and declared, so opening a program costs the same with and without debug information.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use ghidra_decompiler::address::{Address as GhidraAddress, Range};
use ghidra_decompiler::architecture::{Architecture, ELEM_READONLY};
use ghidra_decompiler::database::{Database, ScopeId, Symbol, SymbolId};
use ghidra_decompiler::error::{Error, Result};
use ghidra_decompiler::fspec::{EffectRecord, FuncProto, ProtoModel, PrototypePieces};
use ghidra_decompiler::funcdata::Funcdata;
use ghidra_decompiler::globalcontext::TrackedContext;
use ghidra_decompiler::marshal::{Decoder as _, ElementId, XmlDecode};
use ghidra_decompiler::op::{OpId, PcodeOp};
use ghidra_decompiler::opcodes::OpCode;
use ghidra_decompiler::oplist::LinkedNode;
use ghidra_decompiler::options::{self, OptionDatabase};
use ghidra_decompiler::pcodeinject::{CALLFIXUP_TYPE, decode_inject_in};
use ghidra_decompiler::program::{Program, SymbolLoading};
use ghidra_decompiler::types::{TypeFactory, TypeField, TypeId, TypeMetatype};
use ghidra_decompiler::varnode::Varnode;
use mirage_core::catalog::Catalog;
use mirage_core::cxx::{self, Runtime};
use mirage_core::{
    Address, ArchKind, BinaryFormat, CType, CodeLine, CodeToken, CoreError, CoreResult, DataModel,
    Decompilation, FuncSig, LocalVar, Param, TokenKind, TypeDef, TypeKind, TypeLibrary,
};

use crate::idioms::{self, Dialect};
use crate::image::Image;
use crate::lift::Lifter;
use crate::markup::{self, Node};
use crate::names;
use crate::objc::Metadata;
use crate::shapes::Study;
use crate::study::{self, Known};
use crate::sweep::Conventions;

mod messages;

use messages::{Callee, Sent};

/// A variable at a fixed offset from the stack pointer on entry.
#[derive(Clone, Debug, PartialEq)]
pub struct StackLocal {
    pub name: String,
    pub ty: CType,
    pub offset: i64,
    /// Found in the code, so its name means nothing.
    pub is_learned: bool,
}

/// What happens to arguments on the stack of 32-bit Windows, where conventions differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cleanup {
    #[default]
    Unknown,
    /// The function takes this many bytes off when it returns.
    Bytes(u16),
    /// It takes off what its prototype says.
    Everything,
}

/// What the decompiler should know about one function.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FunctionFacts {
    pub name: String,
    pub sig: Option<FuncSig>,
    pub cleanup: Cleanup,
    /// Sends one particular message, so nobody passes the selector.
    pub is_message: bool,
    pub locals: Vec<StackLocal>,
}

impl FunctionFacts {
    /// The same with pointers to nothing in particular instead of pointers to structures.
    fn without_structures(&self) -> Self {
        fn has_structure(ty: &CType) -> bool {
            match ty {
                CType::Named(_) => true,
                CType::Pointer(inner) | CType::Array(inner, _) => has_structure(inner),
                _ => false,
            }
        }
        let mut plain = self.clone();
        if let Some(sig) = plain.sig.as_mut().filter(|sig| has_structure(&sig.ret)) {
            sig.ret = match &sig.ret {
                CType::Pointer(_) => CType::Pointer(Box::new(CType::Void)),
                _ => CType::Unstated,
            };
        }
        let sig = plain.sig.as_mut();
        let params = sig.into_iter().flat_map(|sig| &mut sig.params);
        for ty in params.map(|param| &mut param.ty) {
            if matches!(ty, CType::Pointer(inner) if has_structure(inner)) {
                *ty = CType::Pointer(Box::new(CType::Void));
            }
        }
        plain.locals.retain(|local| !has_structure(&local.ty));
        plain
    }
}

/// Edits to the variables of one function, keyed by their original names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalEdits {
    pub names: BTreeMap<String, String>,
    pub types: BTreeMap<String, CType>,
}

impl LocalEdits {
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.types.is_empty()
    }
}

/// Questions the decompiler asks about the program.
pub trait Surroundings {
    /// Address of a printed function or global name.
    fn resolve(&self, name: &str) -> Option<Address>;
    fn text_at(&self, address: Address) -> Option<String>;
    /// The object that the compiler put at an address, the way it is written.
    fn literal(&self, address: Address) -> Option<&str>;
    /// A prototype from the user.
    fn edited(&self, address: Address) -> Option<FuncSig>;
    /// What the parameters of a function are called.
    fn parameters(&self, address: Address) -> Vec<String>;
}

/// Processors with separate memories for code and data. ELF files put the data this far up.
fn data_bias(arch: ArchKind) -> u64 {
    match arch {
        ArchKind::Avr => 0x80_0000,
        _ => 0,
    }
}

fn own_address(arch: ArchKind) -> Option<&'static str> {
    match arch {
        ArchKind::Mips | ArchKind::Mips64 => Some("t9"),
        ArchKind::PowerPc64 => Some("r12"),
        _ => None,
    }
}

/// Where startup code puts `main` for the C library: a register, and the offset in the table that
/// the register points to on processors that pass a table.
fn main_register(arch: ArchKind) -> Option<(&'static str, Option<u64>)> {
    Some(match arch {
        ArchKind::Arm => ("r0", None),
        ArchKind::Aarch64 => ("x0", None),
        ArchKind::Mips | ArchKind::Mips64 => ("a0", None),
        ArchKind::Riscv32 | ArchKind::Riscv64 => ("a0", None),
        ArchKind::LoongArch32 | ArchKind::LoongArch64 => ("a0", None),
        ArchKind::Sparc | ArchKind::Sparc64 => ("o0", None),
        ArchKind::SuperH => ("r4", None),
        ArchKind::PowerPc => ("r8", Some(4)),
        ArchKind::PowerPc64 => ("r8", Some(8)),
        _ => return None,
    })
}

/// How many pointers to follow from where a type of the platform is mentioned.
const MOST_HOPS: usize = 4;

pub struct Backend {
    program: Program,
    model: DataModel,
    data_bias: u64,
    own_register: Option<&'static str>,
    types: TypeLibrary,
    runtime: Runtime,
    /// Types of the platform, which are defined when something first mentions them.
    catalog: Option<Catalog>,
    objc: Arc<Metadata>,
    /// What each call in a function turned out to need, so that it is only worked out once.
    sent: HashMap<Address, BTreeMap<Address, Sent>>,
    /// Which class the arguments of a method have, going by where they are passed on to.
    classes: HashMap<Address, Vec<(usize, CType)>>,
    /// Functions that send messages.
    senders: HashMap<Address, Callee>,
    /// Replacements for calls that only count references.
    fixups: HashMap<String, i32>,
    arch_kind: ArchKind,
    /// Those that were, with the number of pointers that led there.
    described: BTreeMap<String, usize>,
    hops: usize,
    is_windows: bool,
    /// The functions of the platform clean up their own arguments.
    has_stdcall: bool,
    /// Whether the type that is being lowered belongs to the platform.
    in_platform: bool,
    lowered: HashMap<String, TypeId>,
    functions: HashMap<Address, SymbolId>,
    declared: HashMap<Address, FunctionFacts>,
    data: HashMap<Address, (String, Option<CType>)>,
    constants: HashMap<Address, bool>,
    /// Locals from debug information, by function. They stay locked in the function's scope.
    debug_locals: HashMap<Address, Vec<SymbolId>>,
}

/// The file as memory looks once the program runs: with relocated pointers. The decompiler sees
/// through tables of addresses that way.
fn settled(image: &Image, patches: &[(Address, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = image.bytes.clone();
    let size = image.pointer_size();
    let place = |address: Address| {
        let mapping = image
            .mappings
            .iter()
            .find(|m| m.address.contains(&address))?;
        Some(mapping.file.start + (address - mapping.address.start) as usize)
    };
    let mut put = |address: Address, value: u64, size: usize| {
        if let Some(target) = place(address).and_then(|at| bytes.get_mut(at..at + size)) {
            let number = value.to_be_bytes();
            target.copy_from_slice(&number[8 - size..]);
            if !image.info.big_endian {
                target.reverse();
            }
        }
    };
    for &(slot, target) in &image.pointers {
        if (1..=8).contains(&size) && image.number(slot, size) != Some(target) {
            put(slot, target, size);
        }
    }
    if image.info.arch == ArchKind::PowerPc64 {
        // Calls into other libraries are followed by an instruction that restores the pointer to
        // the program's own data. It never changes from a function's point of view.
        const RESTORE: [u64; 2] = [0xe841_0018, 0xe841_0028]; // ld r2, 24(r1) and 40(r1)
        const NOTHING: u64 = 0x6000_0000;
        for range in &image.code {
            for at in (range.start..range.end).step_by(4) {
                if image
                    .number(at, 4)
                    .is_some_and(|word| RESTORE.contains(&word))
                {
                    put(at, NOTHING, 4);
                }
            }
        }
    }
    for (start, changed) in patches {
        for (address, byte) in (*start..).zip(changed) {
            if let Some(at) = image.offset(address) {
                bytes[at] = *byte;
            }
        }
    }
    hide_unloaded_sections(&mut bytes);
    bytes
}

/// Sections that never reach memory, such as debug information, claim address zero. The decompiler
/// takes that literally, and large ones would cover the program.
fn hide_unloaded_sections(bytes: &mut [u8]) {
    use object::elf::{FileHeader32, FileHeader64, SHF_ALLOC};
    use object::read::elf::{FileHeader, SectionHeader};

    fn unloaded<Elf: FileHeader<Endian = object::Endianness>>(bytes: &[u8]) -> Option<Vec<usize>> {
        let elf = Elf::parse(bytes).ok()?;
        let endian = elf.endian().ok()?;
        let names = usize::from(elf.e_shstrndx(endian).0);
        let start: u64 = elf.e_shoff(endian).into();
        let step = usize::from(elf.e_shentsize(endian));
        let sections = elf.section_headers(endian, bytes).ok()?;
        let is_hidden = |(n, section): &(usize, &Elf::SectionHeader)| {
            *n != names && !section.sh_flags(endian).contains(SHF_ALLOC)
        };
        let hidden = sections.iter().enumerate().filter(is_hidden);
        Some(hidden.map(|(n, _)| start as usize + n * step).collect())
    }

    let wide = bytes
        .get(..5)
        .is_some_and(|b| b.starts_with(b"\x7fELF") && b[4] == 2);
    let headers = match wide {
        true => unloaded::<FileHeader64<object::Endianness>>(bytes),
        false => unloaded::<FileHeader32<object::Endianness>>(bytes),
    };
    let size = if wide { 64 } else { 40 };
    for at in headers.into_iter().flatten() {
        if let Some(header) = bytes.get_mut(at..at + size) {
            header.fill(0);
        }
    }
}

impl Backend {
    pub fn new(name: &str, image: &Image, patches: &[(Address, Vec<u8>)]) -> CoreResult<Self> {
        let language = image.info.language_id.as_str();
        let bytes = settled(image, patches);
        let program = match image.flat {
            Some(base) => Program::from_raw_bytes(bytes, language, base),
            None => Program::from_image_with(name, bytes, Some(language), SymbolLoading::Loader),
        };
        let program = program.map_err(|err| {
            CoreError::LoadFailed(format!(
                "the decompiler cannot load '{name}': {}",
                err.explain()
            ))
        })?;
        let mut backend = Self {
            program,
            data_bias: data_bias(image.info.arch),
            own_register: own_address(image.info.arch),
            model: image.data_model(),
            types: TypeLibrary::default(),
            runtime: Runtime::default(),
            catalog: None,
            objc: Arc::default(),
            sent: HashMap::new(),
            fixups: HashMap::new(),
            senders: HashMap::new(),
            classes: HashMap::new(),
            arch_kind: image.info.arch,
            described: BTreeMap::new(),
            hops: 0,
            is_windows: image.is_windows,
            has_stdcall: image.info.format == BinaryFormat::Pe32,
            in_platform: false,
            lowered: HashMap::new(),
            functions: HashMap::new(),
            declared: HashMap::new(),
            data: HashMap::new(),
            constants: HashMap::new(),
            debug_locals: HashMap::new(),
        };
        guard(0, || backend.configure())?;
        guard(0, || backend.set_modes(image))?;
        Ok(backend)
    }

    /// Tells the decoder which code is Thumb and which registers never change.
    fn set_modes(&mut self, image: &Image) -> Result<()> {
        let modes: Vec<(GhidraAddress, u32)> = image
            .thumb
            .iter()
            .map(|(&address, &thumb)| Ok((self.code_address(address)?, u32::from(thumb))))
            .collect::<Result<_>>()?;
        let glb = self.arch();
        let Some(context) = glb.context.clone() else {
            return Ok(());
        };
        let mut context = context.lock().unwrap_or_else(|e| e.into_inner());
        for (address, thumb) in modes {
            context.set_variable("TMode", &address, thumb)?;
        }
        let translate = glb.translator()?;
        let mut hidden = Vec::new();
        for (name, value) in &image.fixed {
            if let Ok(loc) = translate.get_register(name) {
                let val = *value;
                hidden.extend(loc.space.clone().map(|space| (space, loc.offset, loc.size)));
                context
                    .get_tracked_default()
                    .push(TrackedContext { loc, val });
            }
        }
        drop(context);
        // Otherwise every function would begin by assigning them, as if they were variables.
        let scope = self.global_scope()?;
        for (space, first, size) in hidden {
            let last = first + u64::from(size) - 1;
            let symbols = self.arch().symboltab_mut()?;
            symbols.remove_range(scope, &space, first, last);
        }
        Ok(())
    }

    /// The scanner's view of this processor.
    #[allow(clippy::mutable_key_type)] // The map is what the decompiler hands out.
    pub fn lifter(&mut self, image: &Image) -> Option<(Lifter, Conventions)> {
        let mut lifter = Lifter::new(&mut self.program, self.data_bias)?;
        let is_power = matches!(image.info.arch, ArchKind::PowerPc | ArchKind::PowerPc64);
        if is_power && !image.info.language_id.contains("VLE") {
            // The decoder also knows a compact encoding that these files do not use.
            lifter.step = 4;
        }
        let glb = self.program.architecture();
        let mut kept = BTreeSet::new();
        let mut registers = BTreeMap::new();
        glb.translator().ok()?.get_all_registers(&mut registers);
        if let Some(model) = glb.defaultfp {
            for var in registers.keys() {
                let Some(space) = &var.space else { continue };
                let at = GhidraAddress::new(space.clone(), var.offset);
                let effect = glb.proto_models[model].has_effect(&at, var.size as i32);
                if effect == EffectRecord::UNAFFECTED {
                    kept.insert((space.get_index(), var.offset));
                }
            }
        }
        let fixed = image.fixed.iter();
        let conventions = Conventions {
            kept,
            fixed: fixed
                .filter_map(|(name, value)| Some((lifter.register(name)?, *value)))
                .collect(),
            own: own_address(image.info.arch).and_then(|name| lifter.register(name)),
            main: main_register(image.info.arch)
                .and_then(|(name, table)| Some((lifter.register(name)?, table))),
        };
        Some((lifter, conventions))
    }

    /// Position-independent code of some processors finds its data from where the function is.
    fn set_own_address(&mut self, address: Address) -> Result<()> {
        let Some(name) = self.own_register else {
            return Ok(());
        };
        let (start, end) = (self.code_address(address)?, self.code_address(address + 1)?);
        let glb = self.arch();
        let loc = glb.translator()?.get_register(name)?;
        if let Some(context) = glb.context.clone() {
            let mut context = context.lock().unwrap_or_else(|e| e.into_inner());
            let mut tracked = context.get_tracked_default().clone();
            tracked.push(TrackedContext { loc, val: address });
            *context.create_set(&start, &end) = tracked;
        }
        Ok(())
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Replaces the known types. Call before anything is declared.
    pub fn set_types(
        &mut self,
        types: TypeLibrary,
        runtime: Runtime,
        catalog: Option<Catalog>,
        objc: Arc<Metadata>,
    ) {
        self.objc = objc;
        self.types = types;
        self.runtime = runtime;
        self.catalog = catalog;
        // Without it, messages show an argument too many.
        let _ = guard(0, || self.learn_messages());
    }

    /// Names of the types that came from the catalog of the platform.
    pub fn described(&self) -> impl Iterator<Item = &String> {
        let near = self
            .described
            .iter()
            .filter(|(_, hops)| **hops != usize::MAX);
        near.map(|(name, _)| name)
    }

    fn is_platform(&self, name: &str) -> bool {
        self.catalog.is_some_and(|catalog| catalog.has_type(name))
    }

    /// Classes of the C++ standard library are described when something first mentions them.
    fn describe(&mut self, name: &str) {
        if let Some(catalog) = self.catalog
            && self.types.types.get(name).is_none_or(TypeDef::is_open)
            && catalog.define(name, &mut self.types)
        {
            return;
        }
        let Some(described) = cxx::layout(name, self.runtime, self.model) else {
            return;
        };
        let size = |types: &TypeLibrary| match types.types.get(name).map(|def| &def.kind) {
            Some(TypeKind::Struct { size, .. } | TypeKind::Union { size, .. }) => Some(*size),
            _ => None,
        };
        // Debug information spells out every base class. The same object reads better this way.
        if size(&self.types).is_none_or(|known| Some(known) == size(&described)) {
            self.types.extend(described);
        }
    }

    fn arch(&mut self) -> &mut Architecture {
        self.program.architecture()
    }

    fn configure(&mut self) -> Result<()> {
        let glb = self.program.architecture();
        for symbol in glb.function_symbols_address_order()? {
            let table = glb.symboltab_ref()?;
            let entry = table.symbol_get_first_whole_map(symbol)?;
            let address = table.entry(entry).get_addr().get_offset();
            self.functions.insert(address, symbol);
        }
        let glb = self.program.architecture();
        // The backend's names describe sizes. Use the names people write.
        let int64 = CType::Int {
            size: 8,
            signed: true,
        }
        .declare("");
        let mut renames: Vec<(&str, String)> = vec![
            ("int2", "short".into()),
            ("int4", "int".into()),
            ("int8", int64),
            ("float4", "float".into()),
            ("float8", "double".into()),
            ("float10", "long double".into()),
            ("wchar2", "wchar_t".into()),
            ("wchar4", "wchar32_t".into()),
        ];
        for (old, new) in [
            ("int1", "int8_t"),
            ("uint1", "uint8_t"),
            ("uint2", "uint16_t"),
        ] {
            renames.push((old, new.into()));
        }
        for size in [4, 8] {
            renames.push((
                if size == 4 { "uint4" } else { "uint8" },
                CType::Int {
                    size,
                    signed: false,
                }
                .declare(""),
            ));
        }
        for (old, new) in [
            ("xunknown1", "byte"),
            ("xunknown2", "word"),
            ("xunknown4", "dword"),
            ("xunknown8", "qword"),
        ] {
            renames.push((old, new.into()));
        }
        // `uint1` becomes `uint8_t` while `uint8` exists, so look all of them up first.
        let types = glb.types_mut()?;
        let found: Vec<(TypeId, String)> = renames
            .into_iter()
            .filter_map(|(old, new)| Some((types.find_by_name(old)?, new)))
            .collect();
        for (id, name) in found {
            types.set_name(id, &name)?;
        }
        for (option, value) in [
            (options::ELEM_NULLPRINTING, ("on", "")),
            (options::ELEM_INPLACEOPS, ("on", "")),
            (ELEM_READONLY, ("on", "")),
            (options::ELEM_COMMENTSTYLE, ("cplusplus", "")),
            (options::ELEM_COMMENTINSTRUCTION, ("warning", "off")),
            (options::ELEM_BRACEFORMAT, ("function", "next")),
            (options::ELEM_MAXLINEWIDTH, ("110", "")),
        ] {
            let id = ElementId::find(option.get_name(), 0);
            OptionDatabase::set(glb, id, value.0, value.1, "")?;
        }
        Ok(())
    }

    fn code_address(&mut self, address: Address) -> Result<GhidraAddress> {
        let space = self
            .arch()
            .manager
            .get_default_code_space()
            .ok_or_else(|| Error::Lowlevel("missing code space".into()))?;
        Ok(GhidraAddress::new(space, address))
    }

    fn data_address(&mut self, address: Address) -> Result<GhidraAddress> {
        let address = address.wrapping_sub(self.data_bias);
        let space = self
            .arch()
            .manager
            .get_default_data_space()
            .ok_or_else(|| Error::Lowlevel("missing data space".into()))?;
        Ok(GhidraAddress::new(space, address))
    }

    fn global_scope(&mut self) -> Result<ScopeId> {
        self.arch()
            .symboltab_ref()?
            .get_global_scope()
            .ok_or_else(|| Error::Lowlevel("missing global scope".into()))
    }

    /// Declares a function, or updates it when something about it changed.
    pub fn declare_function(&mut self, address: Address, facts: &FunctionFacts) -> CoreResult<()> {
        if self.declared.get(&address) == Some(facts) {
            return Ok(());
        }
        guard(address, || self.declare_function_inner(address, facts))
    }

    fn declare_function_inner(&mut self, address: Address, facts: &FunctionFacts) -> Result<()> {
        self.set_own_address(address)?;
        let scope = self.global_scope()?;
        let symbol = match self.functions.get(&address) {
            Some(&symbol) => {
                self.arch()
                    .symboltab_mut()?
                    .scope_rename_symbol(scope, symbol, &facts.name)?;
                symbol
            }
            None => {
                let at = self.code_address(address)?;
                let symbol = Database::scope_add_function(self.arch(), scope, &at, &facts.name)?;
                self.functions.insert(address, symbol);
                symbol
            }
        };
        let previous = self.declared.get(&address).cloned().unwrap_or_default();
        if !self.declared.contains_key(&address)
            || previous.sig != facts.sig
            || previous.cleanup != facts.cleanup
        {
            self.set_signature(symbol, facts)?;
        }
        if previous.locals != facts.locals {
            self.set_debug_locals(address, symbol, &facts.locals)?;
        }
        if let Some(callee) = Callee::of(&facts.name) {
            self.senders.insert(address, callee);
        }
        self.declared.insert(address, facts.clone());
        Ok(())
    }

    fn set_signature(&mut self, symbol: SymbolId, facts: &FunctionFacts) -> Result<()> {
        let pieces = match &facts.sig {
            Some(sig) => {
                let model = facts.is_message.then(|| messages::model(&facts.name));
                Some(self.pieces(&facts.name, sig, model)?)
            }
            None => None,
        };
        let noreturn = facts.sig.as_ref().is_some_and(|sig| sig.noreturn);
        let is_unstated = facts
            .sig
            .as_ref()
            .is_some_and(|sig| sig.ret == CType::Unstated);
        let cleanup = facts.cleanup;
        let fixup = self.fixup(&facts.name)?;
        self.arch().with_function(symbol, |fd, glb| match pieces {
            Some(pieces) => {
                lock_prototype(fd, glb, &pieces)?;
                clean_up(fd, glb, cleanup);
                if is_unstated {
                    let mut proto = std::mem::take(fd.get_func_proto_mut());
                    proto.set_output_lock(false, glb);
                    *fd.get_func_proto_mut() = proto;
                }
                fd.get_func_proto_mut().set_no_return(noreturn);
                if let Some(fixup) = fixup {
                    fd.get_func_proto_mut().set_inject_id(fixup);
                }
                Ok(())
            }
            None => {
                unlock_prototype(fd, glb);
                clean_up(fd, glb, cleanup);
                if let Some(fixup) = fixup {
                    fd.get_func_proto_mut().set_inject_id(fixup);
                }
                Ok(())
            }
        })
    }

    fn pieces(
        &mut self,
        name: &str,
        sig: &FuncSig,
        model: Option<&str>,
    ) -> Result<PrototypePieces> {
        let mut intypes = Vec::new();
        let mut innames = Vec::new();
        for (n, param) in sig.params.iter().enumerate() {
            intypes.push(self.lower_param(&param.ty)?);
            innames.push(match param.name.as_str() {
                "" => format!("param_{}", n + 1),
                name => name.to_string(),
            });
        }
        let outtype = Some(self.lower(&sig.ret)?);
        let glb = self.arch();
        let model = model.and_then(|name| glb.get_model(name)).or(glb.defaultfp);
        Ok(PrototypePieces {
            model,
            name: name.to_string(),
            outtype,
            first_var_arg_slot: if sig.variadic {
                intypes.len() as i32
            } else {
                -1
            },
            intypes,
            innames,
        })
    }

    fn set_debug_locals(
        &mut self,
        address: Address,
        symbol: SymbolId,
        locals: &[StackLocal],
    ) -> Result<()> {
        let mut lowered = Vec::new();
        for local in locals {
            // A type that cannot be expressed only costs its own variable.
            if let Ok(ty) = self.lower(&local.ty) {
                lowered.push((local, ty));
            }
        }
        let old = self.debug_locals.remove(&address).unwrap_or_default();
        let added = self.arch().with_function(symbol, |fd, glb| {
            let scope = local_scope(fd)?;
            for symbol in old {
                glb.symboltab_mut()?.scope_remove_symbol(scope, symbol);
            }
            let stack = glb
                .manager
                .get_stack_space()
                .ok_or_else(|| Error::Lowlevel("missing stack space".into()))?;
            let mask = stack.get_highest();
            let mut added = Vec::new();
            for (local, ty) in lowered {
                let at = GhidraAddress::new(stack.clone(), local.offset as u64 & mask);
                let table = glb.symboltab_ref()?;
                if table
                    .scope_find_addr(scope, &at, &GhidraAddress::invalid())
                    .is_some()
                {
                    continue; // Scopes that reuse a slot cannot both be shown.
                }
                let entry = Database::scope_add_symbol_at(
                    glb,
                    scope,
                    &local.name,
                    Some(ty),
                    &at,
                    &GhidraAddress::invalid(),
                )?;
                let id = glb.symboltab_ref()?.entry(entry).get_symbol();
                lock_symbol(glb, scope, id)?;
                added.push(id);
            }
            Ok(added)
        })?;
        self.debug_locals.insert(address, added);
        Ok(())
    }

    /// Declares a global object. Unknown types get a placeholder of the given size.
    /// Whether loads from here print the value found in the file instead of a variable.
    pub fn set_constant(&mut self, address: Address, size: u64, constant: bool) -> Result<()> {
        if self.constants.insert(address, constant) == Some(constant) {
            return Ok(());
        }
        let start = self.data_address(address)?;
        let Some(space) = start.get_space() else {
            return Ok(());
        };
        let first = start.get_offset();
        let range = Range::new(space.clone(), first, first + size.max(1) - 1);
        let glb = self.arch();
        let manager = glb.manager.clone();
        let symbols = glb.symboltab_mut()?;
        if constant {
            symbols.set_property_range(Varnode::READONLY, &range, &manager);
        } else {
            symbols.clear_property_range(Varnode::READONLY, &range, &manager);
        }
        Ok(())
    }

    pub fn declare_data(
        &mut self,
        address: Address,
        name: &str,
        ty: Option<&CType>,
        size: u64,
    ) -> CoreResult<()> {
        let wanted = (name.to_string(), ty.cloned());
        if self.data.get(&address) == Some(&wanted) {
            return Ok(());
        }
        guard(address, || {
            let id = match ty {
                Some(ty) => self.lower(ty)?,
                None => self.lower(&match size {
                    2 | 4 | 8 => CType::Unknown { size },
                    0 | 1 => CType::Unknown { size: 1 },
                    n => CType::Array(Box::new(CType::Unknown { size: 1 }), n.min(1 << 20)),
                })?,
            };
            let scope = self.global_scope()?;
            let at = self.data_address(address)?;
            let glb = self.arch();
            let nowhere = GhidraAddress::invalid();
            if let Some(entry) = glb.symboltab_ref()?.scope_find_addr(scope, &at, &nowhere) {
                let old = glb.symboltab_ref()?.entry(entry).get_symbol();
                if glb.symboltab_ref()?.symbol(old).is_function() {
                    return Ok(());
                }
                glb.symboltab_mut()?.scope_remove_symbol(scope, old);
            }
            let span = glb.types_mut()?.get(id).get_size().max(1);
            while let Some(entry) = glb.symboltab_ref()?.scope_find_overlap(scope, &at, span) {
                let old = glb.symboltab_ref()?.entry(entry).get_symbol();
                // A guess never displaces something known.
                if ty.is_none() || glb.symboltab_ref()?.symbol(old).is_type_locked() {
                    return Ok(());
                }
                if glb.symboltab_ref()?.symbol(old).is_function() {
                    return Ok(());
                }
                glb.symboltab_mut()?.scope_remove_symbol(scope, old);
            }
            let entry = Database::scope_add_symbol_at(glb, scope, name, Some(id), &at, &nowhere)?;
            if ty.is_some() {
                let id = glb.symboltab_ref()?.entry(entry).get_symbol();
                lock_symbol(glb, scope, id)?;
            }
            Ok(())
        })?;
        self.data.insert(address, wanted);
        Ok(())
    }

    /// Declares the pointer slot of an imported function that lives at a made-up address.
    pub fn declare_import(
        &mut self,
        slot: Address,
        stand_in: Address,
        name: &str,
    ) -> CoreResult<()> {
        let wanted = (name.to_string(), None);
        if self.data.get(&slot) == Some(&wanted) {
            return Ok(());
        }
        guard(slot, || {
            let scope = self.global_scope()?;
            let at = self.data_address(slot)?;
            let target = self.code_address(stand_in)?;
            let glb = self.arch();
            if let Some(entry) =
                glb.symboltab_ref()?
                    .scope_find_addr(scope, &at, &GhidraAddress::invalid())
            {
                let old = glb.symboltab_ref()?.entry(entry).get_symbol();
                glb.symboltab_mut()?.scope_remove_symbol(scope, old);
            }
            Database::scope_add_external_ref(glb, scope, &at, &target, name)?;
            Ok(())
        })?;
        self.data.insert(slot, wanted);
        Ok(())
    }

    /// Arrays decay in parameters.
    fn lower_param(&mut self, ty: &CType) -> Result<TypeId> {
        match self.types.resolve(ty).clone() {
            CType::Array(element, _) => self.lower(&element.pointer_to()),
            sig @ CType::Function(_) => self.lower(&sig.pointer_to()),
            _ => self.lower(ty),
        }
    }

    fn lower(&mut self, ty: &CType) -> Result<TypeId> {
        let pointer = i32::from(self.model.pointer);
        let types = self.program.architecture().types_mut()?;
        match ty {
            CType::Void | CType::Unstated => types.get_type_void(),
            CType::Bool => types.get_base(1, TypeMetatype::Bool),
            CType::Char => types.get_type_char(1),
            CType::WChar { size } => types.get_type_char(i32::from(*size)),
            CType::Int { size, signed } => {
                let kind = if *signed {
                    TypeMetatype::Int
                } else {
                    TypeMetatype::Uint
                };
                match (size, signed) {
                    (1, true) => types.get_base_no_char(1, kind),
                    _ => types.get_base(i32::from(*size), kind),
                }
            }
            CType::Float { size } => types.get_base(i32::from(*size), TypeMetatype::Float),
            CType::Unknown {
                size: size @ (1 | 2 | 4 | 8),
            } => types.get_base(*size as i32, TypeMetatype::Unknown),
            CType::Unknown { size } => {
                let byte = types.get_base(1, TypeMetatype::Unknown)?;
                types.get_type_array(array_len(*size)?, byte)
            }
            CType::Pointer(target) => {
                let hop = usize::from(matches!(**target, CType::Named(_)));
                self.hops += hop;
                let target = match &**target {
                    CType::Named(name) if self.is_far(name) => self.mention(name),
                    target => self.lower(target),
                };
                self.hops -= hop;
                self.arch()
                    .types_mut()?
                    .get_type_pointer(pointer, target?, 1)
            }
            CType::Array(element, len) => {
                let element = self.lower(element)?;
                self.arch()
                    .types_mut()?
                    .get_type_array(array_len(*len)?, element)
            }
            CType::Function(sig) => {
                // Only what belongs to the platform removes its own arguments.
                let is_plain = self.has_stdcall && !self.in_platform;
                let pieces = self.pieces("", sig, is_plain.then_some("__cdecl"))?;
                TypeFactory::get_type_code_proto(self.arch(), &pieces)
            }
            CType::Named(name) => self.lower_named(name),
        }
    }

    /// Everything on a platform leads to everything else in the end. Structures that are this many
    /// pointers away stay a name until something closer mentions them.
    fn is_far(&self, name: &str) -> bool {
        self.hops > MOST_HOPS
            && (self.lowered.contains_key(name)
                || (self.catalog.is_some_and(|catalog| catalog.has_struct(name))
                    && self.types.types.get(name).is_none_or(TypeDef::is_open)))
    }

    fn mention(&mut self, name: &str) -> Result<TypeId> {
        if let Some(&id) = self.lowered.get(name) {
            return Ok(id);
        }
        let id = self.arch().types_mut()?.get_type_struct(name)?;
        self.described.insert(name.to_string(), usize::MAX);
        self.lowered.insert(name.to_string(), id);
        Ok(id)
    }

    fn lower_named(&mut self, name: &str) -> Result<TypeId> {
        let lowered = self.lowered.get(name).copied();
        let reached = self.described.get(name).copied();
        if let Some(id) = lowered
            && reached.is_none_or(|hops| hops <= self.hops)
        {
            return Ok(id);
        }
        if !self.is_platform(name) {
            return self.define_named(name);
        }
        self.described.insert(name.to_string(), self.hops);
        let before = std::mem::replace(&mut self.in_platform, true);
        let id = match (lowered, reached) {
            // Known, but what it leads to may not be.
            (Some(id), Some(hops)) if hops != usize::MAX => {
                let parts: Vec<CType> = match self.types.types.get(name).map(|def| &def.kind) {
                    Some(TypeKind::Typedef(target)) => vec![target.clone()],
                    Some(TypeKind::Struct { fields, .. } | TypeKind::Union { fields, .. }) => {
                        fields.iter().map(|field| field.ty.clone()).collect()
                    }
                    _ => Vec::new(),
                };
                parts
                    .iter()
                    .try_for_each(|part| self.lower(part).map(|_| ()))
                    .map(|()| id)
            }
            _ => self.define_named(name),
        };
        self.in_platform = before;
        id
    }

    fn define_named(&mut self, name: &str) -> Result<TypeId> {
        self.describe(name);
        let kind = self
            .types
            .types
            .get(name)
            .map_or(TypeKind::Opaque, |def| def.kind.clone());
        match kind {
            TypeKind::Typedef(target) => {
                let target = self.lower(&target)?;
                // A struct can refer to a typedef that is being lowered right now.
                if let Some(&id) = self.lowered.get(name) {
                    return Ok(id);
                }
                let types = self.arch().types_mut()?;
                let id = match types.find_by_name(name) {
                    // `int32_t` and friends are already what the backend calls them.
                    Some(existing) => existing,
                    None => types.get_typedef(target, name, 0, 0)?,
                };
                self.lowered.insert(name.to_string(), id);
                Ok(id)
            }
            TypeKind::Enum {
                size,
                signed,
                variants,
            } => {
                let types = self.arch().types_mut()?;
                // The size of new enums is a setting, which can only be changed through markup.
                let config = format!("<enum size=\"{size}\" signed=\"{signed}\"/>");
                let mut decoder = XmlDecode::new(None, 0);
                decoder.ingest_stream(config.as_bytes())?;
                types.parse_enum_config(&mut decoder)?;
                let id = types.get_type_enum(name)?;
                let mask = if size >= 8 {
                    u64::MAX
                } else {
                    (1 << (u32::from(size) * 8)) - 1
                };
                // The first name of a value wins, as aliases usually come later.
                let mut values = BTreeMap::new();
                for (variant, value) in &variants {
                    values
                        .entry(*value as u64 & mask)
                        .or_insert_with(|| variant.clone());
                }
                types.set_enum_values(&values, id);
                self.lowered.insert(name.to_string(), id);
                Ok(id)
            }
            TypeKind::Opaque => {
                let id = self.arch().types_mut()?.get_type_struct(name)?;
                self.lowered.insert(name.to_string(), id);
                Ok(id)
            }
            TypeKind::Struct { size, fields } => {
                let id = self.arch().types_mut()?.get_type_struct(name)?;
                self.lowered.insert(name.to_string(), id);
                let mut layout = Layout::default();
                for field in &fields {
                    // Bit-fields share their storage unit, which is named after the first.
                    if field.offset < layout.end || field.offset >= size {
                        continue;
                    }
                    let ty = self.lower(&field.ty)?;
                    let types = self.arch().types_mut()?;
                    let field_size = types.get(ty).get_size().max(0) as u64;
                    if field_size == 0 || field.offset + field_size > size {
                        continue;
                    }
                    layout.pad(types, field.offset)?;
                    let align = types.get(ty).get_alignment().max(1) as u64;
                    if field.offset % align == 0 {
                        layout.push(&field.name, ty, field.offset + field_size);
                    } else {
                        // The backend cannot misalign a field. Bytes keep the layout right.
                        layout.push_bytes(types, &field.name, field_size)?;
                    }
                }
                if !layout.fields.is_empty() || size > 0 {
                    let types = self.arch().types_mut()?;
                    let align = layout.align(types);
                    if size.next_multiple_of(align) != layout.end.next_multiple_of(align) {
                        layout.pad(types, size)?;
                    }
                    types.assign_raw_fields_struct(id, &mut layout.fields, &mut [])?;
                }
                Ok(id)
            }
            TypeKind::Union { fields, .. } => {
                let id = self.arch().types_mut()?.get_type_union(name)?;
                self.lowered.insert(name.to_string(), id);
                let mut lowered = Vec::new();
                for (n, field) in fields.iter().enumerate() {
                    let ty = self.lower(&field.ty)?;
                    if self.arch().types_mut()?.get(ty).get_size() > 0 {
                        lowered.push(TypeField::new(n as i32, 0, &field.name, ty));
                    }
                }
                if !lowered.is_empty() {
                    self.arch()
                        .types_mut()?
                        .assign_raw_fields_union(id, &mut lowered)?;
                }
                Ok(id)
            }
        }
    }

    pub fn decompile(
        &mut self,
        address: Address,
        edits: &LocalEdits,
        leaves: &[Address],
        around: &dyn Surroundings,
    ) -> CoreResult<Decompilation> {
        let result = guard(address, || {
            self.mark_tail_calls(address, leaves)?;
            self.decompile_inner(address, edits, around)
        });
        let known = self.declared.get(&address).cloned().unwrap_or_default();
        let plain = known.without_structures();
        if result.is_ok() || plain == known {
            return result;
        }
        // The decompiler cannot index into a part of a union, which strings are made of. Code with
        // plainer types is better than none.
        let again = guard(address, || {
            self.set_facts(address, plain)?;
            self.decompile_inner(address, edits, around)
        });
        guard(address, || self.set_facts(address, known))?;
        again.or(result)
    }

    fn set_facts(&mut self, address: Address, facts: FunctionFacts) -> Result<()> {
        if let Some(&symbol) = self.functions.get(&address) {
            self.set_signature(symbol, &facts)?;
            self.set_debug_locals(address, symbol, &facts.locals)?;
            self.declared.insert(address, facts);
        }
        Ok(())
    }

    /// Jumps to other functions are calls that return right after.
    fn mark_tail_calls(&mut self, address: Address, leaves: &[Address]) -> Result<()> {
        let Some(&symbol) = self.functions.get(&address) else {
            return Ok(());
        };
        let sites = leaves
            .iter()
            .map(|&at| self.code_address(at))
            .collect::<Result<Vec<_>>>()?;
        self.arch().with_function(symbol, |fd, _| {
            // What earlier rounds thought of calls may depend on types that have changed.
            fd.get_override().clear();
            for site in &sites {
                fd.get_override().insert_flow_override(site, "callreturn")?;
            }
            Ok(())
        })
    }

    fn decompile_inner(
        &mut self,
        address: Address,
        edits: &LocalEdits,
        around: &dyn Surroundings,
    ) -> Result<Decompilation> {
        let symbol = *self
            .functions
            .get(&address)
            .ok_or_else(|| Error::Lowlevel("not a known function".into()))?;
        let mut types = BTreeMap::new();
        for (name, ty) in &edits.types {
            types.insert(name.clone(), self.lower(ty)?);
        }
        let facts = self.declared.get(&address).cloned().unwrap_or_default();
        self.type_messages(address, symbol, 3, &|at| around.text_at(at), &|at| {
            around.edited(at)
        })?;
        self.type_variadic_calls(symbol, around)?;
        let (xml, places, original) = self.arch().with_function(symbol, |fd, glb| {
            if fd.has_no_code() {
                return Err(Error::Lowlevel("there is no code here".into()));
            }
            let result = analyze(fd, glb)
                .and_then(|()| {
                    if edits.is_empty() {
                        Ok(Edited::default())
                    } else {
                        apply_edits(fd, glb, edits, &types)
                    }
                })
                .and_then(|edited| {
                    let printed = print(fd, glb)?;
                    Ok((printed, edited))
                });
            glb.clear_analysis(fd);
            let ((xml, places), edited) = result?;
            // Edits belong to this run only. The next one starts from the same baseline.
            let scope = local_scope(fd)?;
            for id in &edited.symbols {
                glb.symboltab_mut()?.scope_remove_symbol(scope, *id);
            }
            Ok((xml, places, edited))
        })?;
        if original.touched_prototype || !original.debug_locals_intact {
            self.set_signature(symbol, &facts)?;
        }
        if !original.debug_locals_intact {
            self.debug_locals.remove(&address);
            self.set_debug_locals(address, symbol, &facts.locals)?;
        }
        let root =
            markup::parse(&xml).ok_or_else(|| Error::Lowlevel("unreadable markup".into()))?;
        let mut offsets = HashMap::new();
        for local in &facts.locals {
            offsets.insert(local.name.clone(), local.offset);
        }
        let reader = Reader {
            name: facts.name.clone(),
            places,
            around,
            original: original.names,
            offsets,
            declared: Vec::new(),
            proto: 0..0,
        };
        let mut out = reader.read(address, &root);
        let locals = facts.locals.iter().filter(|local| !local.is_learned);
        let params = facts.sig.iter().flat_map(|sig| &sig.params);
        let chosen = locals.map(|local| local.name.clone());
        let chosen = chosen.chain(params.map(|param| param.name.clone()));
        names::improve(&mut out, &chosen.collect(), |callee| {
            around.parameters(callee)
        });
        let dialect = if !self.objc.is_empty() {
            Dialect::ObjectiveC
        } else if self.is_windows {
            Dialect::Windows
        } else {
            Dialect::Plain
        };
        let is_class = |name: &str| {
            self.objc.is_class(name) || self.catalog.is_some_and(|catalog| catalog.has_class(name))
        };
        idioms::apply(&mut out, dialect, &self.objc, &is_class);
        // The signature is the first thing in the listing.
        out.signature = signature_of(&out);
        Ok(out)
    }

    /// Finds out what a function takes, returns and does with memory. `is_open` leaves out what
    /// is known about its prototype.
    pub fn study(
        &mut self,
        address: Address,
        leaves: &[Address],
        is_open: bool,
        known: &Known,
        edited: &dyn Fn(Address) -> Option<FuncSig>,
    ) -> CoreResult<Study> {
        guard(address, || {
            self.mark_tail_calls(address, leaves)?;
            let symbol = *self
                .functions
                .get(&address)
                .ok_or_else(|| Error::Lowlevel("not a known function".into()))?;
            if is_open {
                self.arch().with_function(symbol, |fd, glb| {
                    unlock_prototype(fd, glb);
                    Ok(())
                })?;
            }
            self.type_messages(address, symbol, 1, &|_| None, edited)?;
            let study = self.arch().with_function(symbol, |fd, glb| {
                if fd.has_no_code() {
                    return Err(Error::Lowlevel("there is no code here".into()));
                }
                let result = analyze(fd, glb).map(|()| study::read(fd, glb, known));
                glb.clear_analysis(fd);
                result
            });
            if is_open && let Some(facts) = self.declared.get(&address).cloned() {
                self.set_signature(symbol, &facts)?;
            }
            study
        })
    }

    /// Adds structures that were found in the code. Known types stay as they are.
    pub fn add_types(&mut self, found: &TypeLibrary) -> CoreResult<()> {
        let mut unfinished = Vec::new();
        for (name, def) in &found.types {
            if !self.types.types.get(name).is_none_or(TypeDef::is_open) {
                continue;
            }
            self.types.types.insert(name.clone(), def.clone());
            // Mentioned already, when all that was known was the name.
            if self.lowered.remove(name).is_some() {
                unfinished.push(name.clone());
            }
        }
        for name in unfinished {
            guard(0, || self.lower_named(&name).map(|_| ()))?;
        }
        Ok(())
    }

    /// Gives calls such as `printf("%d", x)` the arguments their format string asks for.
    /// The prototype alone says `...`, which hides them.
    fn type_variadic_calls(&mut self, symbol: SymbolId, around: &dyn Surroundings) -> Result<()> {
        let formatted: HashMap<Address, FunctionFacts> = self
            .declared
            .iter()
            .filter(|(_, facts)| {
                !facts.is_message
                    && facts.sig.as_ref().is_some_and(|sig| {
                        sig.variadic && sig.params.last().is_some_and(|p| p.name == "format")
                    })
            })
            .map(|(&address, facts)| (address, facts.clone()))
            .collect();
        if formatted.is_empty() {
            return Ok(());
        }
        let calls = self.arch().with_function(symbol, |fd, glb| {
            if fd.has_no_code() {
                return Ok(Vec::new());
            }
            let result = analyze(fd, glb);
            let mut calls = Vec::new();
            for n in 0..fd.num_calls() {
                let spec = fd.call_spec(fd.get_call_specs(n));
                let entry = spec.get_entry_address();
                if entry.is_invalid() {
                    continue;
                }
                let Some(facts) = formatted.get(&entry.get_offset()) else {
                    continue;
                };
                let op = spec.get_op();
                // Input 0 is the target of the call.
                let slot = facts.sig.as_ref().map_or(0, |sig| sig.params.len()) as i32;
                if let Some(text) = constant_input(fd, op, slot).and_then(|at| around.text_at(at)) {
                    calls.push((fd.op(op).get_addr().get_offset(), entry.get_offset(), text));
                }
            }
            glb.clear_analysis(fd);
            result.map(|()| calls)
        })?;
        for (site, callee, text) in calls {
            let facts = &formatted[&callee];
            let Some(mut sig) = facts.sig.clone() else {
                continue;
            };
            let is_scan = facts.name.contains("scanf");
            let Some(extra) = crate::format::arguments(&text, is_scan, self.model) else {
                continue;
            };
            let fixed = sig.params.len();
            sig.params.extend(extra.into_iter().map(|ty| Param {
                name: String::new(),
                ty,
            }));
            sig.variadic = false;
            let pieces = self.pieces(&facts.name, &sig, None)?;
            self.override_prototype(symbol, site, pieces, Some(fixed))?;
        }
        Ok(())
    }
}

/// The value of a call argument when it is a constant, looking through copies.
fn constant_input(fd: &Funcdata, op: OpId, slot: i32) -> Option<Address> {
    if slot >= fd.op(op).num_input() {
        return None;
    }
    let mut value = fd.op(op).get_in(slot);
    for _ in 0..8 {
        let vn = fd.vn(value);
        if vn.is_constant() {
            return Some(vn.get_offset());
        }
        let def = fd.op(vn.get_def()?);
        value = match def.code() {
            OpCode::Copy | OpCode::Cast => def.get_in(0),
            // Pointers to globals print as `base + address` with a zero base.
            OpCode::Ptrsub if fd.vn(def.get_in(0)).is_constant() => def.get_in(1),
            _ => return None,
        };
    }
    None
}

/// Fields in order. The backend computes offsets itself, so gaps become explicit padding.
#[derive(Default)]
struct Layout {
    fields: Vec<TypeField>,
    end: u64,
}

impl Layout {
    fn push(&mut self, name: &str, ty: TypeId, end: u64) {
        self.fields.push(TypeField::new(-1, -1, name, ty));
        self.end = end;
    }

    fn push_bytes(&mut self, types: &mut TypeFactory, name: &str, count: u64) -> Result<()> {
        let byte = types.get_base(1, TypeMetatype::Unknown)?;
        let ty = types.get_type_array(array_len(count)?, byte)?;
        self.push(name, ty, self.end + count);
        Ok(())
    }

    fn pad(&mut self, types: &mut TypeFactory, to: u64) -> Result<()> {
        if to > self.end {
            let name = format!("_pad_{:x}", self.end);
            self.push_bytes(types, &name, to - self.end)?;
        }
        Ok(())
    }

    fn align(&self, types: &TypeFactory) -> u64 {
        let aligns = self
            .fields
            .iter()
            .map(|f| types.get(f.tp).get_alignment().max(1) as u64);
        aligns.max().unwrap_or(1)
    }
}

fn too_large() -> Error {
    Error::Lowlevel("type too large".into())
}

fn array_len(len: u64) -> Result<i32> {
    // Flexible array members have no elements, which the backend cannot represent.
    i32::try_from(len.max(1)).map_err(|_| too_large())
}

fn local_scope(fd: &Funcdata) -> Result<ScopeId> {
    fd.get_scope_local()
        .ok_or_else(|| Error::Lowlevel("function has no scope".into()))
}

fn lock_symbol(glb: &mut Architecture, scope: ScopeId, id: SymbolId) -> Result<()> {
    let table = glb
        .symboltab
        .as_deref_mut()
        .ok_or_else(|| Error::Lowlevel("no symbols".into()))?;
    let types = glb
        .types
        .as_deref()
        .ok_or_else(|| Error::Lowlevel("no types".into()))?;
    table.scope_set_attribute(types, scope, id, Varnode::NAMELOCK | Varnode::TYPELOCK);
    Ok(())
}

fn lock_prototype(
    fd: &mut Funcdata,
    glb: &mut Architecture,
    pieces: &PrototypePieces,
) -> Result<()> {
    let mut proto = std::mem::take(fd.get_func_proto_mut());
    let result = proto.set_pieces(pieces, glb);
    *fd.get_func_proto_mut() = proto;
    result
}

/// Callers would have to guess what a function does to the stack.
fn clean_up(fd: &mut Funcdata, glb: &mut Architecture, cleanup: Cleanup) {
    let mut proto = std::mem::take(fd.get_func_proto_mut());
    if proto.get_model_extra_pop(glb) == ProtoModel::EXTRAPOP_UNKNOWN {
        match cleanup {
            Cleanup::Unknown => proto.set_extra_pop(ProtoModel::EXTRAPOP_UNKNOWN),
            Cleanup::Bytes(count) => proto.set_extra_pop(4 + i32::from(count)),
            Cleanup::Everything => proto.resolve_extra_pop(glb),
        }
    }
    *fd.get_func_proto_mut() = proto;
}

fn unlock_prototype(fd: &mut Funcdata, glb: &mut Architecture) {
    let mut proto = std::mem::take(fd.get_func_proto_mut());
    proto.set_input_lock(false, glb);
    proto.set_output_lock(false, glb);
    proto.set_model_lock(false);
    proto.set_no_return(false);
    *fd.get_func_proto_mut() = proto;
}

fn analyze(fd: &mut Funcdata, glb: &mut Architecture) -> Result<()> {
    let mut settled = HashSet::new();
    loop {
        analyze_once(fd, glb)?;
        // Functions that remove their own arguments, called through a pointer: only what it
        // points to says how many there are, which is found after the stack has been followed.
        let mut found = Vec::new();
        for n in 0..fd.num_calls() {
            let call = fd.get_call_specs(n);
            let op = fd.op(fd.call_spec(call).get_op());
            let place = op.get_addr().clone();
            if settled.contains(&place.get_offset()) {
                continue;
            }
            let assumed = fd.call_spec(call).get_effective_extra_pop();
            let proto = &mut fd.call_spec_mut(call).proto;
            if proto.is_input_locked(glb)
                && proto.get_model_extra_pop(glb) == ProtoModel::EXTRAPOP_UNKNOWN
            {
                let mut fixed = FuncProto::new();
                fixed.copy(proto)?;
                if fixed.get_extra_pop() == ProtoModel::EXTRAPOP_UNKNOWN {
                    fixed.resolve_extra_pop(glb);
                }
                if fixed.get_extra_pop() != assumed {
                    found.push((place, fixed));
                }
            }
        }
        if found.is_empty() || settled.len() > 200 {
            return Ok(());
        }
        for (place, proto) in found {
            settled.insert(place.get_offset());
            let overrides = fd.get_override();
            overrides.insert_proto_override(&place, Box::new(proto));
        }
    }
}

fn analyze_once(fd: &mut Funcdata, glb: &mut Architecture) -> Result<()> {
    if fd.is_proc_started() {
        glb.clear_analysis(fd);
    }
    glb.with_current_action(|action, glb| {
        action.reset(fd, glb);
        action.perform(fd, glb)
    })
    .map(|_| ())
}

struct Edited {
    /// New name to original name.
    names: HashMap<String, String>,
    symbols: Vec<SymbolId>,
    touched_prototype: bool,
    debug_locals_intact: bool,
}

impl Default for Edited {
    fn default() -> Self {
        Self {
            names: HashMap::new(),
            symbols: Vec::new(),
            touched_prototype: false,
            debug_locals_intact: true,
        }
    }
}

/// Applies edits to an analyzed function and analyzes it again.
fn apply_edits(
    fd: &mut Funcdata,
    glb: &mut Architecture,
    edits: &LocalEdits,
    types: &BTreeMap<String, TypeId>,
) -> Result<Edited> {
    let scope = local_scope(fd)?;
    let mut edited = Edited::default();

    let mut pieces = PrototypePieces {
        model: None,
        name: String::new(),
        outtype: None,
        intypes: Vec::new(),
        innames: Vec::new(),
        first_var_arg_slot: -1,
    };
    fd.get_func_proto_mut().get_pieces(&mut pieces, glb);
    for n in 0..pieces.innames.len() {
        let name = pieces.innames[n].clone();
        if let Some(&ty) = types.get(&name) {
            pieces.intypes[n] = ty;
            edited.touched_prototype = true;
        }
        if let Some(new) = edits.names.get(&name) {
            edited.names.insert(new.clone(), name);
            pieces.innames[n] = new.clone();
            edited.touched_prototype = true;
        }
    }

    let wanted: BTreeSet<&String> = edits.names.keys().chain(edits.types.keys()).collect();
    for original in wanted {
        let mut found = Vec::new();
        glb.symboltab_ref()?
            .scope_find_by_name(scope, original, &mut found);
        if found.is_empty()
            && let Some(stem) = names::stem(original)
        {
            // Automatic names begin with the type, which can be known better than last time.
            let table = glb.symboltab_ref()?;
            let all = table.scope(scope).nametree.values().copied();
            found.extend(all.filter(|&id| names::stem(table.symbol(id).get_name()) == Some(stem)));
        }
        let Some(&id) = found.iter().find(|&&id| {
            glb.symboltab_ref()
                .is_ok_and(|t| t.symbol(id).get_category() != Symbol::FUNCTION_PARAMETER)
        }) else {
            continue;
        };
        let was_locked = glb.symboltab_ref()?.symbol(id).is_type_locked();
        fd.remap_conflict_symbol(id, glb).ok();
        if let Some(&ty) = types.get(original) {
            Database::scope_retype_symbol(glb, scope, id, ty)?;
        }
        if let Some(new) = edits.names.get(original) {
            glb.symboltab_mut()?.scope_rename_symbol(scope, id, new)?;
            edited.names.insert(new.clone(), original.clone());
        }
        lock_symbol(glb, scope, id)?;
        if was_locked {
            edited.debug_locals_intact = false;
        }
        edited.symbols.push(id);
    }
    glb.clear_analysis(fd);
    if edited.touched_prototype {
        lock_prototype(fd, glb, &pieces)?;
    }
    analyze(fd, glb)?;
    Ok(edited)
}

type Places = HashMap<u64, Address>;

/// The listing as markup, and the instruction each operation came from.
fn print(fd: &mut Funcdata, glb: &mut Architecture) -> Result<(String, Places)> {
    let mut places = Places::new();
    let mut position = fd.begin_op_alive();
    while let Some(id) = position {
        let op = fd.op(id);
        places.insert(u64::from(op.get_time()), op.get_addr().get_offset());
        position = op.links(PcodeOp::INSERT_LIST).next;
    }
    let (xml, _) = glb.with_printer(Some(fd), |printer, context| {
        printer.set_markup(true);
        printer.set_output_stream(Vec::new());
        printer.set_packed_output(false);
        let result = printer.doc_function(context);
        let xml = String::from_utf8_lossy(printer.get_output_stream()).into_owned();
        printer.set_markup(false);
        result.map(|()| xml)
    })?;
    Ok((xml, places))
}

/// Remarks of the decompiler that say nothing about the program.
const NOISE: [&str; 2] = ["Globals starting with", " replaced with injection: "];

struct Reader<'a> {
    places: Places,
    around: &'a dyn Surroundings,
    original: HashMap<String, String>,
    /// Stack offsets of variables known from debug information.
    offsets: HashMap<String, i64>,
    /// What the function is called now.
    name: String,
    /// Line and name of each local declaration.
    declared: Vec<(usize, String)>,
    /// Lines holding the prototype.
    proto: std::ops::Range<usize>,
}

impl Reader<'_> {
    fn read(mut self, address: Address, root: &Node) -> Decompilation {
        let mut out = Decompilation {
            address,
            lines: vec![CodeLine::default()],
            ..Decompilation::default()
        };
        self.visit(root, None, false, &mut out);
        for line in &mut out.lines {
            tidy(&mut line.tokens);
        }
        // The decompiler keeps the name the function had when it was first shown.
        let heading = out.lines[self.proto.clone()]
            .iter_mut()
            .flat_map(|line| &mut line.tokens);
        for token in heading.filter(|t| t.kind == TokenKind::Function).take(1) {
            token.text.clone_from(&self.name);
        }
        self.drop_unused(&mut out);
        // What is left of `name_ptr` is the address of something in another library.
        for token in out.lines.iter_mut().flat_map(|line| &mut line.tokens) {
            if token.kind == TokenKind::Global
                && let Some(name) = token.text.strip_suffix("_ptr")
                && let Some(target) = self.around.resolve(name)
                && token.target.is_none_or(|known| known == target)
            {
                token.text = format!("&{name}");
                token.target = Some(target);
            }
        }
        out.lines.retain(|line| {
            let is_comment = line.tokens.iter().any(|t| t.kind == TokenKind::Comment);
            !is_comment || !NOISE.iter().any(|noise| line.text().contains(noise))
        });
        let is_blank = |line: &CodeLine| line.tokens.iter().all(|t| t.text.trim().is_empty());
        while out.lines.first().is_some_and(is_blank) {
            out.lines.remove(0);
        }
        while out.lines.last().is_some_and(is_blank) {
            out.lines.pop();
        }
        out
    }

    /// Variables named by debug information are declared even when their code was optimized away.
    fn drop_unused(&self, out: &mut Decompilation) {
        let declarations: HashMap<usize, &String> = self
            .declared
            .iter()
            .map(|(line, name)| (*line, name))
            .collect();
        // `push rax` only aligns the stack, yet it reads like a variable that is never used.
        let alignment = out.lines.iter().enumerate().find_map(|(n, line)| {
            let is_variable = |t: &&CodeToken| matches!(t.kind, TokenKind::Variable);
            let names: Vec<&str> = line
                .tokens
                .iter()
                .filter(is_variable)
                .map(|t| t.text.as_str())
                .collect();
            let [slot, register] = names[..] else {
                return None;
            };
            let uses = |name: &str| {
                let body = out
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(n, _)| !declarations.contains_key(n));
                body.flat_map(|(_, line)| &line.tokens)
                    .filter(|t| t.text == name)
                    .count()
            };
            let is_dead = slot.contains("Stack_")
                && matches!(register, "in_EAX" | "in_RAX" | "in_ECX" | "in_RCX")
                && line.text().trim_start().starts_with(&format!("{slot} = "))
                && !line.text().contains('*')
                && uses(slot) == 1
                && uses(register) == 1;
            is_dead.then_some(n)
        });
        let used: std::collections::HashSet<String> = out
            .lines
            .iter()
            .enumerate()
            .filter(|(n, _)| !declarations.contains_key(n) && Some(*n) != alignment)
            .flat_map(|(_, line)| &line.tokens)
            .filter(|token| matches!(token.kind, TokenKind::Variable | TokenKind::Param))
            .map(|token| token.text.clone())
            .collect();
        let mut n = 0;
        let mut kept = 0;
        out.lines.retain(|_| {
            let keep = Some(n) != alignment
                && declarations.get(&n).is_none_or(|name| used.contains(*name));
            kept += usize::from(keep && declarations.contains_key(&n));
            n += 1;
            keep
        });
        out.locals
            .retain(|local| local.is_param || used.contains(&local.name));
        if kept == 0
            && let Some(&(first, _)) = self.declared.first()
            && out
                .lines
                .get(first)
                .is_some_and(|line| line.text().trim().is_empty())
        {
            out.lines.remove(first);
        }
    }

    fn visit(
        &mut self,
        node: &Node,
        place: Option<Address>,
        in_proto: bool,
        out: &mut Decompilation,
    ) {
        let place = node
            .number("opref")
            .and_then(|op| self.places.get(&op).copied())
            .or(place);
        match node.name.as_str() {
            "break" => {
                out.lines.push(CodeLine {
                    indent: node.number("indent").unwrap_or(0) as usize,
                    tokens: Vec::new(),
                });
                return;
            }
            "vardecl" => self.declaration(node, in_proto, out),
            "funcproto" => {
                let first = out.lines.len() - 1;
                for child in &node.children {
                    self.visit(child, place, true, out);
                }
                self.proto = first..out.lines.len();
                return;
            }
            _ => {}
        }
        if !node.text.is_empty()
            && let Some(line) = out.lines.last_mut()
        {
            line.tokens.push(self.token(node, place));
        }
        for child in &node.children {
            self.visit(child, place, in_proto, out);
        }
    }

    fn token(&self, node: &Node, place: Option<Address>) -> CodeToken {
        let kind = match node.number("color") {
            Some(0) => TokenKind::Keyword,
            Some(1) => TokenKind::Comment,
            Some(2) => TokenKind::Type,
            Some(3) => TokenKind::Function,
            Some(4) => TokenKind::Variable,
            Some(5) if node.text.contains(['"', '\'']) => TokenKind::Text,
            Some(5) => TokenKind::Number,
            Some(6) => TokenKind::Param,
            Some(7) => TokenKind::Global,
            Some(9) => TokenKind::Error,
            _ => match node.name.as_str() {
                "field" | "bitfield" => TokenKind::Field,
                "label" => TokenKind::Label,
                "comment" => TokenKind::Comment,
                _ => TokenKind::Plain,
            },
        };
        let (text, target) = match kind {
            // Memory without a symbol prints as `uRam0000000100002000`.
            TokenKind::Global => match raw_address(&node.text, "Ram") {
                Some(address) => (format!("data_{address:x}"), Some(address)),
                None => {
                    let made_up = || {
                        let (_, digits) = node
                            .text
                            .split_once("str_")
                            .or(node.text.split_once("literal_"))
                            .or(node.text.split_once("data_"))?;
                        Address::from_str_radix(digits, 16).ok()
                    };
                    (
                        node.text.clone(),
                        self.around.resolve(&node.text).or_else(made_up),
                    )
                }
            },
            TokenKind::Function => (node.text.clone(), self.around.resolve(&node.text)),
            _ => match raw_address(&node.text, "code_r0x") {
                Some(address) => (format!("label_{address:x}"), Some(address)),
                None => (node.text.clone(), None),
            },
        };
        if kind == TokenKind::Global
            && node.text.starts_with("literal_")
            && let Some(literal) = target.and_then(|at| self.around.literal(at))
        {
            return CodeToken {
                text: literal.to_string(),
                kind: TokenKind::Text,
                address: place,
                target,
            };
        }
        // Text passed on without a type prints as the name of its symbol.
        if kind == TokenKind::Global
            && (node.text.starts_with("str_") || node.text.starts_with("cfstr_"))
            && let Some(literal) = target.and_then(|at| self.around.text_at(at))
        {
            let mut text: String = literal
                .chars()
                .take(160)
                .flat_map(char::escape_default)
                .collect();
            text = text.replace("\\'", "'");
            let dots = if literal.chars().nth(160).is_some() {
                "..."
            } else {
                ""
            };
            let at = if node.text.starts_with("cf") { "@" } else { "" };
            return CodeToken {
                text: format!("{at}\"{text}\"{dots}"),
                kind: TokenKind::Text,
                address: place,
                target,
            };
        }
        CodeToken {
            text,
            kind,
            address: place,
            target,
        }
    }

    fn declaration(&mut self, node: &Node, is_param: bool, out: &mut Decompilation) {
        let mut parts = Vec::new();
        node.leaves(&mut parts);
        let Some(name) = parts
            .iter()
            .find(|leaf| leaf.name == "variable" && matches!(leaf.number("color"), Some(4 | 6)))
            .map(|leaf| leaf.text.clone())
        else {
            return;
        };
        let ty: String = parts
            .iter()
            .filter(|leaf| leaf.name != "variable")
            .map(|leaf| leaf.text.as_str())
            .collect();
        let original = self
            .original
            .get(&name)
            .cloned()
            .unwrap_or_else(|| name.clone());
        if !is_param {
            self.declared.push((out.lines.len() - 1, name.clone()));
        }
        out.locals.push(LocalVar {
            storage: match self.offsets.get(&original) {
                Some(&offset) => stack_slot(offset),
                None if is_param => format!("argument {}", out.locals.len() + 1),
                None => storage_of(&original),
            },
            name,
            original,
            ty: ty.trim().to_string(),
            is_param,
        });
    }
}

/// The prototype in the listing, as one line.
fn signature_of(code: &Decompilation) -> String {
    let lines = code.lines.iter();
    let lines = lines.skip_while(|line| {
        line.tokens
            .iter()
            .all(|t| t.kind == TokenKind::Comment || t.text.trim().is_empty())
    });
    let text: Vec<String> = lines
        .map(CodeLine::text)
        .take_while(|line| !line.trim_start().starts_with('{'))
        .collect();
    let text = text.join(" ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Spacing as people write it, and `stdout` for the pointer the loader fills in.
fn tidy(tokens: &mut Vec<CodeToken>) {
    let mut n = 0;
    while n < tokens.len() {
        // `(text->heap).size` needs no brackets.
        if tokens[n].text == "("
            && let [value, arrow, field, close, dot, ..] = &tokens[n + 1..]
            && matches!(value.kind, TokenKind::Variable | TokenKind::Param)
            && arrow.text == "->"
            && field.kind == TokenKind::Field
            && close.text == ")"
            && dot.text == "."
        {
            tokens.remove(n + 4);
            tokens.remove(n);
            continue;
        }
        if tokens[n].text == "," && tokens.get(n + 1).is_some_and(|t| !t.text.starts_with(' ')) {
            tokens[n].text.push(' ');
        }
        let next = tokens.get(n + 1);
        let names_function = tokens
            .get(n + 2)
            .is_some_and(|t| t.kind == TokenKind::Function);
        if tokens[n].text == "*" && next.is_some_and(|t| t.text == " ") && names_function {
            tokens.remove(n + 1);
        }
        if tokens[n].text == "*"
            && let Some(next) = tokens.get_mut(n + 1)
            && next.kind == TokenKind::Global
            && let Some(name) = next.text.strip_suffix("_ptr")
        {
            next.text = match name {
                "__stdinp" => "stdin",
                "__stdoutp" => "stdout",
                "__stderrp" => "stderr",
                name => name,
            }
            .to_string();
            tokens.remove(n);
        }
        n += 1;
    }
}

fn raw_address(name: &str, marker: &str) -> Option<Address> {
    let (kind, digits) = name.split_once(marker)?;
    if digits.len() < 8 || kind.len() > 4 {
        return None;
    }
    Address::from_str_radix(digits, 16).ok()
}

fn stack_slot(offset: i64) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    format!("stack[{sign}{:#x}]", offset.unsigned_abs())
}

/// Automatic names encode where a variable lives.
fn storage_of(original: &str) -> String {
    if let Some((_, tail)) = original.split_once("Stack_")
        && let Ok(offset) = u64::from_str_radix(tail, 16)
    {
        return stack_slot(-(offset as i64));
    }
    if original.starts_with("in_") || original.starts_with("extraout_") {
        return original.rsplit('_').next().unwrap_or("").to_string();
    }
    "register".into()
}

thread_local! {
    /// Whether a panic on this thread becomes an error, which is not worth printing.
    static GUARDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static QUIET: std::sync::Once = std::sync::Once::new();

/// The decompiler reports some malformed input by panicking.
fn guard<R>(address: Address, run: impl FnOnce() -> Result<R>) -> CoreResult<R> {
    let failed = |message: String| CoreError::AnalysisFailed {
        addr: address,
        message,
    };
    let was_guarded = GUARDED.replace(true);
    QUIET.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !GUARDED.get() {
                report(info);
            }
        }));
    });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    GUARDED.set(was_guarded);
    match result {
        Ok(result) => result.map_err(|err| failed(err.explain().to_string())),
        Err(payload) => Err(failed(
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
                .unwrap_or_else(|| "the decompiler failed".into()),
        )),
    }
}
