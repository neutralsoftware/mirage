use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mirage_core::catalog::Catalog;
use mirage_core::cparse::{parse_header, parse_signature, parse_type};
use mirage_core::cxx::Runtime;
use mirage_core::libs::{find_prototype, standard_library};
use mirage_core::{
    Address, AnalysisEngine, ArchKind, BinaryFormat, BinaryInfo, CType, CallEdge, CallGraph,
    CoreError, CoreResult, DataModel, DataSymbol, Decompilation, ExportInfo, FuncSig, FunctionInfo,
    FunctionOrigin, ImportInfo, Instruction, LoadOptions, Param, ProcessorInfo, Progress,
    ProjectAnnotations, SourceLocation, StringInfo, TextEncoding, TypeDef, TypeLibrary, Xref,
    XrefKind, XrefTable,
};

use crate::backend::{Backend, Cleanup, FunctionFacts, LocalEdits, StackLocal, Surroundings};
use crate::cplus::VTable;
use crate::debug::{self, DebugInfo};
use crate::image::Image;
use crate::learn::{self, Callback, Given, Learning, World};
use crate::lift::Lifter;
use crate::objc::{self, Metadata, Receiver};
use crate::shapes::Study;
use crate::signature::{self, Signatures};
use crate::study::Known;
use crate::{cplus, disasm, golang, prologue, scan, strings};

/// Everything derived from the file. Immutable once loaded.
struct Loaded {
    image: Image,
    info: BinaryInfo,
    functions: BTreeMap<Address, FunctionInfo>,
    signatures: BTreeMap<Address, FuncSig>,
    imports: Vec<ImportInfo>,
    /// Import slot to index in `imports`.
    slots: HashMap<Address, usize>,
    data: BTreeMap<Address, DataSymbol>,
    data_types: HashMap<Address, CType>,
    widths: BTreeMap<Address, u8>,
    returns: BTreeMap<Address, u16>,
    strings: Arc<Vec<StringInfo>>,
    xrefs: Arc<XrefTable>,
    call_graph: CallGraph,
    library: TypeLibrary,
    /// Everything there is on the platform.
    catalog: Option<Catalog>,
    runtime: Runtime,
    /// What an Objective-C program says about itself.
    objc: Arc<Metadata>,
    debug: DebugInfo,
    /// Functions whose prototypes come from C++ symbols, with the class or namespace they are in.
    mangled: HashMap<Address, Option<String>>,
    allocators: HashMap<Address, usize>,
    vtables: Vec<VTable>,
    /// Functions whose callers keep what they return.
    wanted: HashSet<Address>,
}

/// Whether the instruction after a call takes the result somewhere.
fn keeps_result(image: &Image, call: Address) -> bool {
    match image.info.arch {
        ArchKind::Aarch64 => {
            let word = |at| image.number(at, 4).unwrap_or(0) as u32;
            let next = word(call + 4);
            // `mov xN, x0`, and `mov x29, x29`, which tells the Objective-C runtime that the
            // caller is about to keep the object.
            let is_move = next & 0xffff_ffe0 == 0xaa00_03e0 && next & 0x1f != 0;
            let is_test = next & 0x7e00_001f == 0x3400_0000;
            is_move || is_test || next == 0xaa1d_03fd
        }
        ArchKind::X86_64 => {
            let bytes = image.slice(call);
            if bytes.first() != Some(&0xe8) {
                return false;
            }
            match bytes.get(5..8) {
                Some(&[0x48 | 0x49, 0x89, to, ..]) => to >> 3 & 7 == 0,
                Some(&[0x48, 0x85, 0xc0, ..] | &[0x84 | 0x85, 0xc0, ..]) => true,
                _ => false,
            }
        }
        _ => false,
    }
}

/// The decompiler and the edits it currently reflects.
struct Session {
    backend: Backend,
    /// Knows where instructions lead, on processors whose mnemonics this program does not.
    lifter: Option<Lifter>,
    names: BTreeMap<Address, String>,
    signatures: BTreeMap<Address, FuncSig>,
    /// Methods whose arguments turned out to be of a certain class.
    refined: BTreeMap<Address, FuncSig>,
    locals: BTreeMap<Address, LocalEdits>,
    headers: BTreeMap<String, String>,
    patches: Vec<(Address, Vec<u8>)>,
    user_types: TypeLibrary,
    learning: Learning,
    /// Types of the platform that the code uses.
    platform: BTreeSet<String>,
    /// All types that are known without looking at the code, while nothing changes them.
    known: Option<Arc<TypeLibrary>>,
    /// Printed name to address. Rebuilt when names change.
    by_name: HashMap<String, Address>,
}

/// Pure-Rust `ghidra-decompiler` backend isolated behind `mirage_core::AnalysisEngine`.
#[derive(Default)]
pub struct GhidraEngine {
    state: Option<(Arc<Loaded>, Mutex<Session>)>,
    path: PathBuf,
    options: LoadOptions,
    /// Folder with library signatures.
    signatures: Option<PathBuf>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

// Compile-time guarantee that GhidraEngine can be owned/shared across worker threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<GhidraEngine>();
};

/// Imported functions have no code, so they get addresses nothing else can use.
const STAND_INS: Address = 0x7f00_0000;

/// Larger functions would hold up everything else for too long.
const LARGEST_STUDY: u64 = 0x8000;

fn stand_in(import: usize) -> Address {
    STAND_INS + import as u64 * 16
}

impl GhidraEngine {
    pub fn new() -> Self {
        Self::default()
    }

    fn loaded(&self) -> CoreResult<&Arc<Loaded>> {
        self.state
            .as_ref()
            .map(|(loaded, _)| loaded)
            .ok_or(CoreError::NoBinaryLoaded)
    }

    fn session(&self) -> CoreResult<MutexGuard<'_, Session>> {
        let (_, session) = self.state.as_ref().ok_or(CoreError::NoBinaryLoaded)?;
        Ok(session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    fn open(&mut self, path: &Path, external: Option<DebugInfo>) -> CoreResult<()> {
        let mut image = Image::load(path, &self.options)?;
        let objc = objc::read(&mut image);
        let debug = external
            .or_else(|| debug::find(path, &image))
            .unwrap_or_default();
        let name = file_name(path);
        let mut backend = Backend::new(&name, &image, &[])?;
        let libraries = self.signatures.as_deref().map(signature::read_folder);
        let libraries = libraries.unwrap_or_default();
        let mut loaded = Loaded::analyze(&mut image, debug, objc, &mut backend, &libraries)?;
        let session = loaded.session(BTreeMap::new(), TypeLibrary::default(), backend);
        loaded.image = image;
        self.path = path.to_path_buf();
        self.state = Some((Arc::new(loaded), Mutex::new(session)));
        Ok(())
    }
}

impl Loaded {
    fn analyze(
        image: &mut Image,
        debug: DebugInfo,
        mut objc: Metadata,
        backend: &mut Backend,
        libraries: &[Signatures],
    ) -> CoreResult<Self> {
        use crate::image::Seed;
        let mut library = standard_library(image.is_windows, image.data_model());
        let model = image.data_model();
        let catalog = if image.is_windows && image.pointer_size() >= 4 {
            Some(Catalog::windows(image.info.arch, model))
        } else if image.is_macho() && image.pointer_size() == 8 {
            Some(Catalog::apple(model))
        } else {
            None
        };
        if let Some(catalog) = catalog {
            let own: Vec<String> = library.types.keys().cloned().collect();
            for name in own {
                catalog.define(&name, &mut library);
            }
        }
        for (&address, function) in &debug.functions {
            let seed = image.seeds.entry(address).or_insert(Seed {
                name: None,
                symbol: None,
                size: None,
                origin: FunctionOrigin::DebugInfo,
            });
            if seed.name.as_ref() != Some(&function.name) {
                seed.symbol = seed.symbol.take().or(seed.name.take());
                seed.name = Some(function.name.clone());
            }
            seed.origin = FunctionOrigin::DebugInfo;
            if function.size > 0 {
                seed.size = Some(function.size);
            }
        }
        if let Some(catalog) = catalog {
            objc.describe(image, catalog, &mut library);
        }
        let methods = objc.methods.values().map(|m| (m.address, m.name()));
        let stubs = objc.stubs.iter();
        let stubs =
            stubs.map(|(&at, (selector, class))| (at, objc::stub_name(selector, class.as_deref())));
        let methods = methods.map(|(at, name)| (at, name, FunctionOrigin::SymbolTable));
        let stubs = stubs.map(|(at, name)| (at, name, FunctionOrigin::ImportStub));
        for (address, name, origin) in methods.chain(stubs) {
            let seed = image.seeds.entry(address).or_insert(Seed {
                name: None,
                symbol: None,
                size: None,
                origin,
            });
            if seed.origin != FunctionOrigin::DebugInfo {
                seed.name = Some(name);
                seed.origin = origin;
            }
        }
        let go = golang::functions(image);
        for (n, (address, name)) in go.iter().enumerate() {
            let (address, name) = (*address, name.clone());
            let end = go
                .get(n + 1)
                .map(|next| next.0)
                .filter(|&next| next > address);
            let seed = image.seeds.entry(address).or_insert(Seed {
                name: None,
                symbol: None,
                size: None,
                origin: FunctionOrigin::SymbolTable,
            });
            if seed.name.is_none() {
                seed.name = Some(name);
                seed.origin = FunctionOrigin::SymbolTable;
            }
            seed.size = seed.size.or(end.map(|end| end - address));
        }

        let lifter = match scan::has_decoder(image.info.arch) {
            true => None,
            false => backend.lifter(image),
        };
        let mut scanned = scan::scan(image, lifter.as_ref().map(|(l, c)| (l, c)));

        let unnamed = image.seeds.iter().filter(|(_, seed)| seed.name.is_none());
        let unnamed: Vec<Address> = unnamed.map(|(&address, _)| address).collect();
        for (address, (name, library)) in
            signature::recognize(libraries, image, unnamed.into_iter())
        {
            if let Some(seed) = image.seeds.get_mut(&address) {
                seed.name = Some(name);
                seed.origin = FunctionOrigin::Library;
                image.members.insert(address, library);
            }
        }

        let mut imports = std::mem::take(&mut image.imports);
        let mut slots = HashMap::new();
        for (n, import) in imports.iter_mut().enumerate() {
            // What a format string asks for is only known for the ones in the headers.
            let known = find_prototype(&library, &import.name);
            if let Some(catalog) = catalog
                && !known.is_some_and(|sig| sig.variadic)
                && let Some((name, sig)) = catalog.function(&import.name, &mut library)
            {
                library.functions.insert(name, sig);
            }
            let sig = find_prototype(&library, &import.name);
            import.signature = sig.map(|sig| sig.declare(&import.name));
            if let Some(slot) = import.slot {
                slots.insert(slot, n);
            }
        }
        for (&slot, bound) in &image.bound {
            if slots.contains_key(&slot)
                || objc.fixed.contains(&slot)
                || objc.texts.contains_key(&slot)
                || objc.literals.contains_key(&slot)
            {
                continue;
            }
            let known = imports
                .iter()
                .position(|import| import.symbol.as_deref() == Some(&bound.symbol));
            let n = known.unwrap_or_else(|| {
                imports.push(ImportInfo {
                    name: crate::demangle::readable(&bound.symbol, true),
                    symbol: Some(bound.symbol.clone()),
                    library: bound.library.clone(),
                    slot: Some(slot),
                    thunk: None,
                    signature: None,
                });
                imports.len() - 1
            });
            slots.insert(slot, n);
        }
        scanned
            .stubs
            .retain(|stub, _| !objc.stubs.contains_key(stub));
        for (&stub, slot) in &scanned.stubs {
            if let Some(&n) = slots.get(slot) {
                imports[n].thunk = imports[n].thunk.or(Some(stub));
            }
        }

        let mut functions = BTreeMap::new();
        let mut signatures = BTreeMap::new();
        for (&address, seed) in &image.seeds {
            let name = seed
                .name
                .clone()
                .unwrap_or_else(|| format!("sub_{address:x}"));
            functions.insert(
                address,
                FunctionInfo {
                    raw_symbol: seed.symbol.clone(),
                    size_hint: seed.size,
                    library: image.members.get(&address).cloned(),
                    ..FunctionInfo::new(address, name, seed.origin)
                },
            );
        }
        let stubs = scanned
            .stubs
            .iter()
            .filter_map(|(stub, slot)| Some((*stub, *slots.get(slot)?)));
        let named_stubs = imports
            .iter()
            .enumerate()
            .filter_map(|(n, i)| Some((i.thunk?, n)));
        for (stub, n) in stubs.chain(named_stubs).collect::<BTreeMap<_, _>>() {
            let known = functions.get(&stub);
            if known.is_some_and(|f| f.origin == FunctionOrigin::DebugInfo) {
                continue;
            }
            functions.insert(
                stub,
                FunctionInfo {
                    raw_symbol: imports[n].symbol.clone(),
                    library: imports[n].library.clone(),
                    size_hint: known.and_then(|f| f.size_hint),
                    ..FunctionInfo::new(stub, imports[n].name.clone(), FunctionOrigin::ImportStub)
                },
            );
        }

        for (&address, function) in &debug.functions {
            if let Some(sig) = &function.sig {
                signatures.insert(address, sig.clone());
            }
        }
        for &address in objc.methods.keys() {
            if let Some(sig) = objc.signature(address) {
                let sig = || sig.clone();
                signatures.entry(address).or_insert_with(sig);
            }
        }
        if let Some(catalog) = catalog {
            for (&address, (selector, class)) in &objc.stubs {
                let receiver = class.clone().map(|class| Receiver {
                    class,
                    is_static: true,
                });
                let receiver = receiver.as_ref();
                let mut sig = objc.message(&catalog, &mut library, receiver, selector, &|_| None);
                if class.is_some() {
                    sig.params.remove(0);
                }
                signatures.insert(address, sig);
            }
        }
        name_main(image, &mut functions, &imports, &slots, &scanned);
        if let Some((address, name)) = win_main(image, &functions, &imports, &scanned.xrefs) {
            let function = functions.get_mut(&address).expect("it was found there");
            function.name = name.into();
            if let Some(catalog) = catalog {
                signatures.insert(address, win_main_signature(name, catalog, &mut library));
            }
        }
        for address in name_printf(image, &mut functions, &imports, &slots, &scanned.xrefs) {
            if let Some(sig) = find_prototype(&library, "printf") {
                signatures.insert(address, sig.clone());
            }
        }
        // Statically linked programs contain the library itself, under the names it exports.
        let is_static = imports.is_empty();
        for (&address, function) in &functions {
            let is_library = function.origin == FunctionOrigin::ImportStub
                || function.origin == FunctionOrigin::Library
                || (is_static && function.origin == FunctionOrigin::SymbolTable);
            if signatures.contains_key(&address) {
                continue;
            }
            if is_library && let Some(sig) = find_prototype(&library, &function.name) {
                signatures.insert(address, sig.clone());
            } else if function.name == "main" {
                signatures.insert(address, main_signature());
            }
        }
        let runtime = cplus::runtime(image, &functions, &imports);
        let mangled = cplus::declare(&functions, &imports, image, &mut signatures, &mut library);
        for (address, function) in &mut functions {
            function.signature = signatures
                .get(address)
                .map(|sig| sig.declare(&function.name));
        }

        let word = image.data_model();
        let mut data = BTreeMap::new();
        let mut data_types = HashMap::new();
        for (&address, (name, size)) in &image.data {
            data.insert(
                address,
                DataSymbol {
                    address,
                    name: name.clone(),
                    size: *size,
                    ty: None,
                },
            );
        }
        for (&address, global) in &debug.globals {
            let layout = global
                .ty
                .as_ref()
                .and_then(|ty| debug.types.layout(ty, word));
            let size = layout.map(|(size, _)| size);
            let known = data
                .get(&address)
                .map_or(0, |known: &DataSymbol| known.size);
            data.insert(
                address,
                DataSymbol {
                    address,
                    name: global.name.clone(),
                    size: size.unwrap_or(known),
                    ty: global.ty.as_ref().map(|ty| ty.declare("")),
                },
            );
            if let Some(ty) = &global.ty {
                data_types.insert(address, ty.clone());
            }
        }
        for (address, name) in identifiers(image, catalog, &scanned.xrefs) {
            if let std::collections::btree_map::Entry::Vacant(entry) = data.entry(address) {
                entry.insert(DataSymbol {
                    address,
                    name: name.to_string(),
                    size: 16,
                    ty: Some("GUID".into()),
                });
                data_types.insert(address, CType::named("GUID"));
            }
        }
        for (address, class) in objc.class_objects() {
            let name = format!("{}{class}", objc::CLASS);
            data.insert(
                address,
                DataSymbol {
                    address,
                    name,
                    size: 5 * u64::from(word.pointer),
                    ty: Some("struct objc_class".into()),
                },
            );
            data_types.insert(address, CType::named("objc_class"));
        }
        for &address in objc.texts.keys() {
            data.insert(
                address,
                DataSymbol {
                    address,
                    name: format!("cfstr_{address:x}"),
                    size: 4 * u64::from(word.pointer),
                    ty: Some("NSConstantString".into()),
                },
            );
            data_types.insert(address, CType::named("NSConstantString"));
        }
        for (&address, (_, size)) in &objc.literals {
            let name = format!("literal_{address:x}");
            data.insert(
                address,
                DataSymbol {
                    address,
                    name,
                    size: *size,
                    ty: None,
                },
            );
            let bytes = CType::Array(Box::new(CType::Unknown { size: 1 }), *size);
            data_types.insert(address, bytes);
        }
        fill_data_sizes(image, &mut data);
        let vtables = cplus::vtables(image, &data);

        let xrefs = XrefTable::new(std::mem::take(&mut scanned.xrefs));
        let referenced: BTreeSet<Address> = xrefs.iter().map(|x| x.to).collect();
        let strings = strings::find(image, &referenced);
        // The Objective-C runtime takes hold of the object that a call just returned.
        let keepers: HashSet<Address> = xrefs
            .iter()
            .filter(|xref| xref.kind == XrefKind::Call && image.info.arch == ArchKind::Aarch64)
            .filter(|xref| {
                let imported = slots.get(&xref.to).map(|&n| &imports[n].name);
                let own = || functions.get(&xref.to).map(|f| &f.name);
                let name = imported.or_else(own);
                name.is_some_and(|name| name.ends_with("AutoreleasedReturnValue"))
            })
            .map(|xref| xref.from)
            .collect();
        let wanted = xrefs
            .iter()
            .filter(|xref| {
                xref.kind == XrefKind::Call
                    && (keeps_result(image, xref.from) || keepers.contains(&(xref.from + 4)))
            })
            .map(|xref| xref.to)
            .collect();
        let call_graph = call_graph(&functions, &xrefs, &imports, &slots);
        add_hints(&mut functions, &xrefs, &strings, &imports, &slots);

        let named = functions.iter().map(|(&address, f)| (address, &f.name));
        let imported = imports.iter().enumerate();
        let allocators = named
            .chain(imported.map(|(n, import)| (stand_in(n), &import.name)))
            .filter_map(|(address, name)| Some((address, learn::allocator(name)?)))
            .collect();

        let mut info = image.info.clone();
        if !debug.is_empty() {
            info.debug_info = Some(debug.summary());
        }
        info.is_stripped &= debug.is_empty();
        Ok(Self {
            image: Image::empty(info.clone()),
            info,
            functions,
            signatures,
            imports,
            slots,
            data,
            data_types,
            wanted,
            widths: scanned.widths,
            returns: scanned.returns,
            strings: Arc::new(strings),
            xrefs: Arc::new(xrefs),
            call_graph,
            library,
            catalog,
            runtime,
            objc: Arc::new(objc),
            debug,
            mangled,
            allocators,
            vtables,
        })
    }

    fn session(
        &self,
        headers: BTreeMap<String, String>,
        user_types: TypeLibrary,
        mut backend: Backend,
    ) -> Session {
        let mut types = self.library.clone();
        types.extend(self.debug.types.clone());
        types.extend(user_types.clone());
        backend.set_types(types, self.runtime, self.catalog, self.objc.clone());
        let lifter = match scan::has_decoder(self.info.arch) {
            true => None,
            false => backend.lifter(&self.image).map(|(lifter, _)| lifter),
        };
        let mut session = Session {
            learning: Learning::new(self.unexplained(), &self.call_graph),
            backend,
            lifter,
            names: BTreeMap::new(),
            signatures: BTreeMap::new(),
            refined: BTreeMap::new(),
            locals: BTreeMap::new(),
            headers,
            patches: Vec::new(),
            user_types,
            platform: BTreeSet::new(),
            known: None,
            by_name: HashMap::new(),
        };
        session.index_names(self);
        session
    }

    /// Functions that are worth studying: neither from a library nor explained by the compiler.
    fn unexplained(&self) -> impl Iterator<Item = Address> {
        let own = self.functions.values().filter(|function| {
            !matches!(
                function.origin,
                FunctionOrigin::ImportStub | FunctionOrigin::Library
            ) && function.library.is_none()
                && !self.debug.functions.contains_key(&function.address)
                && self.end_of(function.address) - function.address < LARGEST_STUDY
        });
        own.map(|function| function.address)
    }

    fn known_types(&self, user: &TypeLibrary) -> TypeLibrary {
        let mut types = self.library.clone();
        types.extend(self.debug.types.clone());
        types.extend(user.clone());
        types
    }

    /// End of the function at `address`, as far as anyone knows.
    fn end_of(&self, address: Address) -> Address {
        let size = self.functions.get(&address).and_then(|f| f.size_hint);
        let next = self
            .functions
            .range(address + 1..)
            .next()
            .map(|(&next, _)| next);
        match (size, next) {
            (Some(size), _) if size > 0 => address + size,
            (_, Some(next)) => next,
            _ => address + 0x1000,
        }
    }

    fn function_containing(&self, address: Address) -> Option<Address> {
        let (&start, _) = self.functions.range(..=address).next_back()?;
        (address < self.end_of(start)).then_some(start)
    }
}

impl Session {
    fn reader(&self) -> disasm::Reader<'_> {
        disasm::Reader::new(self.backend.program(), self.lifter.as_ref())
    }

    fn index_names(&mut self, loaded: &Loaded) {
        self.by_name.clear();
        for (&address, symbol) in &loaded.data {
            self.by_name.insert(symbol.name.clone(), address);
        }
        for import in &loaded.imports {
            if let Some(address) = import.thunk.or(import.slot) {
                self.by_name.insert(import.name.clone(), address);
            }
        }
        for (&address, function) in &loaded.functions {
            self.by_name.insert(function.name.clone(), address);
        }
        for (&address, name) in &self.names {
            self.by_name.insert(name.clone(), address);
        }
    }

    fn name_of<'a>(&'a self, loaded: &'a Loaded, address: Address) -> Option<&'a str> {
        self.names
            .get(&address)
            .or_else(|| loaded.functions.get(&address).map(|f| &f.name))
            .map(String::as_str)
    }

    /// The best known prototype: from the user, the file, or the code.
    fn signature<'a>(&'a self, loaded: &'a Loaded, address: Address) -> Option<&'a FuncSig> {
        let given = self.signatures.get(&address);
        let learned = || self.learning.signature(address);
        let called = || {
            self.learning
                .callback(address)
                .map(|callback| &callback.sig)
        };
        given
            .or_else(|| {
                learned().filter(|_| loaded.mangled.contains_key(&address) || called().is_some())
            })
            .or_else(|| self.refined.get(&address))
            .or_else(|| loaded.signatures.get(&address))
            .or_else(called)
            .or_else(learned)
    }

    fn study(&mut self, loaded: &Loaded, address: Address, given: &Given) -> CoreResult<Study> {
        self.prepare(loaded, address)?;
        let leaves = self.tail_calls(loaded, address);
        let is_thumb = matches!(loaded.info.arch, ArchKind::Arm);
        let known = Known {
            allocators: &loaded.allocators,
            function: &|pointer| {
                let address = pointer & !u64::from(is_thumb);
                loaded.functions.contains_key(&address).then_some(address)
            },
            interface: &|address| {
                let name = &loaded.data.get(&address)?.name;
                name.strip_prefix("IID_").map(ToString::to_string)
            },
        };
        let study = self
            .backend
            .study(address, &leaves, given.is_mangled, &known, &|at| {
                edited(&self.signatures, &self.refined, at)
            })?;
        let classes = self.backend.take_classes(address);
        if !classes.is_empty()
            && let Some(mut sig) = loaded.objc.signature(address).cloned()
        {
            for (n, ty) in classes {
                if let Some(param) = sig.params.get_mut(n + 2)
                    && param.ty == CType::named("id")
                {
                    param.ty = ty;
                }
            }
            self.refined.insert(address, sig);
        }
        if !given.is_mangled {
            return Ok(study);
        }
        let mut learning = std::mem::take(&mut self.learning);
        let library = Arc::default();
        self.with_world(loaded, &library, |world| {
            learning.complete(address, &study, given, world);
        });
        self.learning = learning;
        // Now that the prototype is complete, its types explain more.
        let facts = self.facts(loaded, address, false);
        self.backend.declare_function(address, &facts)?;
        self.backend
            .study(address, &leaves, false, &known, &|_| None)
    }

    fn with_world(&self, loaded: &Loaded, library: &Arc<TypeLibrary>, run: impl FnOnce(&World)) {
        run(&World {
            model: loaded.image.data_model(),
            runtime: loaded.runtime,
            library: library.clone(),
            vtables: &loaded.vtables,
            has_result_register: loaded.info.arch == ArchKind::Aarch64,
            has_stdcall: loaded.info.format == BinaryFormat::Pe32,
            word: match loaded.objc.is_empty() {
                true => CType::Unknown {
                    size: loaded.info.pointer_size.into(),
                },
                false => CType::named("id"),
            },
            given: &|address| given(loaded, &self.signatures, address),
            outside: &|address| outside(loaded, address),
            name: &|address| self.name_of(loaded, address).map(ToString::to_string),
            wanted: &loaded.wanted,
        });
    }

    /// Takes one step towards knowing the types of all functions.
    fn learn(&mut self, loaded: &Loaded, name: &str) -> CoreResult<()> {
        if let Some(address) = self.learning.next() {
            self.known = None;
            let mut given = given(loaded, &self.signatures, address);
            if given.sig.is_none() {
                let callback = self.learning.callback(address);
                given.sig = callback.map(|callback| callback.sig.clone());
            }
            // Single functions that cannot be read do not matter to the others.
            if let Ok(study) = self.study(loaded, address, &given) {
                self.learning.keep(address, study, &given);
            }
            return Ok(());
        }
        let mut learning = std::mem::take(&mut self.learning);
        let library = self.known_types(loaded);
        let before = std::mem::take(&mut learning.found.types);
        self.with_world(loaded, &library, |world| {
            if learning.combine(64, world) {
                learning.finish(world);
            }
        });
        if !learning.is_done() {
            learning.found.types = before;
            self.learning = learning;
            return Ok(());
        }
        // Programs only see how large the classes of the platform are, not what is in them.
        if let Some(catalog) = loaded.catalog {
            let found = &mut learning.found.types.types;
            found.retain(|name, _| !catalog.has_class(name));
        }
        self.learning = learning;
        // The decompiler cannot redefine a type.
        if learn::changed(&before, &self.learning.found.types) {
            self.backend = Backend::new(name, &loaded.image, &self.patches)?;
            self.backend.set_types(
                (*library).clone(),
                loaded.runtime,
                loaded.catalog,
                loaded.objc.clone(),
            );
        }
        self.backend.add_types(&self.learning.found.types)
    }

    /// Types from the file, the user and the platform. Of the latter, those the code uses.
    fn known_types(&mut self, loaded: &Loaded) -> Arc<TypeLibrary> {
        if let Some(known) = &self.known {
            return known.clone();
        }
        let mut types = loaded.known_types(&self.user_types);
        self.platform.extend(self.backend.described().cloned());
        if let Some(catalog) = loaded.catalog {
            for name in &self.platform {
                if types.types.get(name).is_none_or(TypeDef::is_open) {
                    catalog.define(name, &mut types);
                }
            }
        }
        let types = Arc::new(types);
        self.known = Some(types.clone());
        types
    }

    fn facts(&self, loaded: &Loaded, address: Address, with_locals: bool) -> FunctionFacts {
        let name = self
            .name_of(loaded, address)
            .map_or_else(|| format!("sub_{address:x}"), ToString::to_string);
        let sig = self.signature(loaded, address);
        let mut locals = Vec::new();
        if with_locals && let Some(function) = loaded.debug.functions.get(&address) {
            let frame = prologue::measure(&loaded.image, self.lifter.as_ref(), address);
            locals.extend(function.locals.iter().filter_map(|local| {
                let offset = frame.resolve(local.storage)?;
                Some(StackLocal {
                    name: local.name.clone(),
                    ty: local.ty.clone(),
                    offset,
                    is_learned: false,
                })
            }));
        }
        if with_locals && let Some(objects) = self.learning.found.stack.get(&address) {
            locals.extend(objects.iter().map(|(offset, ty)| StackLocal {
                name: format!("sStack_{:x}", offset.unsigned_abs()),
                ty: ty.clone(),
                offset: *offset,
                is_learned: true,
            }));
        }
        let library = loaded
            .functions
            .get(&address)
            .and_then(|f| f.library.as_deref());
        FunctionFacts {
            name,
            sig: sig.cloned(),
            is_message: loaded.objc.stubs.contains_key(&address),
            cleanup: match self.learning.callback(address) {
                Some(callback) if callback.stdcall => Cleanup::Everything,
                _ => cleanup(loaded, address, library),
            },
            locals,
        }
    }

    /// Declares the function at `address` and everything its code mentions.
    fn prepare(&mut self, loaded: &Loaded, address: Address) -> CoreResult<()> {
        let facts = self.facts(loaded, address, true);
        self.backend.declare_function(address, &facts)?;
        if let Some(local) = loaded.image.local_entry(address) {
            let _ = self.backend.declare_function(local, &facts);
        }
        let end = loaded.end_of(address);
        let mut mentioned: BTreeMap<Address, XrefKind> = loaded
            .xrefs
            .from_range(address, end)
            .iter()
            .filter(|x| x.to != address)
            .map(|x| (x.to, x.kind))
            .collect();
        let through: Vec<Address> = mentioned
            .keys()
            .filter(|to| !self.names.contains_key(to))
            .filter(|to| is_fixed_pointer(loaded, **to) || loaded.objc.fixed.contains(to))
            .filter_map(|&to| loaded.image.pointer_at(to))
            .collect();
        for to in through {
            mentioned.entry(to).or_insert(XrefKind::Address);
        }
        for (&to, &kind) in &mentioned {
            // Numbers that code keeps right behind itself never change either.
            if loaded.image.flat.is_some() && kind == XrefKind::Read && loaded.image.is_code(to) {
                let _ = self.backend.set_constant(to, width(loaded, to), true);
                continue;
            }
            if !loaded.image.is_code(to) {
                let constant = !self.names.contains_key(&to)
                    && (is_constant(loaded, to)
                        || is_fixed_pointer(loaded, to)
                        || loaded.objc.fixed.contains(&to));
                let size = width(loaded, to).max(loaded.image.pointer_size() as u64);
                let _ = self.backend.set_constant(to, size, constant);
                if constant {
                    continue;
                }
            }
            // One unusable symbol should not prevent the function from being shown.
            let _ = self.declare(loaded, to, kind);
        }
        Ok(())
    }

    /// Instructions that leave the function for good: jumps to another one, and a call at the very
    /// end. What follows that call is someone else's code, so it must not be read as its own.
    fn tail_calls(&self, loaded: &Loaded, address: Address) -> Vec<Address> {
        let own = address..loaded.end_of(address);
        let mut reader = self.reader();
        let leaves = loaded.xrefs.from_range(own.start, own.end);
        let calls = leaves.iter().filter(|x| x.kind == XrefKind::Call);
        let last = calls.map(|x| x.from).max();
        let last = last.filter(|&at| reader.is_last(at, own.end));
        leaves
            .iter()
            .filter(|x| x.kind == XrefKind::Jump && !own.contains(&x.to))
            .filter(|x| loaded.functions.contains_key(&x.to))
            .filter(|x| reader.is_jump(x.from))
            .map(|x| x.from)
            .chain(last)
            .collect()
    }

    fn declare(&mut self, loaded: &Loaded, to: Address, kind: XrefKind) -> CoreResult<()> {
        if loaded.functions.contains_key(&to) {
            let known_locals = loaded.debug.functions.contains_key(&to);
            let facts = self.facts(loaded, to, known_locals);
            if let Some(local) = loaded.image.local_entry(to) {
                self.backend.declare_function(local, &facts)?;
            }
            return self.backend.declare_function(to, &facts);
        }
        if let Some(&n) = loaded.slots.get(&to) {
            let import = &loaded.imports[n];
            let sig = find_prototype(&loaded.library, &import.name);
            let is_function = sig.is_some()
                || loaded.signatures.contains_key(&to)
                || loaded
                    .xrefs
                    .to(to)
                    .iter()
                    .any(|x| matches!(x.kind, XrefKind::Call | XrefKind::Jump));
            let name = self.names.get(&to).unwrap_or(&import.name).clone();
            if !is_function {
                let ty = import_type(&import.name).map(|ty| ty.pointer_to());
                let word = loaded.image.data_model().pointer;
                return self.backend.declare_data(
                    to,
                    &format!("{name}_ptr"),
                    ty.as_ref(),
                    word.into(),
                );
            }
            let stand_in = stand_in(n);
            let facts = FunctionFacts {
                name: name.clone(),
                sig: self
                    .signatures
                    .get(&to)
                    .or(sig)
                    .or_else(|| loaded.signatures.get(&to))
                    .cloned(),
                is_message: false,
                cleanup: cleanup(loaded, to, import.library.as_deref()),
                locals: Vec::new(),
            };
            self.backend.declare_function(stand_in, &facts)?;
            return self.backend.declare_import(to, stand_in, &name);
        }
        if loaded.image.is_code(to) || matches!(kind, XrefKind::Call | XrefKind::Jump) {
            return Ok(());
        }
        if let Some((start, ty)) = self.learned_global(loaded, to) {
            let name = self.names.get(&start).cloned();
            let name = name
                .or_else(|| loaded.data.get(&start).map(|symbol| symbol.name.clone()))
                .unwrap_or_else(|| format!("data_{start:x}"));
            return self.backend.declare_data(start, &name, Some(&ty), 0);
        }
        if let Some(name) = self.names.get(&to).cloned() {
            let symbol = loaded.data.get(&to);
            let size = symbol.map_or_else(|| width(loaded, to), |s| s.size);
            return self
                .backend
                .declare_data(to, &name, loaded.data_types.get(&to), size);
        }
        if let Some(symbol) = loaded.data.get(&to) {
            let ty = loaded
                .data_types
                .get(&to)
                .cloned()
                .or_else(|| import_type(&symbol.name));
            return self
                .backend
                .declare_data(to, &symbol.name, ty.as_ref(), symbol.size);
        }
        if let Some(text) = string_at(loaded, to)
            && !is_writable(loaded, to)
        {
            let (element, units) = match text.encoding {
                TextEncoding::Utf8 => (CType::Char, text.size),
                TextEncoding::Utf16 => (CType::WChar { size: 2 }, text.size / 2),
            };
            let ty = CType::Array(Box::new(element), units.max(1));
            return self
                .backend
                .declare_data(to, &format!("str_{to:x}"), Some(&ty), text.size);
        }
        // Inside a known object, the decompiler prints a field or an index instead.
        let inside = loaded
            .data
            .range(..to)
            .next_back()
            .is_some_and(|(&start, symbol)| to < start + symbol.size);
        if inside {
            return self.declare_enclosing(loaded, to);
        }
        self.backend
            .declare_data(to, &format!("data_{to:x}"), None, width(loaded, to))
    }

    /// The object at an address or around it, as far as the code gives it away.
    fn learned_global(&self, loaded: &Loaded, at: Address) -> Option<(Address, CType)> {
        let globals = &self.learning.found.globals;
        let (&start, ty) = globals.range(..=at).next_back()?;
        if loaded.data_types.contains_key(&start) || string_at(loaded, start).is_some() {
            return None;
        }
        let model = loaded.image.data_model();
        let types = &self.learning.found.types;
        let (size, _) = types.layout(ty, model)?;
        (at < start + size).then(|| (start, ty.clone()))
    }

    fn declare_enclosing(&mut self, loaded: &Loaded, inside: Address) -> CoreResult<()> {
        match loaded.data.range(..inside).next_back() {
            Some((&start, _)) => self.declare(loaded, start, XrefKind::Address),
            None => Ok(()),
        }
    }
}

fn given(loaded: &Loaded, user: &BTreeMap<Address, FuncSig>, address: Address) -> Given {
    let own = user.get(&address);
    let scope = loaded.mangled.get(&address).filter(|_| own.is_none());
    Given {
        sig: own.or_else(|| loaded.signatures.get(&address)).cloned(),
        is_mangled: scope.is_some(),
        scope: scope.cloned().flatten(),
    }
}

/// Prototypes that the program itself has no say in.
fn outside(loaded: &Loaded, address: Address) -> Option<Callback> {
    let (sig, library) = match address.checked_sub(STAND_INS) {
        Some(offset) if offset / 16 < loaded.imports.len() as u64 => {
            let import = &loaded.imports[offset as usize / 16];
            let sig = find_prototype(&loaded.library, &import.name)?;
            (sig, import.library.as_deref())
        }
        _ => {
            let library = loaded.functions.get(&address)?.library.as_deref();
            (loaded.signatures.get(&address)?, library)
        }
    };
    Some(Callback {
        sig: sig.clone(),
        stdcall: is_stdcall(loaded, library),
    })
}

struct Around<'a> {
    loaded: &'a Loaded,
    by_name: &'a HashMap<String, Address>,
    signatures: &'a BTreeMap<Address, FuncSig>,
    refined: &'a BTreeMap<Address, FuncSig>,
}

/// What is known about a method beyond what the program says about it.
fn edited(
    user: &BTreeMap<Address, FuncSig>,
    refined: &BTreeMap<Address, FuncSig>,
    address: Address,
) -> Option<FuncSig> {
    let found = user.get(&address).or_else(|| refined.get(&address));
    found.cloned()
}

impl Surroundings for Around<'_> {
    fn resolve(&self, name: &str) -> Option<Address> {
        self.by_name.get(name).copied()
    }

    fn text_at(&self, address: Address) -> Option<String> {
        let text = self.loaded.objc.texts.get(&address).cloned();
        text.or_else(|| string_at(self.loaded, address).map(|s| s.text.clone()))
    }

    fn literal(&self, address: Address) -> Option<&str> {
        let literals = &self.loaded.objc.literals;
        literals.get(&address).map(|(text, _)| text.as_str())
    }

    fn edited(&self, address: Address) -> Option<FuncSig> {
        edited(self.signatures, self.refined, address)
    }

    fn parameters(&self, address: Address) -> Vec<String> {
        let own = self.signatures.get(&address);
        let known = || self.loaded.signatures.get(&address);
        let imported = || {
            let import = &self.loaded.imports[*self.loaded.slots.get(&address)?];
            find_prototype(&self.loaded.library, &import.name)
        };
        let sig = own.or_else(known).or_else(imported);
        sig.map_or_else(Vec::new, |sig| {
            sig.params.iter().map(|p| p.name.clone()).collect()
        })
    }
}

fn width(loaded: &Loaded, address: Address) -> u64 {
    loaded
        .widths
        .get(&address)
        .map_or(1, |&width| u64::from(width))
}

fn is_writable(loaded: &Loaded, address: Address) -> bool {
    loaded
        .info
        .sections
        .iter()
        .any(|s| s.is_writable && (s.address..s.address + s.size).contains(&address))
}

/// Literals such as `1.5` that compilers keep in read-only data and only ever load.
fn is_constant(loaded: &Loaded, address: Address) -> bool {
    let is_literal = match loaded.data.get(&address) {
        Some(symbol) => ["__real", "__xmm", "__ymm", ".LC"]
            .iter()
            .any(|prefix| symbol.name.starts_with(prefix)),
        None => string_at(loaded, address).is_none(),
    };
    is_literal
        && !loaded.slots.contains_key(&address)
        && !is_writable(loaded, address)
        && loaded.widths.get(&address).is_some_and(|&width| width <= 8)
        && loaded
            .image
            .pointers
            .binary_search_by_key(&address, |p| p.0)
            .is_err()
        && loaded
            .xrefs
            .to(address)
            .iter()
            .all(|x| x.kind == XrefKind::Read)
}

/// Entries of the table through which position-independent code finds its own functions and data.
fn is_fixed_pointer(loaded: &Loaded, address: Address) -> bool {
    loaded.image.is_table(address)
        && !loaded.slots.contains_key(&address)
        && loaded
            .data
            .get(&address)
            .is_none_or(|symbol| symbol.name.starts_with(".refptr"))
        && loaded.widths.get(&address).copied() == Some(loaded.info.pointer_size)
        && loaded
            .image
            .pointer_at(address)
            .is_some_and(|target| target != 0 && loaded.image.is_near(target))
        && loaded
            .xrefs
            .to(address)
            .iter()
            .all(|x| x.kind == XrefKind::Read)
}

fn string_at(loaded: &Loaded, address: Address) -> Option<&StringInfo> {
    let at = loaded
        .strings
        .binary_search_by_key(&address, |s| s.address)
        .ok()?;
    Some(&loaded.strings[at])
}

/// How the caller finds its stack again after a call.
fn cleanup(loaded: &Loaded, address: Address, library: Option<&str>) -> Cleanup {
    if loaded.info.format != BinaryFormat::Pe32 || loaded.info.arch != ArchKind::X86 {
        return Cleanup::Unknown;
    }
    if is_stdcall(loaded, library) {
        return Cleanup::Everything;
    }
    let own = address..loaded.end_of(address);
    let size = loaded.returns.range(own).next_back().map(|(_, &size)| size);
    let is_import = library.is_some().then_some(0);
    is_import.or(size).map_or(Cleanup::Unknown, Cleanup::Bytes)
}

/// 32-bit Windows system libraries clean up their own arguments. The C runtime does not.
fn is_stdcall(loaded: &Loaded, library: Option<&str>) -> bool {
    loaded.info.format == BinaryFormat::Pe32
        && library.is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            !["msvcr", "ucrt", "vcruntime", "api-ms-win-crt", "msvcp"]
                .iter()
                .any(|crt| name.starts_with(crt))
        })
}

fn main_signature() -> FuncSig {
    FuncSig {
        ret: CType::Int {
            size: 4,
            signed: true,
        },
        params: vec![
            Param {
                name: "argc".into(),
                ty: CType::Int {
                    size: 4,
                    signed: true,
                },
            },
            Param {
                name: "argv".into(),
                ty: CType::Char.pointer_to().pointer_to(),
            },
        ],
        variadic: false,
        noreturn: false,
    }
}

/// Well-known variables of the C library.
fn import_type(name: &str) -> Option<CType> {
    match name.split('@').next()? {
        "stdin" | "stdout" | "stderr" | "__stdinp" | "__stdoutp" | "__stderrp" => {
            Some(CType::named("FILE").pointer_to())
        }
        "environ" | "__environ" | "_environ" => Some(CType::Char.pointer_to().pointer_to()),
        "optarg" => Some(CType::Char.pointer_to()),
        "optind" | "opterr" | "optopt" => Some(CType::Int {
            size: 4,
            signed: true,
        }),
        "__stack_chk_guard" => Some(CType::Int {
            size: 8,
            signed: true,
        }),
        _ => None,
    }
}

/// Finds `main` where the startup code passes or calls it.
/// Identifiers of interfaces and classes, which programs only have the numbers of.
fn identifiers(
    image: &Image,
    catalog: Option<Catalog>,
    xrefs: &[Xref],
) -> BTreeMap<Address, &'static str> {
    let Some(catalog) = catalog else {
        return BTreeMap::new();
    };
    // The null identifier has a name as well, but zeros are everywhere.
    let name = |bytes: &[u8]| {
        catalog
            .guid(bytes)
            .filter(|_| bytes.iter().any(|&b| b != 0))
    };
    let targets: BTreeSet<Address> = xrefs.iter().map(|xref| xref.to).collect();
    targets
        .into_iter()
        .filter(|&to| !image.is_code(to))
        .filter_map(|to| Some((to, name(image.slice(to).get(..16)?)?)))
        .collect()
}

fn name_main(
    image: &Image,
    functions: &mut BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
    slots: &HashMap<Address, usize>,
    scanned: &scan::Scan,
) {
    let xrefs = &scanned.xrefs[..];
    let Some(entry) = image.info.entry_point else {
        return;
    };
    if functions.values().any(|f| f.name == "main") {
        return;
    }
    let is_unnamed = |f: Option<&FunctionInfo>| f.is_some_and(FunctionInfo::is_auto_named);
    if image.is_macho() {
        if is_unnamed(functions.get(&entry)) {
            functions.get_mut(&entry).expect("checked").name = "main".into();
        }
        return;
    }
    let end = functions
        .range(entry + 1..)
        .next()
        .map_or(entry + 0x100, |(&next, _)| next);
    if is_unnamed(functions.get(&entry)) {
        let name = if image.is_pe() { "start" } else { "_start" };
        functions.get_mut(&entry).expect("checked").name = name.into();
    }
    let found = if image.is_pe() {
        // The runtime fetches argc and argv right before the call.
        let import_name = |x: &Xref| {
            slots
                .get(&x.to)
                .map(|&n| imports[n].name.as_str())
                .or_else(|| functions.get(&x.to).map(|f| f.name.as_str()))
        };
        let mut calls: Vec<&Xref> = xrefs.iter().filter(|x| x.kind == XrefKind::Call).collect();
        calls.sort_by_key(|x| x.from);
        calls
            .iter()
            .position(|x| matches!(import_name(x), Some("__p___argc" | "__p___argv")))
            .and_then(|at| {
                let start = calls[at].from;
                calls[at + 1..]
                    .iter()
                    .take_while(|x| x.from < start + 0x60)
                    .find(|x| is_unnamed(functions.get(&x.to)))
                    .map(|x| x.to)
            })
            .or_else(|| called_with_globals(entry, end, &calls, xrefs, functions))
    } else if !scan::has_decoder(image.info.arch) {
        scanned.main
    } else {
        // `main` is the first argument of `__libc_start_main`.
        let mut taken: Vec<(Address, Address)> = xrefs
            .iter()
            .filter(|x| (entry..end).contains(&x.from))
            .filter_map(|x| match x.kind {
                XrefKind::Address => Some((x.from, x.to)),
                XrefKind::Read => {
                    let at = image.pointers.binary_search_by_key(&x.to, |p| p.0).ok()?;
                    Some((x.from, image.pointers[at].1))
                }
                _ => None,
            })
            .filter(|&(_, to)| image.is_code(to))
            .collect();
        taken.sort_unstable();
        if image.info.arch == mirage_core::ArchKind::Aarch64 {
            // Instructions name their target register in the low bits.
            taken.retain(|&(from, _)| image.slice(from).first().is_some_and(|byte| byte & 31 == 0));
        }
        // Compilers for x86 load the first argument last.
        taken.last().map(|&(_, to)| to)
    };
    if let Some(address) = found {
        let function = functions.entry(address).or_insert_with(|| {
            FunctionInfo::new(
                address,
                format!("sub_{address:x}"),
                FunctionOrigin::Discovered,
            )
        });
        if function.is_auto_named() {
            function.name = "main".into();
        }
    }
}

/// Where a Windows program with windows begins. The runtime calls it with the address of the
/// program itself and a zero, which it passes to nothing else.
fn win_main(
    image: &Image,
    functions: &BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
    xrefs: &[Xref],
) -> Option<(Address, &'static str)> {
    const REACH: u64 = 0x28;
    if !image.is_windows || functions.values().any(|f| f.name.ends_with("WinMain")) {
        return None;
    }
    let base = image.info.image_base;
    let word = image.pointer_size() as usize;
    let holds_base = |at: Address| {
        let bytes = image.slice(at).get(..word);
        bytes.is_some_and(|bytes| bytes == &base.to_le_bytes()[..word])
    };
    let is_base = |x: &&Xref| match x.kind {
        XrefKind::Address => x.to == base,
        XrefKind::Read => holds_base(x.to),
        _ => false,
    };
    let taken: Vec<Address> = xrefs.iter().filter(is_base).map(|x| x.from).collect();
    let has = |bytes: &[u8], part: &[u8]| bytes.windows(part.len()).any(|w| w == part);
    let is_start = |x: &&Xref| {
        let is_call = matches!(x.kind, XrefKind::Call | XrefKind::Jump);
        if !is_call
            || !functions
                .get(&x.to)
                .is_some_and(FunctionInfo::is_auto_named)
        {
            return false;
        }
        let start = x.from.saturating_sub(REACH);
        let before = image.slice(start);
        let before = &before[..before.len().min((x.from - start) as usize)];
        let pushed = [&[0x68], &base.to_le_bytes()[..4]].concat();
        let stored = [&[0xc7, 0x04, 0x24], &base.to_le_bytes()[..4]].concat();
        let takes_base = taken.iter().any(|at| (start..x.from).contains(at))
            || (word == 4 && (has(before, &pushed) || has(before, &stored)));
        let zeros: &[&[u8]] = match word {
            4 => &[&[0x6a, 0], &[0xc7, 0x44, 0x24, 4, 0, 0, 0, 0]],
            _ => &[&[0x31, 0xd2], &[0x33, 0xd2]],
        };
        takes_base && zeros.iter().any(|zero| has(before, zero))
    };
    let found = xrefs.iter().find(is_start)?.to;
    const WIDE: [&str; 4] = [
        "_get_wide_winmain_command_line",
        "GetCommandLineW",
        "_wcmdln",
        "__p__wcmdln",
    ];
    let is_wide = imports.iter().any(|i| WIDE.contains(&i.name.as_str()));
    Some((found, if is_wide { "wWinMain" } else { "WinMain" }))
}

fn win_main_signature(name: &str, catalog: Catalog, library: &mut TypeLibrary) -> FuncSig {
    let line = if name == "wWinMain" {
        "LPWSTR"
    } else {
        "LPSTR"
    };
    let params = [
        ("hInstance", "HINSTANCE"),
        ("hPrevInstance", "HINSTANCE"),
        ("lpCmdLine", line),
        ("nShowCmd", "SHOW_WINDOW_CMD"),
    ];
    let params = params.map(|(name, ty)| {
        catalog.define(ty, library);
        Param {
            name: name.into(),
            ty: CType::named(ty),
        }
    });
    FuncSig {
        params: params.to_vec(),
        ..main_signature()
    }
}

/// The Universal CRT only exports a generic formatter, so each Windows program has its own copy of
/// `printf`: a short variadic function that hands `stdout` and its arguments to that formatter.
fn name_printf(
    image: &Image,
    functions: &mut BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
    slots: &HashMap<Address, usize>,
    xrefs: &[Xref],
) -> Vec<Address> {
    if image.info.format != mirage_core::BinaryFormat::Pe64 {
        return Vec::new();
    }
    let mut called: BTreeMap<Address, (bool, bool)> = BTreeMap::new();
    for x in xrefs
        .iter()
        .filter(|x| matches!(x.kind, XrefKind::Call | XrefKind::Jump))
    {
        let name = match slots.get(&x.to) {
            Some(&n) => &imports[n].name,
            None => match functions.get(&x.to) {
                Some(f) => &f.name,
                None => continue,
            },
        };
        let (is_stream, is_format) = (name == "__acrt_iob_func", name == "__stdio_common_vfprintf");
        if (is_stream || is_format)
            && let Some((&caller, _)) = functions.range(..=x.from).next_back()
        {
            let seen = called.entry(caller).or_default();
            seen.0 |= is_stream;
            seen.1 |= is_format;
        }
    }
    const STDOUT: [u8; 5] = [0xb9, 1, 0, 0, 0]; // mov ecx, 1
    const SPILL: [u8; 4] = [0x48, 0x89, 0x54, 0x24]; // mov [rsp+n], rdx
    let mut out = Vec::new();
    for (address, _) in called.into_iter().filter(|(_, seen)| seen.0 && seen.1) {
        let Some(function) = functions.get_mut(&address) else {
            continue;
        };
        let size = function.size_hint.unwrap_or(0) as usize;
        let code = image.slice(address);
        let code = &code[..size.min(code.len())];
        let has = |bytes: &[u8]| code.windows(bytes.len()).any(|w| w == bytes);
        if function.is_auto_named() && size <= 0xa0 && has(&STDOUT) && has(&SPILL) {
            function.name = "printf".into();
            out.push(address);
        }
    }
    out
}

/// MinGW startup code keeps `argc`, `argv` and `envp` in globals and loads all three for `main`.
fn called_with_globals(
    entry: Address,
    end: Address,
    calls: &[&Xref],
    xrefs: &[Xref],
    functions: &BTreeMap<Address, FunctionInfo>,
) -> Option<Address> {
    let leaves = |x: &&Xref| {
        matches!(x.kind, XrefKind::Call | XrefKind::Jump) && (entry..end).contains(&x.from)
    };
    let mut startup: Vec<Address> = xrefs.iter().filter(leaves).map(|x| x.to).collect();
    startup.push(entry);
    let reads: BTreeMap<Address, Address> = xrefs
        .iter()
        .filter(|x| x.kind == XrefKind::Read)
        .map(|x| (x.from, x.to))
        .collect();
    for start in startup {
        let Some(size) = functions.get(&start).and_then(|f| f.size_hint) else {
            continue;
        };
        let mut previous = start;
        for call in calls
            .iter()
            .filter(|x| (start..start + size).contains(&x.from))
        {
            let from = previous.max(call.from.saturating_sub(0x24));
            let loaded: BTreeSet<Address> =
                reads.range(from..call.from).map(|(_, &to)| to).collect();
            if loaded.len() >= 3
                && functions
                    .get(&call.to)
                    .is_some_and(FunctionInfo::is_auto_named)
            {
                return Some(call.to);
            }
            previous = call.from;
        }
    }
    None
}

/// Symbols without a size extend to the next symbol, within reason.
fn fill_data_sizes(image: &Image, data: &mut BTreeMap<Address, DataSymbol>) {
    let starts: Vec<Address> = data.keys().copied().collect();
    for (n, start) in starts.iter().enumerate() {
        let symbol = data.get_mut(start).expect("collected above");
        if symbol.size > 0 {
            continue;
        }
        let end = image
            .info
            .sections
            .iter()
            .find(|s| *start >= s.address && *start < s.address + s.size)
            .map_or(*start + 1, |s| s.address + s.size);
        let end = starts.get(n + 1).copied().unwrap_or(end).min(end);
        symbol.size = (end - start).max(1);
    }
}

fn call_graph(
    functions: &BTreeMap<Address, FunctionInfo>,
    xrefs: &XrefTable,
    imports: &[ImportInfo],
    slots: &HashMap<Address, usize>,
) -> CallGraph {
    let mut edges = Vec::new();
    for x in xrefs.iter() {
        if !matches!(x.kind, XrefKind::Call | XrefKind::Jump) {
            continue;
        }
        let Some((&caller, _)) = functions.range(..=x.from).next_back() else {
            continue;
        };
        let callee = match slots.get(&x.to) {
            Some(&n) => imports[n].thunk.or(imports[n].slot).unwrap_or(x.to),
            None if functions.contains_key(&x.to) => x.to,
            None => continue,
        };
        // A jump back to the start is a loop, a stub reaching its own slot is no call.
        if x.kind == XrefKind::Jump && callee == caller {
            continue;
        }
        edges.push(CallEdge {
            caller,
            callee,
            call_site: x.from,
        });
    }
    CallGraph::new(edges)
}

/// Gives unnamed functions a line that helps to recognise them.
fn add_hints(
    functions: &mut BTreeMap<Address, FunctionInfo>,
    xrefs: &XrefTable,
    strings: &[StringInfo],
    imports: &[ImportInfo],
    slots: &HashMap<Address, usize>,
) {
    let names: HashMap<Address, String> = functions
        .iter()
        .filter(|(_, f)| !f.is_auto_named())
        .map(|(&address, f)| (address, f.name.clone()))
        .collect();
    for (&address, function) in functions.iter_mut() {
        if !function.is_auto_named() {
            continue;
        }
        let end = address + function.size_hint.unwrap_or(1).max(1);
        let mut called = Vec::new();
        let mut text = None;
        for x in xrefs.from_range(address, end) {
            if let Ok(at) = strings.binary_search_by_key(&x.to, |s| s.address) {
                text = text.filter(|text: &String| text.len() > 2).or(Some(
                    strings[at].text.trim().replace(['\n', '\t', '\r'], " "),
                ));
            } else if matches!(x.kind, XrefKind::Call | XrefKind::Jump) {
                let name = slots
                    .get(&x.to)
                    .map(|&n| &imports[n].name)
                    .or_else(|| names.get(&x.to));
                if let Some(name) = name
                    && !called.contains(name)
                {
                    called.push(name.clone());
                }
            }
        }
        function.hint = match text.filter(|text| !text.is_empty()) {
            Some(text) => Some(format!("\"{}\"", text.chars().take(48).collect::<String>())),
            None if !called.is_empty() => {
                called.truncate(3);
                Some(format!("calls {}", called.join(", ")))
            }
            None => None,
        };
    }
}

impl AnalysisEngine for GhidraEngine {
    fn load_binary(&mut self, path: &Path) -> CoreResult<()> {
        self.options = LoadOptions::default();
        self.open(path, None)
    }

    fn load_with(&mut self, path: &Path, options: &LoadOptions) -> CoreResult<()> {
        self.options = options.clone();
        self.open(path, None)
    }

    fn use_signatures(&mut self, folder: &Path) {
        self.signatures = Some(folder.to_path_buf());
    }

    fn make_signatures(&self) -> CoreResult<(String, usize)> {
        let loaded = self.loaded()?;
        let is_library = matches!(
            loaded.info.format,
            mirage_core::BinaryFormat::Archive | mirage_core::BinaryFormat::Object
        );
        if !is_library {
            return Err(CoreError::LoadFailed(
                "Signatures come from static libraries and object files".into(),
            ));
        }
        let functions = loaded.functions.values().filter_map(|f| {
            let is_named = !f.is_auto_named() && f.origin != FunctionOrigin::ImportStub;
            let size = f.size_hint.filter(|_| is_named)?;
            Some((f.address, f.name.clone(), size))
        });
        let made = Signatures::make(&file_name(&self.path), &loaded.image, functions);
        Ok((made.write(), made.len()))
    }

    fn processors(&self) -> &[ProcessorInfo] {
        crate::processor::all()
    }

    fn binary_info(&self) -> Option<&BinaryInfo> {
        self.state.as_ref().map(|(loaded, _)| &loaded.info)
    }

    fn functions(&self) -> CoreResult<Vec<FunctionInfo>> {
        let loaded = self.loaded()?;
        let session = self.session()?;
        Ok(loaded
            .functions
            .values()
            .map(|function| {
                let mut function = function.clone();
                if let Some(name) = session.names.get(&function.address) {
                    function.name.clone_from(name);
                    function.hint = None;
                }
                let sig = session.signature(loaded, function.address);
                function.signature = sig.map(|sig| sig.declare(&function.name));
                function
            })
            .collect())
    }

    fn disassemble(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let loaded = self.loaded()?;
        let starts: BTreeSet<Address> = loaded.functions.keys().copied().collect();
        let session = self.session()?;
        let function = loaded.functions.get(&addr);
        // Debug information and unwind tables know the end better than control flow does.
        let is_exact = loaded
            .debug
            .functions
            .get(&addr)
            .is_some_and(|f| f.size > 0);
        let end = function
            .and_then(|f| f.size_hint)
            .filter(|&size| size > 0 && (is_exact || session.lifter.is_some()))
            .map(|size| addr + size);
        disasm::disassemble_bounded(
            session.reader(),
            addr,
            count,
            end,
            &starts,
            &loaded.image.code,
        )
    }

    fn disassemble_unbounded(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let loaded = self.loaded()?;
        let session = self.session()?;
        disasm::disassemble_unbounded(session.reader(), addr, count, &loaded.image.code)
    }

    fn decompile(&self, addr: u64) -> CoreResult<String> {
        Ok(self.decompile_function(addr)?.text())
    }

    fn decompile_function(&self, addr: u64) -> CoreResult<Decompilation> {
        let loaded = self.loaded()?.clone();
        let mut session = self.session()?;
        session.prepare(&loaded, addr)?;
        let edits = session.locals.get(&addr).cloned().unwrap_or_default();
        let leaves = session.tail_calls(&loaded, addr);
        let Session {
            backend,
            by_name,
            signatures,
            refined,
            ..
        } = &mut *session;
        backend.decompile(
            addr,
            &edits,
            &leaves,
            &Around {
                loaded: &loaded,
                by_name,
                signatures,
                refined,
            },
        )
    }

    fn call_graph(&self) -> CoreResult<CallGraph> {
        Ok(self.loaded()?.call_graph.clone())
    }

    fn apply_annotations(&self, annotations: &ProjectAnnotations) -> CoreResult<Vec<String>> {
        let loaded = self.loaded()?.clone();
        let mut session = self.session()?;
        let mut problems = Vec::new();
        let model = loaded.image.data_model();
        let known_for = |text: &str, mut known: TypeLibrary| {
            if let Some(catalog) = loaded.catalog {
                catalog.complete(text, &mut known);
            }
            known
        };

        for (start, bytes) in &annotations.patches {
            let mut addresses = *start..*start + bytes.len() as u64;
            if let Some(outside) = addresses.find(|&at| loaded.image.offset(at).is_none()) {
                problems.push(format!("{outside:#x} is not in the file"));
            }
        }
        if session.headers != annotations.headers || session.patches != annotations.patches {
            let mut user = TypeLibrary::default();
            for (title, text) in &annotations.headers {
                match parse_header(text, model, &known_for(text, loaded.known_types(&user))) {
                    Ok(parsed) => user.extend(parsed),
                    Err(err) => problems.push(format!("{title}: {err}")),
                }
            }
            // The decompiler cannot redefine a type or change its memory, so it starts over.
            let patches = annotations.patches.clone();
            let backend = Backend::new(&file_name(&self.path), &loaded.image, &patches)?;
            let learned = std::mem::take(&mut session.learning);
            let is_same_code = session.patches == patches;
            let platform = std::mem::take(&mut session.platform);
            *session = loaded.session(annotations.headers.clone(), user, backend);
            session.patches = patches;
            session.platform = platform;
            if is_same_code {
                session.backend.add_types(&learned.found.types)?;
                session.learning = learned;
                session.learning.restart();
            }
        }

        let mut known = session.learning.found.types.clone();
        known.extend(loaded.known_types(&session.user_types));
        session.names = annotations.renames.clone();
        let signatures = std::mem::take(&mut session.signatures);
        for (&address, text) in &annotations.signatures {
            known = known_for(text, known);
            match parse_signature(text, model, &known) {
                Ok((_, sig)) => {
                    session.signatures.insert(address, sig);
                }
                Err(err) => problems.push(format!("signature at {address:#x}: {err}")),
            }
        }
        // Prototypes in user headers apply to functions of the same name.
        let named: Vec<(Address, String)> = loaded
            .functions
            .keys()
            .filter_map(|&a| Some((a, session.name_of(&loaded, a)?.to_string())))
            .collect();
        for (address, name) in named {
            if let Some(sig) = session.user_types.functions.get(&name).cloned() {
                session.signatures.entry(address).or_insert(sig);
            }
        }
        if session.signatures != signatures {
            session.learning.restart();
        }
        let mut locals: BTreeMap<Address, LocalEdits> = BTreeMap::new();
        for (&address, names) in &annotations.locals {
            locals.entry(address).or_default().names.clone_from(names);
        }
        for (&address, types) in &annotations.types {
            for ty in types {
                known = known_for(&ty.type_str, known);
                match parse_type(&ty.type_str, model, &known) {
                    Ok(parsed) => {
                        locals
                            .entry(address)
                            .or_default()
                            .types
                            .insert(ty.slot.clone(), parsed);
                    }
                    Err(err) => {
                        problems.push(format!("type of {} at {address:#x}: {err}", ty.slot))
                    }
                }
            }
        }
        session.locals = locals;
        session.index_names(&loaded);
        Ok(problems)
    }

    fn settle(&self, time: Duration) -> CoreResult<Progress> {
        let loaded = self.loaded()?.clone();
        let mut session = self.session()?;
        let name = file_name(&self.path);
        let start = Instant::now();
        while !session.learning.is_done() {
            session.learn(&loaded, &name)?;
            if start.elapsed() >= time {
                break;
            }
        }
        let (done, total) = session.learning.progress();
        Ok(Progress { done, total })
    }

    fn xrefs(&self) -> CoreResult<Arc<XrefTable>> {
        Ok(self.loaded()?.xrefs.clone())
    }

    fn strings(&self) -> CoreResult<Arc<Vec<StringInfo>>> {
        Ok(self.loaded()?.strings.clone())
    }

    fn imports(&self) -> CoreResult<Vec<ImportInfo>> {
        Ok(self.loaded()?.imports.clone())
    }

    fn exports(&self) -> CoreResult<Vec<ExportInfo>> {
        Ok(self.loaded()?.image.exports.clone())
    }

    fn data_symbols(&self) -> CoreResult<Vec<DataSymbol>> {
        let loaded = self.loaded()?;
        let session = self.session()?;
        let mut data = loaded.data.clone();
        for (&address, name) in &session.names {
            if let Some(symbol) = data.get_mut(&address) {
                symbol.name.clone_from(name);
            } else if !loaded.functions.contains_key(&address) && !loaded.image.is_code(address) {
                let size = width(loaded, address);
                data.insert(
                    address,
                    DataSymbol {
                        address,
                        name: name.clone(),
                        size,
                        ty: None,
                    },
                );
            }
        }
        Ok(data.into_values().collect())
    }

    fn types(&self) -> CoreResult<TypeLibrary> {
        let session = self.session()?;
        let loaded = self.loaded()?;
        let mut types = TypeLibrary::default();
        // Of the platform, only what the program was seen to use.
        if let Some(known) = &session.known {
            let used = session.platform.iter().map(String::as_str);
            for name in used.chain(loaded.objc.classes()) {
                if let Some(def) = known.types.get(name).filter(|def| !def.is_open()) {
                    types.types.insert(name.to_string(), def.clone());
                }
            }
        }
        types.extend(session.learning.found.types.clone());
        types.extend(loaded.debug.types.clone());
        types.extend(session.user_types.clone());
        Ok(types)
    }

    fn data_model(&self) -> DataModel {
        self.loaded()
            .map_or(DataModel::LP64, |loaded| loaded.image.data_model())
    }

    fn read_bytes(&self, addr: u64, len: usize) -> CoreResult<Vec<u8>> {
        let bytes = self.loaded()?.image.slice(addr);
        let mut bytes = bytes[..len.min(bytes.len())].to_vec();
        mirage_core::apply_patches(&self.session()?.patches, addr, &mut bytes);
        Ok(bytes)
    }

    fn patched_file(&self) -> CoreResult<Vec<u8>> {
        let image = &self.loaded()?.image;
        let mut file = std::fs::read(&self.path)?;
        // Universal binaries hold the program somewhere inside.
        let start = match file == image.bytes {
            true => Some(0),
            false => {
                let head = &image.bytes[..image.bytes.len().min(64)];
                let mut starts = (0..file.len()).step_by(4);
                starts.find(|&at| {
                    file[at..].starts_with(head) && file[at..].starts_with(&image.bytes)
                })
            }
        };
        let start = start.filter(|_| !image.bytes.is_empty()).ok_or_else(|| {
            CoreError::LoadFailed(
                "Libraries, object files and text formats such as Intel HEX cannot be saved with \
                 changes"
                    .into(),
            )
        })?;
        for (address, bytes) in &self.session()?.patches {
            for (address, byte) in (*address..).zip(bytes) {
                if let Some(at) = image.offset(address) {
                    file[start + at] = *byte;
                }
            }
        }
        Ok(file)
    }

    fn source_location(&self, addr: u64) -> Option<SourceLocation> {
        let loaded = self.loaded().ok()?;
        loaded.function_containing(addr)?;
        loaded.debug.location(addr)
    }

    fn load_debug_info(&mut self, path: &Path) -> CoreResult<String> {
        let info = debug::load(path, &self.loaded()?.image)?;
        let summary = info.summary();
        let binary = self.path.clone();
        self.open(&binary, Some(info))?;
        Ok(summary)
    }
}
