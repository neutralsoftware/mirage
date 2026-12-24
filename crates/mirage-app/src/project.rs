//! The open program together with the user's edits, and questions the views ask about it.

use std::collections::HashMap;

use mirage_core::{
    Address, ArchKind, BinaryFormat, BinaryInfo, DataModel, FunctionInfo, FunctionOrigin,
    SectionInfo, Xref,
};

use crate::worker::Program;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameKind {
    Function,
    Import,
    Data,
    Text,
}

#[derive(Clone)]
pub struct Project {
    pub program: Program,
    slots: HashMap<Address, usize>,
}

impl Project {
    pub fn new(program: Program) -> Self {
        let slots = program
            .imports
            .iter()
            .enumerate()
            .flat_map(|(n, import)| {
                import
                    .slot
                    .into_iter()
                    .chain(import.thunk)
                    .map(move |a| (a, n))
            })
            .collect();
        Self { program, slots }
    }

    pub fn file_name(&self) -> String {
        crate::recents::file_name(self.program.info.path.as_ref())
    }

    pub fn function(&self, address: Address) -> Option<&FunctionInfo> {
        let functions = &self.program.functions;
        functions
            .binary_search_by_key(&address, |f| f.address)
            .ok()
            .map(|at| &functions[at])
    }

    /// The function whose code covers `address`.
    pub fn function_around(&self, address: Address) -> Option<&FunctionInfo> {
        let functions = &self.program.functions;
        let at = functions
            .partition_point(|f| f.address <= address)
            .checked_sub(1)?;
        let function = &functions[at];
        let size = function.size_hint.unwrap_or(1).max(1);
        (address - function.address < size).then_some(function)
    }

    pub fn function_name(&self, function: &FunctionInfo) -> String {
        let renames = &self.program.edits.annotations.renames;
        renames
            .get(&function.address)
            .unwrap_or(&function.name)
            .clone()
    }

    /// The declaration of a function under the name it has now.
    pub fn signature(&self, function: &FunctionInfo) -> Option<String> {
        let edited = self
            .program
            .edits
            .annotations
            .signatures
            .get(&function.address);
        let signature = edited.or(function.signature.as_ref())?;
        let (head, params) = signature.split_once('(')?;
        let head = head.trim_end();
        let result = head.trim_end_matches(|c: char| c.is_alphanumeric() || "_:~$.@?".contains(c));
        // Function pointers as results put the name somewhere else.
        if result.is_empty() || head.contains('<') || params.contains(")(") {
            return Some(signature.clone());
        }
        Some(format!("{result}{}({params}", self.function_name(function)))
    }

    /// What an address is called, if it is called anything.
    pub fn name(&self, address: Address) -> Option<(String, NameKind)> {
        let renamed = self
            .program
            .edits
            .annotations
            .renames
            .get(&address)
            .cloned();
        if let Some(function) = self.function(address) {
            let kind = match function.origin {
                FunctionOrigin::ImportStub => NameKind::Import,
                _ => NameKind::Function,
            };
            return Some((renamed.unwrap_or_else(|| function.name.clone()), kind));
        }
        if let Some(&import) = self.slots.get(&address) {
            let name = self.program.imports[import].name.clone();
            return Some((renamed.unwrap_or(name), NameKind::Import));
        }
        let data = &self.program.data;
        if let Ok(at) = data.binary_search_by_key(&address, |d| d.address) {
            return Some((
                renamed.unwrap_or_else(|| data[at].name.clone()),
                NameKind::Data,
            ));
        }
        if let Some(name) = renamed {
            return Some((name, NameKind::Data));
        }
        let strings = &self.program.strings;
        let at = strings.binary_search_by_key(&address, |s| s.address).ok()?;
        Some((quoted(&strings[at].text, 60), NameKind::Text))
    }

    /// A name for display, falling back to the function it is in or the bare address.
    pub fn label(&self, address: Address) -> String {
        if let Some((name, _)) = self.name(address) {
            return name;
        }
        match self.function_around(address) {
            Some(f) => format!("{}+{:#x}", self.function_name(f), address - f.address),
            None => format!("{address:#x}"),
        }
    }

    pub fn section(&self, address: Address) -> Option<&SectionInfo> {
        self.program
            .info
            .sections
            .iter()
            .find(|s| address >= s.address && address - s.address < s.size)
    }

    /// References to an address. Calls of an import may name its slot or its stub.
    pub fn references(&self, address: Address) -> Vec<Xref> {
        let mut out = self.program.xrefs.to(address).to_vec();
        if let Some(&n) = self.slots.get(&address) {
            let import = &self.program.imports[n];
            for other in import
                .slot
                .into_iter()
                .chain(import.thunk)
                .filter(|&a| a != address)
            {
                let stub = import.thunk.map(|at| at..at + 16).unwrap_or_default();
                // The jump inside the stub is not worth showing.
                let used = self
                    .program
                    .xrefs
                    .to(other)
                    .iter()
                    .filter(|x| !stub.contains(&x.from));
                out.extend(used.copied());
            }
        }
        out.sort_unstable_by_key(|x| x.from);
        out.dedup_by_key(|x| x.from);
        out
    }

    /// The address of a function, import or global with this name.
    pub fn find(&self, name: &str) -> Option<Address> {
        let renames = &self.program.edits.annotations.renames;
        renames
            .iter()
            .find(|(_, new)| *new == name)
            .map(|(&address, _)| address)
            .or_else(|| {
                self.program
                    .functions
                    .iter()
                    .find(|f| f.name == name)
                    .map(|f| f.address)
            })
            .or_else(|| {
                self.program
                    .data
                    .iter()
                    .find(|d| d.name == name)
                    .map(|d| d.address)
            })
            .or_else(|| {
                self.program
                    .imports
                    .iter()
                    .find(|i| i.name == name)
                    .and_then(|i| i.slot)
            })
    }

    pub fn data_model(&self) -> DataModel {
        self.program.data_model
    }

    pub fn is_bookmarked(&self, address: Address) -> bool {
        self.program
            .edits
            .annotations
            .bookmarks
            .contains_key(&address)
    }

    /// The function to show first.
    pub fn start(&self) -> Option<Address> {
        let functions = &self.program.functions;
        let named = |name: &str| functions.iter().find(|f| f.name == name).map(|f| f.address);
        // Programs with windows have a `main` that belongs to the runtime.
        let all = ["wWinMain", "WinMain", "main", "main.main"];
        all.into_iter()
            .find_map(named)
            .or_else(|| {
                self.program
                    .info
                    .entry_point
                    .filter(|&a| self.function(a).is_some())
            })
            .or_else(|| functions.first().map(|f| f.address))
    }
}

/// Text as a C literal, shortened to `limit` characters.
pub fn quoted(text: &str, limit: usize) -> String {
    let mut out = String::from("\"");
    for c in text.chars().take(limit) {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push('·'),
            c => out.push(c),
        }
    }
    out.push_str(if text.chars().nth(limit).is_some() {
        "…\""
    } else {
        "\""
    });
    out
}

/// A long Rust or C++ name without the modules in front, so that lists show what differs:
/// `<grep::searcher::Searcher>::search` becomes `<Searcher>::search`.
pub fn short_name(name: &str) -> String {
    if name.len() < 24 || !name.contains("::") {
        return name.to_string();
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
        if end == 0 {
            out.push(first);
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let (word, tail) = rest.split_at(end);
        rest = tail;
        // A module is followed by a type, or by something that has members itself.
        let is_module = tail.strip_prefix("::").is_some_and(|next| {
            let len = next.find(|c| !is_word(c)).unwrap_or(next.len());
            len > 0
                && (next.starts_with(char::is_uppercase)
                    || next[len..].starts_with("::") && !next[len..].starts_with("::<"))
        });
        if is_module && word.starts_with(|c: char| c.is_lowercase()) {
            rest = &tail[2..];
        } else {
            out.push_str(word);
        }
    }
    out
}

/// `0x401000`, `401000h` or bare digits that can only be an address.
pub fn parse_address(text: &str) -> Option<Address> {
    let text = text.trim();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .or_else(|| text.strip_suffix(['h', 'H']))
        .or_else(|| {
            text.starts_with(|c: char| c.is_ascii_digit())
                .then_some(text)
        })?;
    Address::from_str_radix(digits, 16).ok()
}

pub fn format_name(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::Pe32 => "PE 32-bit",
        BinaryFormat::Pe64 => "PE 64-bit",
        BinaryFormat::Elf32 => "ELF 32-bit",
        BinaryFormat::Elf64 => "ELF 64-bit",
        BinaryFormat::MachO32 => "Mach-O 32-bit",
        BinaryFormat::MachO64 => "Mach-O 64-bit",
        BinaryFormat::Object => "Object file",
        BinaryFormat::Archive => "Static library",
        BinaryFormat::Raw => "Raw binary",
        BinaryFormat::Unknown => "Binary",
    }
}

pub fn arch_name(info: &BinaryInfo) -> String {
    let name = match info.arch {
        ArchKind::Other | ArchKind::Unknown => info.language_id.split(':').next().unwrap_or(""),
        arch => arch.name(),
    };
    let is_mixed = !matches!(
        info.arch,
        ArchKind::X86 | ArchKind::X86_64 | ArchKind::Sparc | ArchKind::Sparc64 | ArchKind::M68k
    );
    if info.big_endian && is_mixed {
        format!("{name}, big endian")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_paths() {
        assert_eq!(
            short_name("<grep_searcher::searcher::Searcher>::search_path::<&str, Sink>"),
            "<Searcher>::search_path::<&str, Sink>"
        );
        assert_eq!(
            short_name("std::rt::lang_start_internal"),
            "rt::lang_start_internal"
        );
        assert_eq!(
            short_name("core::ptr::drop_in_place::<alloc::string::String>"),
            "ptr::drop_in_place::<String>"
        );
        assert_eq!(
            short_name("std::vector<int>::push_back"),
            "std::vector<int>::push_back"
        );
        assert_eq!(short_name("-[NSWindow makeKey]"), "-[NSWindow makeKey]");
    }

    #[test]
    fn reads_addresses() {
        assert_eq!(parse_address("0x401000"), Some(0x401000));
        assert_eq!(parse_address(" 1400h "), Some(0x1400));
        assert_eq!(parse_address("140001000"), Some(0x1_4000_1000));
        assert_eq!(parse_address("add"), None);
        assert_eq!(parse_address("main"), None);
    }

    #[test]
    fn quotes_text() {
        assert_eq!(quoted("a\n\"b\"", 10), "\"a\\n\\\"b\\\"\"");
        assert_eq!(quoted("abcdef", 3), "\"abc…\"");
    }
}
