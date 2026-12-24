//! What the symbols of a C++ program say about its functions and classes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mirage_core::cxx::{self, Declaration, Runtime};
use mirage_core::{
    Address, ArchKind, BinaryFormat, CType, FuncSig, FunctionInfo, ImportInfo, TypeKind,
    TypeLibrary,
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

/// Gives functions the prototypes that their symbols spell out.
pub fn declare(
    functions: &BTreeMap<Address, FunctionInfo>,
    imports: &[ImportInfo],
    image: &Image,
    signatures: &mut BTreeMap<Address, FuncSig>,
    library: &mut TypeLibrary,
) {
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
        let types = sig.params.iter().map(|p| &p.ty).chain([&sig.ret]);
        for ty in types {
            add_classes(ty, library);
        }
        signatures.insert(address, sig);
    }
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
