//! What the symbols of a C++ program say about its functions and classes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mirage_core::cxx::{self, Declaration, Runtime};
use mirage_core::{
    Address, ArchKind, BinaryFormat, CType, DataSymbol, Field, FuncSig, FunctionInfo, ImportInfo,
    Param, TypeKind, TypeLibrary,
};

use crate::demangle;
use crate::image::Image;

/// Finds out whose standard library the program uses.
pub fn runtime(
    image: &Image,
    functions: &BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
) -> Runtime {
    let symbols = || {
        let own = functions.values().filter_map(|f| f.raw_symbol.as_deref());
        own.chain(
            imports
                .iter()
                .map(|i| i.symbol.as_deref().unwrap_or(&i.name)),
        )
    };
    let has = |mark: &str| symbols().any(|symbol| symbol.contains(mark));
    if image.is_windows {
        return match has("_ZNSt") || has("_ZNKSt") || has("_ZSt") {
            true => Runtime::Libstdcxx,
            false => Runtime::Msvc,
        };
    }
    if matches!(
        image.info.format,
        BinaryFormat::MachO32 | BinaryFormat::MachO64
    ) {
        return match image.info.arch {
            ArchKind::Aarch64 => Runtime::LibcxxAlternate,
            _ => Runtime::Libcxx,
        };
    }
    match has("St3__1") || has("St6__ndk1") {
        true => Runtime::Libcxx,
        false => Runtime::Libstdcxx,
    }
}

/// Which scopes are classes. The symbols of namespaces look the same.
fn classes<'a>(declared: impl Iterator<Item = &'a Declaration> + Clone) -> BTreeSet<String> {
    fn mentioned(ty: &CType, out: &mut BTreeSet<String>) {
        match ty {
            CType::Named(name) => {
                out.insert(name.clone());
            }
            CType::Pointer(inner) | CType::Array(inner, _) => mentioned(inner, out),
            _ => {}
        }
    }
    let mut out: BTreeSet<String> = declared
        .clone()
        .filter(|declaration| declaration.is_method == Some(true))
        .filter_map(|declaration| declaration.scope.clone())
        .collect();
    for declaration in declared {
        for ty in &declaration.params {
            mentioned(ty, &mut out);
        }
        if let Some(scope) = &declaration.scope {
            let is_template = scope.ends_with('>');
            let is_alias = scope
                .strip_prefix("std::")
                .is_some_and(|name| name.contains("string") || name.ends_with("stream"));
            if is_template || is_alias {
                out.insert(scope.clone());
            }
        }
    }
    out
}

/// Gives functions the prototypes that their symbols spell out. Returns those and their scopes.
pub fn declare(
    functions: &BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
    image: &Image,
    signatures: &mut BTreeMap<Address, FuncSig>,
    library: &mut TypeLibrary,
) -> HashMap<Address, Option<String>> {
    let model = image.data_model();
    let own = functions
        .iter()
        .filter_map(|(&address, function)| Some((address, function.raw_symbol.as_deref()?)));
    let imported = imports
        .iter()
        .filter_map(|import| Some((import.slot?, import.symbol.as_deref()?)));
    let declared: HashMap<Address, Declaration> = own
        .chain(imported)
        .filter(|(address, _)| !signatures.contains_key(address))
        .filter_map(|(address, symbol)| Some((address, demangle::declaration(symbol, model)?)))
        .collect();
    let classes = classes(declared.values());
    let mut scopes = HashMap::new();
    for (address, mut declaration) in declared {
        let is_class = declaration
            .scope
            .as_ref()
            .is_some_and(|scope| classes.contains(scope));
        for ty in &mut declaration.params {
            // Whatever it is, it takes one register: a number, or the address of an object.
            let word = CType::Unknown {
                size: u64::from(model.pointer),
            };
            *ty = cxx::passed(std::mem::replace(ty, CType::Void)).unwrap_or(word);
        }
        // Objects are returned through a pointer that the symbol does not mention.
        declaration.ret = declaration.ret.take().and_then(cxx::passed);
        let has_this = declaration.is_method.unwrap_or(is_class);
        let sig = declaration.signature(has_this);
        scopes.insert(address, declaration.scope.take());
        let types = sig.params.iter().map(|p| &p.ty).chain([&sig.ret]);
        for ty in types {
            add_classes(ty, library);
        }
        signatures.insert(address, sig);
    }
    scopes
}

fn add_classes(ty: &CType, library: &mut TypeLibrary) {
    match ty {
        CType::Named(name) if !library.types.contains_key(name) => {
            library.insert(name, TypeKind::Opaque);
        }
        CType::Pointer(inner) | CType::Array(inner, _) => add_classes(inner, library),
        CType::Function(sig) => {
            add_classes(&sig.ret, library);
            for param in &sig.params {
                add_classes(&param.ty, library);
            }
        }
        _ => {}
    }
}

/// The virtual functions of a class.
#[derive(Clone, Debug, PartialEq)]
pub struct VTable {
    pub class: String,
    /// Where they are implemented. Pure virtual functions are nowhere.
    pub slots: Vec<Option<Address>>,
}

impl VTable {
    pub fn type_name(class: &str) -> String {
        format!("{class}::vtable")
    }
}

/// Reads the tables of virtual functions that have symbols.
pub fn vtables(image: &Image, data: &BTreeMap<Address, DataSymbol>) -> Vec<VTable> {
    let word = image.pointer_size() as u64;
    let mut tables: Vec<VTable> = Vec::new();
    let mut infos: HashMap<Address, &str> = HashMap::new();
    for (&address, symbol) in data {
        if let Some(class) = symbol.name.strip_prefix("typeinfo for ") {
            infos.insert(address, class);
        }
        let itanium = symbol.name.strip_prefix("{vtable(");
        let itanium = itanium.and_then(|name| name.strip_suffix(")}"));
        let msvc = symbol.name.strip_suffix("::`vftable'");
        let Some((class, header)) = itanium.map(|c| (c, 2)).or(msvc.map(|c| (c, 0))) else {
            continue;
        };
        let first = address + header * word;
        let last = address + symbol.size;
        let mut slots = Vec::new();
        for at in (first..last).step_by(word as usize).take(512) {
            match image.pointer_at(at) {
                Some(to) if image.is_code(to) => slots.push(Some(to)),
                // The next table of a class with several bases starts with offsets.
                Some(to) if to != 0 && msvc.is_some() => break,
                _ => slots.push(None),
            }
        }
        while slots.last() == Some(&None) {
            slots.pop();
        }
        if !slots.is_empty() {
            tables.push(VTable {
                class: class.to_string(),
                slots,
            });
        }
    }
    // Abstract classes have no table of their own. Their functions come first in derived ones.
    let bases: Vec<(&str, &str)> = infos
        .iter()
        .filter_map(|(&at, &class)| {
            let base = image.pointer_at(at + 2 * word)?;
            Some((class, *infos.get(&base)?))
        })
        .collect();
    for _ in 0..4 {
        let mut found: BTreeMap<&str, Vec<Option<Address>>> = BTreeMap::new();
        for &(class, base) in &bases {
            if tables.iter().any(|table| table.class == base) {
                continue;
            }
            let Some(derived) = tables.iter().find(|table| table.class == class) else {
                continue;
            };
            let slots = found.entry(base).or_insert_with(|| derived.slots.clone());
            slots.truncate(derived.slots.len());
        }
        if found.is_empty() {
            break;
        }
        for (class, slots) in found {
            tables.push(VTable {
                class: class.to_string(),
                slots,
            });
        }
    }
    tables
}

/// Declares the tables as structures of function pointers.
pub fn vtable_types(
    tables: &[VTable],
    pointer: u8,
    function: impl Fn(Address) -> Option<(String, FuncSig)>,
) -> TypeLibrary {
    let mut out = TypeLibrary::default();
    for table in tables {
        let mut names = BTreeSet::new();
        let mut fields = Vec::new();
        for (n, slot) in table.slots.iter().enumerate() {
            let known = slot.and_then(&function);
            let mut name = known.as_ref().map_or_else(
                || format!("method_{n}"),
                |(name, _)| {
                    let base = name.rsplit("::").next().unwrap_or(name);
                    match base.strip_prefix('~') {
                        Some(_) => "destroy".to_string(),
                        None => base.replace(|c: char| !c.is_alphanumeric() && c != '_', "_"),
                    }
                },
            );
            if !names.insert(name.clone()) {
                name = match name.as_str() {
                    "destroy" => "delete_this".into(),
                    _ => format!("{name}_{n}"),
                };
                names.insert(name.clone());
            }
            let mut sig = known.map_or_else(
                || FuncSig {
                    ret: CType::Unstated,
                    params: Vec::new(),
                    variadic: false,
                    noreturn: false,
                },
                |(_, sig)| sig,
            );
            let this = Param {
                name: "this".into(),
                ty: CType::named(table.class.clone()).pointer_to(),
            };
            match sig.params.first_mut() {
                Some(first) => *first = this,
                None => sig.params.push(this),
            }
            if sig.ret == CType::Unstated {
                sig.ret = CType::Unknown {
                    size: u64::from(pointer),
                };
            }
            fields.push(Field {
                name,
                offset: n as u64 * u64::from(pointer),
                ty: CType::Function(Box::new(sig)).pointer_to(),
                bits: None,
            });
        }
        out.insert(
            &VTable::type_name(&table.class),
            TypeKind::Struct {
                size: table.slots.len() as u64 * u64::from(pointer),
                fields,
            },
        );
    }
    out
}
