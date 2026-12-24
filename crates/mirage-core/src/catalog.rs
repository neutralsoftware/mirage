//! Prototypes, types and constants of whole platforms. There are tens of thousands, so they stay
//! text until a program mentions them.

use std::io::Read;
use std::sync::OnceLock;

use crate::cparse::{parse_header, parse_signature, parse_type};
use crate::ctypes::{CType, DataModel, FuncSig, TypeKind, TypeLibrary};
use crate::types::ArchKind;

/// One line per name, sorted: a letter for the kind, the name, a tab and C.
struct Text {
    text: String,
    /// Where each line starts.
    lines: Vec<u32>,
}

/// The names of one platform, as they look on one processor.
#[derive(Clone, Copy)]
pub struct Catalog {
    text: &'static Text,
    model: DataModel,
    /// Kinds of types and functions to look for, the most specific first.
    types: &'static [u8],
    functions: &'static [u8],
}

const WINDOWS: &[u8] = include_bytes!("../catalogs/windows.txt.gz");
const APPLE: &[u8] = include_bytes!("../catalogs/apple.txt.gz");

fn unpack(packed: &[u8]) -> Text {
    let mut text = String::new();
    let mut reader = flate2::read::GzDecoder::new(packed);
    if let Err(err) = reader.read_to_string(&mut text) {
        debug_assert!(false, "bundled catalog: {err}");
        text.clear();
    }
    let mut start = 0;
    let lines = text.split_inclusive('\n').map(|line| {
        let at = start;
        start += line.len();
        at as u32
    });
    let lines = lines.collect();
    Text { text, lines }
}

impl Text {
    fn find(&self, kind: u8, name: &str) -> Option<&str> {
        let key = |&start: &u32| {
            let line = &self.text.as_bytes()[start as usize..];
            // Longer names need no more than this to be told apart.
            let end = line.iter().take(name.len() + 2).position(|&b| b == b'\t');
            (
                line[0],
                &line[1..end.unwrap_or(line.len().min(name.len() + 2))],
            )
        };
        let wanted = (kind, name.as_bytes());
        let at = self
            .lines
            .binary_search_by(|start| key(start).cmp(&wanted))
            .ok()?;
        let line = self.text[self.lines[at] as usize..].lines().next()?;
        line.split_once('\t').map(|(_, value)| value)
    }
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Catalog({} bytes)", self.text.text.len())
    }
}

impl Catalog {
    pub fn windows(arch: ArchKind, model: DataModel) -> Self {
        static TEXT: OnceLock<Text> = OnceLock::new();
        Self {
            text: TEXT.get_or_init(|| unpack(WINDOWS)),
            model,
            types: match arch {
                ArchKind::X86 => b"tT",
                ArchKind::Aarch64 => b"aT",
                _ => b"T",
            },
            functions: match arch {
                ArchKind::X86 => b"fF",
                _ => b"F",
            },
        }
    }

    /// Frameworks look the same on every processor that Apple still supports.
    pub fn apple(model: DataModel) -> Self {
        static TEXT: OnceLock<Text> = OnceLock::new();
        Self {
            text: TEXT.get_or_init(|| unpack(APPLE)),
            model,
            types: b"T",
            functions: b"F",
        }
    }

    fn type_text(&self, name: &str) -> Option<&'static str> {
        let text = self.text;
        self.types.iter().find_map(|&kind| text.find(kind, name))
    }

    /// Whether this is the name of a type.
    pub fn has_type(&self, name: &str) -> bool {
        self.type_text(name).is_some()
    }

    /// Whether this is the name of a structure or class.
    pub fn has_struct(&self, name: &str) -> bool {
        let text = self.type_text(name).unwrap_or_default();
        text.starts_with("struct") || text.starts_with("#pragma")
    }

    /// Looks up a function: its plain name and prototype. The types it needs are added to the
    /// library.
    pub fn function(&self, name: &str, library: &mut TypeLibrary) -> Option<(String, FuncSig)> {
        let find = |name: &str| {
            let text = self.text;
            let mut kinds = self.functions.iter();
            kinds.find_map(|&kind| text.find(kind, name))
        };
        // `_Sleep@4` and `__imp_Sleep` are what linkers make of it.
        let base = name.strip_prefix("__imp_").unwrap_or(name);
        let base = base.split('@').next().unwrap_or(base);
        let text = find(base).or_else(|| find(base.strip_prefix('_')?))?;
        self.complete(text, library);
        let parsed = parse_signature(text, self.model, library);
        debug_assert!(parsed.is_ok(), "{name}: {parsed:?}");
        parsed.ok()
    }

    /// The class that a class extends. The root of all has none.
    pub fn superclass(&self, class: &str) -> Option<&'static str> {
        let text = self.text;
        text.find(b'C', class).filter(|base| !base.is_empty())
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.text.find(b'C', class).is_some()
    }

    /// Looks up a method of a class or one that it extends. The object and the selector are not
    /// among the parameters.
    pub fn method(
        &self,
        class: &str,
        selector: &str,
        is_static: bool,
        library: &mut TypeLibrary,
    ) -> Option<FuncSig> {
        let sign = if is_static { '+' } else { '-' };
        let mut class = class;
        for _ in 0..32 {
            let found = self.text.find(b'M', &format!("{sign}[{class} {selector}]"));
            if let Some(text) = found {
                return self.message(text, library);
            }
            class = self.superclass(class)?;
        }
        None
    }

    /// What a message means when nothing is known about who gets it.
    pub fn selector(&self, selector: &str, library: &mut TypeLibrary) -> Option<FuncSig> {
        let text = self.text;
        self.message(text.find(b'S', selector)?, library)
    }

    fn message(&self, text: &str, library: &mut TypeLibrary) -> Option<FuncSig> {
        let (result, params) = text.split_at(text.find('(')?);
        self.complete(text, library);
        let declaration = format!("{result} method{params};");
        let parsed = parse_signature(&declaration, self.model, library);
        debug_assert!(parsed.is_ok(), "{text}: {parsed:?}");
        parsed.ok().map(|(_, sig)| sig)
    }

    /// The type of a variable that a library exports.
    pub fn variable(&self, name: &str, library: &mut TypeLibrary) -> Option<CType> {
        let text = self.text;
        let found = |name: &str| text.find(b'V', name);
        let text = found(name).or_else(|| found(name.strip_prefix('_')?))?;
        self.complete(text, library);
        parse_type(text, self.model, library).ok()
    }

    /// Adds the definition of a type. Types it only points to are added by name.
    pub fn define(&self, name: &str, library: &mut TypeLibrary) -> bool {
        self.define_within(name, library, &mut Vec::new())
    }

    fn define_within(&self, name: &str, library: &mut TypeLibrary, busy: &mut Vec<String>) -> bool {
        let Some(text) = self.type_text(name) else {
            return false;
        };
        library.insert(name, TypeKind::Opaque);
        if !text.starts_with("enum") {
            busy.push(name.to_string());
            self.complete_within(text, library, busy);
            busy.pop();
        }
        match parse_header(&text.replace('\u{b}', "\n"), self.model, library) {
            Ok(parsed) => {
                library.extend(parsed);
                true
            }
            Err(err) => {
                debug_assert!(false, "{name}: {err}");
                false
            }
        }
    }

    /// Adds the types that a declaration mentions.
    pub fn complete(&self, text: &str, library: &mut TypeLibrary) {
        self.complete_within(text, library, &mut Vec::new());
    }

    /// `busy` holds the types that are being defined, which mention themselves.
    fn complete_within(&self, text: &str, library: &mut TypeLibrary, busy: &mut Vec<String>) {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut rest = text;
        while let Some(start) = rest.find(is_word) {
            rest = &rest[start..];
            let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            rest = after;
            let is_open = library
                .types
                .get(word)
                .is_none_or(|def| def.kind == TypeKind::Opaque);
            if !is_open
                || word.starts_with(|c: char| c.is_ascii_digit())
                || busy.iter().any(|name| name == word)
            {
                continue;
            }
            let is_pointer = after.trim_start().starts_with('*');
            let Some(text) = self.type_text(word) else {
                continue;
            };
            // `typedef` has to be known in any case: it can be a pointer.
            if is_pointer && !text.starts_with("typedef") {
                library.insert(word, TypeKind::Opaque);
            } else {
                self.define_within(word, library, busy);
            }
        }
    }

    /// The name of an interface or class with this identifier, as 16 bytes in memory.
    pub fn guid(&self, bytes: &[u8]) -> Option<&'static str> {
        let bytes: &[u8; 16] = bytes.try_into().ok()?;
        let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
        let turned = |range: std::ops::Range<usize>| -> String {
            bytes[range]
                .iter()
                .rev()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let name = format!(
            "{}-{}-{}-{}-{}",
            turned(0..4),
            turned(4..6),
            turned(6..8),
            hex(&bytes[8..10]),
            hex(&bytes[10..16]),
        );
        self.text.find(b'G', &name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_functions_come_with_their_types() {
        let catalog = Catalog::windows(ArchKind::X86_64, DataModel::LLP64);
        let mut library = crate::libs::standard_library(true, DataModel::LLP64);
        let (_, sig) = catalog.function("CreateFileW", &mut library).unwrap();
        assert_eq!(sig.params[1].ty, CType::named("FILE_ACCESS_RIGHTS"));
        let rights = library.types["FILE_ACCESS_RIGHTS"].definition();
        assert!(rights.contains("GENERIC_READ = "), "{rights}");
        let found = catalog.function("__imp_RegisterClassExW", &mut library);
        let (name, sig) = found.unwrap();
        assert_eq!(name, "RegisterClassExW");
        assert_eq!(sig.params[0].ty.declare(""), "WNDCLASSEXW *");
        assert!(catalog.define("WNDCLASSEXW", &mut library));
        let class = CType::named("WNDCLASSEXW");
        assert_eq!(library.layout(&class, DataModel::LLP64), Some((80, 8)));
        assert!(catalog.function("sub_1000", &mut library).is_none());
    }

    #[test]
    fn types_depend_on_the_processor() {
        for (arch, model, size) in [
            (ArchKind::X86, DataModel::WIN32, 716),
            (ArchKind::X86_64, DataModel::LLP64, 1232),
            (ArchKind::Aarch64, DataModel::LLP64, 912),
        ] {
            let mut library = crate::libs::standard_library(true, model);
            let catalog = Catalog::windows(arch, model);
            assert!(catalog.define("CONTEXT", &mut library));
            let layout = library.layout(&CType::named("CONTEXT"), model);
            assert_eq!(layout.unwrap().0, size, "{arch:?}");
        }
    }

    #[test]
    fn interfaces_have_tables_and_identifiers() {
        let catalog = Catalog::windows(ArchKind::X86_64, DataModel::LLP64);
        let mut library = crate::libs::standard_library(true, DataModel::LLP64);
        assert!(catalog.define("IUnknownVtbl", &mut library));
        let table = library.types["IUnknownVtbl"].definition();
        assert!(
            table.contains("(*QueryInterface)(IUnknown *this"),
            "{table}"
        );
        let id = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        assert_eq!(catalog.guid(&id), Some("IID_IUnknown"));
    }

    #[test]
    fn frameworks_know_their_classes() {
        let catalog = Catalog::apple(DataModel::LP64);
        let mut library = crate::libs::standard_library(false, DataModel::LP64);
        let mut method = |class: &str, selector: &str, is_static: bool| {
            let sig = catalog.method(class, selector, is_static, &mut library);
            sig.map(|sig| sig.declare("m"))
        };
        assert_eq!(
            method("NSMutableString", "length", false).unwrap(),
            "NSUInteger m(void)"
        );
        let format = method("NSString", "stringWithFormat:", true).unwrap();
        assert_eq!(format, "NSString *m(NSString *format, ...)");
        assert_eq!(method("NSString", "stringWithFormat:", false), None);
        let write = "writeToFile:atomically:encoding:error:";
        let write = method("NSString", write, false).unwrap();
        assert!(
            write.ends_with("NSStringEncoding enc, NSError **error)"),
            "{write}"
        );
        let (_, sig) = catalog.function("CGRectGetWidth", &mut library).unwrap();
        assert_eq!(
            library.layout(&sig.params[0].ty, DataModel::LP64),
            Some((32, 8))
        );
        let key = catalog.variable("_NSFilePathErrorKey", &mut library);
        assert_eq!(key, Some(CType::named("NSErrorUserInfoKey")));
    }

    /// Every line has to be something that the parser understands. This takes one of a few, but
    /// other ones each time the catalog changes.
    fn check(catalog: Catalog, is_windows: bool) {
        let mut library = crate::libs::standard_library(is_windows, catalog.model);
        let mut wrong = Vec::new();
        for line in catalog.text.text.lines().step_by(7) {
            let (key, text) = line.split_once('\t').unwrap();
            assert_eq!(catalog.text.find(key.as_bytes()[0], &key[1..]), Some(text));
            let mut parse = |text: &str| {
                catalog.complete(text, &mut library);
                let text = text.replace('\u{b}', "\n");
                if let Err(err) = parse_header(&text, catalog.model, &library) {
                    wrong.push(format!("{key}: {err}"));
                }
            };
            match key.as_bytes()[0] {
                b'T' | b'F' => parse(text),
                b'V' => parse(&format!("typedef {text} variable;")),
                b'M' | b'S' => {
                    let (result, params) = text.split_at(text.find('(').unwrap());
                    parse(&format!("{result} method{params};"));
                }
                _ => {}
            }
        }
        let some = &wrong[..wrong.len().min(40)];
        assert!(wrong.is_empty(), "{} wrong: {some:#?}", wrong.len());
    }

    #[test]
    fn everything_in_the_windows_catalog_parses() {
        check(Catalog::windows(ArchKind::X86_64, DataModel::LLP64), true);
    }

    #[test]
    fn everything_in_the_apple_catalog_parses() {
        check(Catalog::apple(DataModel::LP64), false);
    }
}
