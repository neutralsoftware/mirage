//! Prototypes and types of well-known library functions.

use crate::cparse::parse_header;
use crate::ctypes::{DataModel, FuncSig, TypeLibrary};
use crate::types::BinaryFormat;

const LIBC: &str = include_str!("../headers/libc.h");
const POSIX: &str = include_str!("../headers/posix.h");
const WIN32: &str = include_str!("../headers/win32.h");

/// The functions a binary of this format can be expected to import.
pub fn standard_library(format: BinaryFormat, model: DataModel) -> TypeLibrary {
    let mut library = TypeLibrary::default();
    let platform = match format {
        BinaryFormat::Pe32 | BinaryFormat::Pe64 => WIN32,
        _ => POSIX,
    };
    for text in [LIBC, platform] {
        match parse_header(text, model, &library) {
            Ok(parsed) => library.extend(parsed),
            Err(err) => debug_assert!(false, "bundled header: {err}"),
        }
    }
    library
}

/// Finds a prototype by linker name, ignoring the decorations that platforms add:
/// `_printf` on Mach-O, `printf@GLIBC_2.2.5` on ELF, `__imp_` and `_Sleep@4` on Windows.
pub fn find_prototype<'a>(library: &'a TypeLibrary, symbol: &str) -> Option<&'a FuncSig> {
    let base = symbol.split('@').next().unwrap_or(symbol);
    let base = base.strip_prefix("__imp_").unwrap_or(base);
    // Darwin suffixes such as `_fopen$DARWIN_EXTSN`.
    let base = base.split('$').next().unwrap_or(base);
    library
        .functions
        .get(base)
        .or_else(|| library.functions.get(base.strip_prefix('_')?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctypes::CType;

    #[test]
    fn bundled_headers_parse_on_every_data_model() {
        for (format, model) in [
            (BinaryFormat::Elf64, DataModel::LP64),
            (BinaryFormat::Elf32, DataModel::ILP32),
            (BinaryFormat::Pe64, DataModel::LLP64),
            (BinaryFormat::Pe32, DataModel::WIN32),
        ] {
            let library = standard_library(format, model);
            assert!(library.functions.len() > 350, "{}", library.functions.len());
            let fread = &library.functions["fread"];
            assert_eq!(fread.params.len(), 4);
            // Every name used by a prototype must be defined, or engines cannot lower it.
            for (name, sig) in &library.functions {
                let mut pending: Vec<&CType> =
                    sig.params.iter().map(|p| &p.ty).chain([&sig.ret]).collect();
                while let Some(ty) = pending.pop() {
                    match ty {
                        CType::Named(ty) => {
                            assert!(library.types.contains_key(ty), "{name} uses unknown {ty}")
                        }
                        CType::Pointer(inner) | CType::Array(inner, _) => pending.push(inner),
                        CType::Function(sig) => {
                            pending.push(&sig.ret);
                            pending.extend(sig.params.iter().map(|p| &p.ty));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    #[test]
    fn decorated_names_find_their_prototype() {
        let library = standard_library(BinaryFormat::Pe32, DataModel::WIN32);
        for name in [
            "printf",
            "_printf",
            "__imp_printf",
            "_Sleep@4",
            "malloc@GLIBC_2.2.5",
        ] {
            assert!(find_prototype(&library, name).is_some(), "{name}");
        }
        assert!(find_prototype(&library, "sub_401000").is_none());
    }
}
