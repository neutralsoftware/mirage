//! Readable names for compiler-mangled symbols.

use mirage_core::DataModel;
use mirage_core::cxx::{self, Declaration};

use crate::swift;

/// Turns a linker symbol into the name a programmer would recognise.
///
/// `strip_underscore` removes the prefix that Mach-O and 32-bit Windows add to every C symbol.
pub fn readable(symbol: &str, strip_underscore: bool) -> String {
    let base = match symbol.strip_prefix('_') {
        Some(rest) if strip_underscore && !rest.is_empty() => rest,
        _ => symbol,
    };
    if let Some(name) = swift::readable(base) {
        return name;
    }
    if let Ok(name) = rustc_demangle::try_demangle(base) {
        return format!("{name:#}");
    }
    if base.starts_with('?') {
        let flags = msvc_demangler::DemangleFlags::NAME_ONLY;
        if let Ok(name) = msvc_demangler::demangle(base, flags) {
            return cxx::shorten(&name);
        }
    }
    if base.starts_with("_Z") || base.starts_with("__Z") {
        let options = cpp_demangle::DemangleOptions::new()
            .no_params()
            .no_return_type();
        let itanium = base
            .strip_prefix('_')
            .filter(|r| r.starts_with("_Z"))
            .unwrap_or(base);
        if let Ok(symbol) = cpp_demangle::Symbol::new(itanium)
            && let Ok(name) = symbol.demangle_with_options(&options)
        {
            return cxx::shorten(&name);
        }
    }
    base.to_string()
}

/// What a C++ symbol says about the function it names.
pub fn declaration(symbol: &str, model: DataModel) -> Option<Declaration> {
    if rustc_demangle::try_demangle(symbol.strip_prefix('_').unwrap_or(symbol)).is_ok()
        || rustc_demangle::try_demangle(symbol).is_ok()
    {
        return None;
    }
    let text = if symbol.starts_with('?') {
        let flags = msvc_demangler::DemangleFlags::COMPLETE;
        msvc_demangler::demangle(symbol, flags).ok()?
    } else {
        // Mach-O adds one more underscore.
        let symbol = symbol
            .strip_prefix('_')
            .filter(|rest| rest.starts_with("_Z"))
            .unwrap_or(symbol);
        if !symbol.starts_with("_Z") {
            return None;
        }
        cpp_demangle::Symbol::new(symbol).ok()?.demangle().ok()?
    };
    cxx::parse_declaration(&cxx::shorten(&text), model)
}

#[cfg(test)]
mod tests {
    use super::readable;

    #[test]
    fn names_from_every_toolchain() {
        assert_eq!(readable("_main", true), "main");
        assert_eq!(readable("_main", false), "_main");
        assert_eq!(readable("__ZN3foo3barEi", true), "foo::bar");
        assert_eq!(readable("_ZN3foo3barEi", false), "foo::bar");
        assert_eq!(readable("?bar@foo@@YAHH@Z", false), "foo::bar");
        assert_eq!(
            readable("_ZN4core3fmt5write17h0123456789abcdefE", false),
            "core::fmt::write"
        );
        assert_eq!(readable("_", true), "_");
    }
}
