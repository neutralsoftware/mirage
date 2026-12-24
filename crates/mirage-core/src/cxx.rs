//! C++ names and types: the short names people write, prototypes out of demangled symbols, and
//! what the standard containers look like in memory.

use crate::cparse::parse_header;
use crate::ctypes::{CType, DataModel, FuncSig, Param, TypeLibrary};

/// Whose standard library a program was built with. Each lays out its containers differently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Runtime {
    #[default]
    Libcxx,
    /// What Apple uses on ARM.
    LibcxxAlternate,
    Libstdcxx,
    Msvc,
}

/// Text with its template arguments taken apart.
enum Piece {
    Text(String),
    Arguments(Vec<Vec<Piece>>),
}

struct Splitter<'a> {
    text: &'a str,
    at: usize,
}

impl Splitter<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    /// Reads up to the comma or bracket that ends this argument.
    fn argument(&mut self, is_outermost: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut depth = 0usize;
        while let Some(c) = self.rest().chars().next() {
            if self.rest().starts_with("operator") {
                // `operator<<` opens nothing.
                self.at += "operator".len();
                text.push_str("operator");
                let symbols = self.rest().chars();
                let mut symbols: String = symbols
                    .take_while(|c| "<>=!-+*/%&|^~,[]".contains(*c))
                    .collect();
                // `operator<<int>` is `operator<` with an argument, unless it says `<< <`.
                if symbols.ends_with('<') && symbols.len() > 1 && !symbols.starts_with("<<") {
                    symbols.pop();
                }
                self.at += symbols.len();
                text.push_str(&symbols);
                continue;
            }
            match c {
                '<' => {
                    self.at += 1;
                    out.push(Piece::Text(std::mem::take(&mut text)));
                    let mut arguments = Vec::new();
                    loop {
                        arguments.push(self.argument(false));
                        let end = self.rest().chars().next();
                        self.at += usize::from(end.is_some());
                        if end != Some(',') {
                            break;
                        }
                    }
                    out.push(Piece::Arguments(arguments));
                    continue;
                }
                '>' | ',' if !is_outermost && depth == 0 => break,
                '(' | '{' | '[' => depth += 1,
                ')' | '}' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            text.push(c);
            self.at += c.len_utf8();
        }
        out.push(Piece::Text(text));
        out
    }
}

/// Things every program repeats and nobody writes.
fn clean(text: &str) -> String {
    let mut out = text.to_string();
    for inline in ["__1::", "__cxx11::", "__ndk1::", "__fs::"] {
        out = out.replace(&format!("std::{inline}"), "std::");
    }
    while let Some(start) = out.find("[abi:") {
        let end = out[start..].find(']').map_or(out.len(), |n| start + n + 1);
        out.replace_range(start..end, "");
    }
    for word in ["class ", "struct ", "enum ", "union "] {
        while let Some(at) = out.find(word) {
            let is_word = out[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
            if !is_word {
                break;
            }
            out.replace_range(at..at + word.len(), "");
        }
    }
    out
}

const DEFAULTS: [&str; 7] = [
    "std::allocator<",
    "std::default_delete<",
    "std::char_traits<",
    "std::less<",
    "std::hash<",
    "std::equal_to<",
    "std::pmr::polymorphic_allocator<",
];

/// Templates over characters that have a name of their own.
const STREAMS: [&str; 16] = [
    "string",
    "string_view",
    "ostream",
    "istream",
    "iostream",
    "ofstream",
    "ifstream",
    "fstream",
    "stringstream",
    "ostringstream",
    "istringstream",
    "stringbuf",
    "streambuf",
    "filebuf",
    "ios",
    "regex",
];

fn render(pieces: &[Piece]) -> String {
    let mut out = String::new();
    // The last template that was replaced by its alias: old name, new name.
    let mut alias: Option<(String, String)> = None;
    for piece in pieces {
        match piece {
            Piece::Text(text) => {
                let mut text = clean(text);
                // Constructors repeat the name of the template.
                if let Some((old, new)) = alias.take()
                    && let Some(member) = text.strip_prefix("::")
                {
                    let (tilde, rest) = match member.strip_prefix('~') {
                        Some(rest) => ("~", rest),
                        None => ("", member),
                    };
                    if let Some(rest) = rest.strip_prefix(old.as_str())
                        && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    {
                        text = format!("::{tilde}{new}{rest}");
                    }
                }
                out.push_str(&text);
            }
            Piece::Arguments(arguments) => {
                let mut arguments: Vec<String> = arguments
                    .iter()
                    .map(|argument| render(argument).trim().to_string())
                    .collect();
                let start = out
                    .rfind(|c: char| !c.is_alphanumeric() && c != '_' && c != ':')
                    .map_or(0, |n| n + 1);
                let template = out[start..].to_string();
                let character = match arguments.first().map(String::as_str) {
                    Some("char") => Some(""),
                    Some("wchar_t") => Some("w"),
                    Some("char8_t") => Some("u8"),
                    Some("char16_t") => Some("u16"),
                    Some("char32_t") => Some("u32"),
                    _ => None,
                };
                if let Some(short) = template.strip_prefix("std::basic_")
                    && let Some(character) = character
                    && STREAMS.contains(&short)
                    && arguments[1..]
                        .iter()
                        .all(|a| DEFAULTS.iter().any(|d| a.starts_with(d)))
                {
                    out.truncate(start);
                    out.push_str(&format!("std::{character}{short}"));
                    alias = Some((format!("basic_{short}"), format!("{character}{short}")));
                    continue;
                }
                if template.starts_with("std::") {
                    while arguments.len() > 1
                        && arguments
                            .last()
                            .is_some_and(|a| DEFAULTS.iter().any(|d| a.starts_with(d)))
                    {
                        arguments.pop();
                    }
                }
                out.push('<');
                out.push_str(&arguments.join(", "));
                out.push('>');
            }
        }
    }
    out
}

/// `std::__1::vector<int, std::__1::allocator<int> >` becomes `std::vector<int>`.
pub fn shorten(name: &str) -> String {
    if !name.contains('<') {
        return clean(name);
    }
    let mut splitter = Splitter { text: name, at: 0 };
    render(&splitter.argument(true))
}

/// What a demangled symbol says about a function.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    /// The class or namespace around it.
    pub scope: Option<String>,
    /// Only templates and Microsoft's compiler say what they return.
    pub ret: Option<CType>,
    pub params: Vec<CType>,
    pub variadic: bool,
    /// Whether it certainly has or lacks a `this`, as far as the symbol tells.
    pub is_method: Option<bool>,
}

impl Declaration {
    /// The prototype, with `this` when asked for.
    pub fn signature(&self, with_this: bool) -> FuncSig {
        let mut params: Vec<Param> = Vec::new();
        if with_this && let Some(scope) = &self.scope {
            params.push(Param {
                name: "this".into(),
                ty: CType::named(scope.clone()).pointer_to(),
            });
        }
        params.extend(self.params.iter().map(|ty| Param {
            name: String::new(),
            ty: ty.clone(),
        }));
        FuncSig {
            ret: self.ret.clone().unwrap_or(CType::Unstated),
            params,
            variadic: self.variadic,
            noreturn: false,
        }
    }
}

/// Positions outside of all brackets.
fn outside(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut depth = 0i32;
    let mut skip_to = 0;
    text.char_indices().filter_map(move |(at, c)| {
        if at < skip_to {
            return Some((at, c));
        }
        if text[at..].starts_with("operator") {
            let symbols = &text[at + 8..];
            let end = symbols
                .find(|c: char| !"<>=!-+*/%&|^~,()[]".contains(c))
                .unwrap_or(symbols.len());
            // The bracket before the parameters is not part of the name.
            let end = match symbols[..end].find('(') {
                Some(0) if symbols.starts_with("()") => 2,
                Some(at) => at,
                None => end,
            };
            skip_to = at + 8 + end;
            return Some((at, c));
        }
        match c {
            '<' | '(' | '[' | '{' => {
                depth += 1;
                (depth == 1).then_some((at, c))
            }
            '>' | ')' | ']' | '}' => {
                depth -= 1;
                (depth == 0).then_some((at, c))
            }
            _ => (depth == 0).then_some((at, c)),
        }
    })
}

fn split_arguments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, c) in outside(text) {
        if c == ',' {
            out.push(text[start..at].trim());
            start = at + 1;
        }
    }
    out.push(text[start..].trim());
    out.retain(|part| !part.is_empty() && *part != "void");
    out
}

/// Reads `Shelf::add(std::string const&, int) const`. The text comes from `shorten`.
pub fn parse_declaration(text: &str, model: DataModel) -> Option<Declaration> {
    let mut text = text.trim();
    if text.contains("{lambda") || text.contains("lambda'") || text.contains(" for ") {
        return None;
    }
    let mut is_method = None;
    for access in ["public: ", "protected: ", "private: "] {
        if let Some(rest) = text.strip_prefix(access) {
            text = rest;
            is_method = Some(true);
        }
    }
    for (word, has_this) in [("static ", false), ("virtual ", true)] {
        if let Some(rest) = text.strip_prefix(word) {
            text = rest;
            is_method = Some(has_this);
        }
    }
    let brackets: Vec<(usize, char)> = outside(text)
        .filter(|&(_, c)| matches!(c, '(' | ')'))
        .collect();
    // `(anonymous namespace)::f(int)` has two groups. The last one holds the parameters.
    let [.., (open, '('), (close, ')')] = brackets[..] else {
        return None;
    };
    let tail = &text[close + 1..];
    if tail.split_whitespace().any(|word| word == "const") {
        is_method = Some(true);
    }
    let head = text[..open].trim();
    let name_start = outside(head)
        .take_while(|&(at, _)| !head[at..].starts_with("operator"))
        .filter(|&(_, c)| c == ' ')
        .last()
        .map_or(0, |(at, _)| at + 1);
    let mut name = head[name_start..].trim().to_string();
    let mut ret = head[..name_start].trim();
    let conventions = [
        "__cdecl",
        "__thiscall",
        "__stdcall",
        "__fastcall",
        "__vectorcall",
    ];
    for convention in conventions {
        ret = ret.strip_suffix(convention).unwrap_or(ret).trim();
    }
    while name.starts_with(['*', '&']) {
        return None;
    }
    if name.is_empty() {
        return None;
    }
    let scope = outside(&name)
        .filter(|&(at, c)| c == ':' && name[at..].starts_with("::"))
        .take_while(|&(at, _)| !name[..at].contains("operator"))
        .last()
        .map(|(at, _)| name[..at].to_string());
    if let Some(scope) = &scope {
        let own = &name[scope.len() + 2..];
        let class = scope.split('<').next().unwrap_or(scope);
        let class = class.rsplit("::").next().unwrap_or(class);
        if own.starts_with('~') || own.split('<').next() == Some(class) {
            is_method = Some(true);
        }
        if own.starts_with("operator new") || own.starts_with("operator delete") {
            is_method = Some(false);
        }
    } else {
        is_method = Some(false);
    }
    let mut params = Vec::new();
    let mut variadic = false;
    for part in split_arguments(&text[open + 1..close]) {
        match part {
            "..." => variadic = true,
            part => params.push(parse_type(part, model)?),
        }
    }
    // Clones and other notes in brackets say nothing about the name.
    let note = outside(&name).find(|&(at, c)| c == '[' && name[..at].ends_with(' '));
    if let Some((at, _)) = note {
        name.truncate(at - 1);
    }
    Some(Declaration {
        name,
        scope,
        ret: (!ret.is_empty()).then(|| parse_type(ret, model)).flatten(),
        params,
        variadic,
        is_method,
    })
}

/// Reads a type the way demanglers print it, such as `char const* const&`.
pub fn parse_type(text: &str, model: DataModel) -> Option<CType> {
    let mut text = text.trim();
    let mut pointers = 0;
    loop {
        let before = text;
        for word in ["__ptr64", "__restrict", "const", "volatile"] {
            if let Some(rest) = text.strip_suffix(word)
                && rest.ends_with([' ', '*', '&', '>'])
            {
                text = rest.trim_end();
            }
        }
        for mark in ["&&", "&", "*"] {
            if let Some(rest) = text.strip_suffix(mark) {
                text = rest.trim_end();
                pointers += 1;
                break;
            }
        }
        for word in [
            "const ",
            "volatile ",
            "class ",
            "struct ",
            "enum ",
            "union ",
        ] {
            text = text.strip_prefix(word).unwrap_or(text).trim_start();
        }
        if text == before {
            break;
        }
    }
    let brackets: Vec<(usize, char)> = outside(text)
        .filter(|&(_, c)| matches!(c, '(' | ')' | '['))
        .collect();
    let base = match brackets[..] {
        // `int (*)(char)`, also behind a reference.
        [(a, '('), (b, ')'), (c, '('), (d, ')')] if d + 1 == text.len() => {
            if text[a..b].contains("::") {
                return None; // Pointers to members are more than an address.
            }
            pointers += text[a..b].matches(['*', '&']).count();
            let mut params = Vec::new();
            let mut variadic = false;
            for part in split_arguments(&text[c + 1..d]) {
                match part {
                    "..." => variadic = true,
                    part => params.push(Param {
                        name: String::new(),
                        ty: parse_type(part, model)?,
                    }),
                }
            }
            CType::Function(Box::new(FuncSig {
                ret: parse_type(&text[..a], model)?,
                params,
                variadic,
                noreturn: false,
            }))
        }
        // `char const (&) [6]` is where an array starts.
        [(a, '('), (b, ')'), (c, '['), ..] if b < c => {
            pointers += text[a..b].matches(['*', '&']).count();
            parse_type(&text[..a], model)?
        }
        [(a, '['), ..] if a > 0 => {
            pointers += 1;
            parse_type(&text[..a], model)?
        }
        [] => base_type(text, model)?,
        _ => return None,
    };
    Some((0..pointers).fold(base, |ty, _| ty.pointer_to()))
}

fn base_type(text: &str, model: DataModel) -> Option<CType> {
    let int = |size, signed| CType::Int { size, signed };
    Some(match text {
        "" => return None,
        "void" => CType::Void,
        "bool" => CType::Bool,
        "char" => CType::Char,
        "signed char" | "__int8" => int(1, true),
        "unsigned char" | "unsigned __int8" | "std::byte" => int(1, false),
        "short" => int(2, true),
        "unsigned short" => int(2, false),
        "int" => int(4, true),
        "unsigned int" | "unsigned" => int(4, false),
        "long" => int(model.long, true),
        "unsigned long" => int(model.long, false),
        "long long" | "__int64" => int(8, true),
        "unsigned long long" | "unsigned __int64" => int(8, false),
        "__int128" => int(16, true),
        "unsigned __int128" => int(16, false),
        "float" => CType::Float { size: 4 },
        "double" => CType::Float { size: 8 },
        "long double" => CType::Float {
            size: if model.wchar == 2 { 8 } else { 10 },
        },
        "wchar_t" => CType::WChar { size: model.wchar },
        "char8_t" => int(1, false),
        "char16_t" => CType::WChar { size: 2 },
        "char32_t" => CType::WChar { size: 4 },
        "decltype(nullptr)" | "std::nullptr_t" => CType::Void.pointer_to(),
        text if text.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '(') => {
            CType::named(text)
        }
        _ => return None,
    })
}

/// The template and its arguments: `std::map<int, char>` gives `std::map`, `[int, char]`.
pub fn template(name: &str) -> (&str, Vec<&str>) {
    match name.split_once('<') {
        Some((base, rest)) if rest.ends_with('>') => {
            (base, split_arguments(&rest[..rest.len() - 1]))
        }
        _ => (name, Vec::new()),
    }
}

/// Whether a class of the standard library travels in registers when passed by value.
fn is_plain(base: &str) -> bool {
    matches!(
        base,
        "std::string_view"
            | "std::wstring_view"
            | "std::span"
            | "std::initializer_list"
            | "std::chrono::duration"
            | "std::chrono::time_point"
            | "std::byte"
    )
}

/// The type a parameter really has: objects with a destructor are passed by address.
pub fn passed(ty: CType) -> Option<CType> {
    match &ty {
        CType::Named(name) => {
            let (base, _) = template(name);
            if !base.starts_with("std::") {
                return None; // It could be a number or an object of any size.
            }
            Some(if is_plain(base) { ty } else { ty.pointer_to() })
        }
        _ => Some(ty),
    }
}

/// What a class of the standard library looks like in memory, together with the types it needs.
pub fn layout(name: &str, runtime: Runtime, model: DataModel) -> Option<TypeLibrary> {
    use Runtime::{Libcxx, LibcxxAlternate, Libstdcxx, Msvc};
    let (base, arguments) = template(name);
    let base = base.strip_prefix("std::")?;
    let base = base.strip_prefix("pmr::").unwrap_or(base);
    // Elements that are functions or references cannot be declared as fields.
    let first = match arguments.first() {
        Some(t) if t.contains('(') => "void",
        Some(t) => t.trim_end_matches('&'),
        None => "void",
    };
    let second = arguments.get(1).copied().unwrap_or("void");
    let is_libcxx = matches!(runtime, Libcxx | LibcxxAlternate);
    let word = u64::from(model.pointer);
    let node = format!("{name}::node");
    let body = match base {
        "string" | "wstring" | "u8string" | "u16string" | "u32string" => {
            let (ty, size) = match base {
                "string" => ("char", 1),
                "wstring" => ("wchar_t", u64::from(model.wchar)),
                "u8string" => ("uint8_t", 1),
                "u16string" => ("char16_t", 2),
                _ => ("char32_t", 4),
            };
            let room = word * 3 / size - 1;
            let inside = 16 / size;
            match runtime {
                LibcxxAlternate => format!(
                    "union {name} {{ struct {name}::heap {{ {ty} *data; size_t size; size_t capacity; }} heap; \
                     struct {name}::local {{ {ty} data[{room}]; int8_t pad[{}]; int8_t size; }} local; }};",
                    size - 1
                )
                .replace("int8_t pad[0]; ", ""),
                Libcxx => format!(
                    "union {name} {{ struct {name}::heap {{ size_t capacity; size_t size; {ty} *data; }} heap; \
                     struct {name}::local {{ uint8_t size; {ty} data[{room}]; }} local; }};"
                ),
                Libstdcxx => format!(
                    "union {name}::buffer {{ {ty} local[{inside}]; size_t capacity; }}; \
                     struct {name} {{ {ty} *data; size_t size; union {name}::buffer buffer; }};"
                ),
                Msvc => format!(
                    "union {name}::buffer {{ {ty} local[{inside}]; {ty} *data; }}; \
                     struct {name} {{ union {name}::buffer buffer; size_t size; size_t capacity; }};"
                ),
            }
        }
        "string_view" | "wstring_view" => {
            let ty = if base == "string_view" {
                "char"
            } else {
                "wchar_t"
            };
            match runtime {
                Libstdcxx => format!("struct {name} {{ size_t size; {ty} *data; }};"),
                _ => format!("struct {name} {{ {ty} *data; size_t size; }};"),
            }
        }
        "vector" if first == "bool" => match is_libcxx {
            true => format!("struct {name} {{ size_t *words; size_t size; size_t capacity; }};"),
            false => return None,
        },
        "vector" => {
            format!("struct {name} {{ {first} *begin; {first} *end; {first} *capacity; }};")
        }
        "unique_ptr" if arguments.len() == 1 => {
            format!(
                "struct {name} {{ {} *pointer; }};",
                first.trim_end_matches("[]")
            )
        }
        "shared_ptr" | "weak_ptr" => format!(
            "struct std::shared_count {{ void **vtable; intptr_t owners; intptr_t observers; }}; \
             struct {name} {{ {first} *pointer; struct std::shared_count *count; }};"
        ),
        "optional" => format!("struct {name} {{ {first} value; bool has_value; }};"),
        "pair" => format!("struct {name} {{ {first} first; {second} second; }};"),
        "array" => format!(
            "struct {name} {{ {first} data[{}]; }};",
            second.parse::<u32>().ok()?
        ),
        "atomic" => format!("struct {name} {{ {first} value; }};"),
        "span" | "initializer_list" => match (base, runtime) {
            ("initializer_list", Msvc) => {
                format!("struct {name} {{ {first} *begin; {first} *end; }};")
            }
            _ => format!("struct {name} {{ {first} *data; size_t size; }};"),
        },
        "list" => match runtime {
            Msvc => format!(
                "struct {node} {{ struct {node} *next; struct {node} *previous; {first} value; }}; \
                 struct {name} {{ struct {node} *head; size_t size; }};"
            ),
            Libstdcxx => format!(
                "struct {node} {{ struct {node} *next; struct {node} *previous; {first} value; }}; \
                 struct {name} {{ struct {node} *first; struct {node} *last; size_t size; }};"
            ),
            _ => format!(
                "struct {node} {{ struct {node} *previous; struct {node} *next; {first} value; }}; \
                 struct {name} {{ struct {node} *last; struct {node} *first; size_t size; }};"
            ),
        },
        "map" | "multimap" | "set" | "multiset" => {
            let value = match base {
                "map" | "multimap" => format!("{first} key; {second} value;"),
                _ => format!("{first} key;"),
            };
            match runtime {
                Msvc => format!(
                    "struct {node} {{ struct {node} *left; struct {node} *parent; struct {node} *right; \
                     char is_black; char is_end; {value} }}; \
                     struct {name} {{ struct {node} *head; size_t size; }};"
                ),
                Libstdcxx => format!(
                    "struct {node} {{ int color; struct {node} *parent; struct {node} *left; \
                     struct {node} *right; {value} }}; \
                     struct {name} {{ size_t compare; size_t color; struct {node} *root; \
                     struct {node} *first; struct {node} *last; size_t size; }};"
                ),
                _ => format!(
                    "struct {node} {{ struct {node} *left; struct {node} *right; struct {node} *parent; \
                     bool is_black; {value} }}; \
                     struct {name} {{ struct {node} *first; struct {node} *root; size_t size; }};"
                ),
            }
        }
        "unordered_map" | "unordered_multimap" | "unordered_set" | "unordered_multiset"
            if runtime != Msvc =>
        {
            let value = match base {
                "unordered_map" | "unordered_multimap" => format!("{first} key; {second} value;"),
                _ => format!("{first} key;"),
            };
            let (before, after) = match is_libcxx {
                true => ("size_t hash;", ""),
                false => ("", "size_t next_resize; void *single_bucket;"),
            };
            format!(
                "struct {node} {{ struct {node} *next; {before} {value} }}; \
                 struct {name} {{ struct {node} **buckets; size_t bucket_count; struct {node} *first; \
                 size_t size; float max_load; {after} }};"
            )
        }
        "deque" if is_libcxx => format!(
            "struct {name} {{ {first} **blocks; {first} **first_block; {first} **last_block; \
             {first} **block_capacity; size_t start; size_t size; }};"
        ),
        "deque" if runtime == Libstdcxx => format!(
            "struct {name}::iterator {{ {first} *current; {first} *first; {first} *last; {first} **block; }}; \
             struct {name} {{ {first} **blocks; size_t block_count; struct {name}::iterator start; \
             struct {name}::iterator finish; }};"
        ),
        "stack" | "queue" => {
            let inner = format!("std::deque<{first}>");
            format!("struct {name} {{ {inner} items; }};")
        }
        "function" if runtime == Libstdcxx => {
            format!("struct {name} {{ void *storage[2]; void *manager; void *invoke; }};")
        }
        "function" if is_libcxx => {
            format!("struct {name} {{ void *storage[3]; void *callable; }};")
        }
        "thread" => format!("struct {name} {{ void *handle; }};"),
        "exception_ptr" => format!("struct {name} {{ void *object; }};"),
        "exception" => format!("struct {name} {{ void **vtable; }};"),
        "chrono::duration" => format!("struct {name} {{ {first} count; }};"),
        _ => return None,
    };
    let known = crate::libs::standard_library(false, model);
    parse_header(&body, model, &known).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctypes::TypeKind;

    #[test]
    fn shortens_what_the_standard_library_spells_out() {
        for (long, short) in [
            (
                "std::__1::basic_string<char, std::__1::char_traits<char>, std::__1::allocator<char> >::append",
                "std::string::append",
            ),
            (
                "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char> >::basic_string",
                "std::string::string",
            ),
            (
                "std::__1::map<std::__1::basic_string<char, std::__1::char_traits<char>, std::__1::allocator<char> >, int, std::__1::less<std::__1::basic_string<char, std::__1::char_traits<char>, std::__1::allocator<char> > >, std::__1::allocator<int> >::~map[abi:nqe220106]",
                "std::map<std::string, int>::~map",
            ),
            (
                "std::__1::vector<std::__1::unique_ptr<Shape, std::__1::default_delete<Shape> >, std::__1::allocator<int> >",
                "std::vector<std::unique_ptr<Shape>>",
            ),
            (
                "class std::basic_string<char,struct std::char_traits<char>,class std::allocator<char> >",
                "std::string",
            ),
            (
                "std::ostream& std::operator<< <char>(int)",
                "std::ostream& std::operator<< <char>(int)",
            ),
            (
                "Money::operator<(Money const&)",
                "Money::operator<(Money const&)",
            ),
            ("map<int, less<int> >::f", "map<int, less<int>>::f"),
            ("structure::classic", "structure::classic"),
            ("main", "main"),
        ] {
            assert_eq!(shorten(long), short);
        }
    }

    fn declared(text: &str) -> String {
        let declaration = parse_declaration(&shorten(text), DataModel::LP64).expect(text);
        let sig = declaration.signature(declaration.is_method == Some(true));
        sig.declare(&declaration.name)
    }

    #[test]
    fn symbols_declare_functions() {
        for (symbol, prototype) in [
            (
                "total(std::__1::vector<int, std::__1::allocator<int> > const&)",
                "auto total(std::vector<int> *)",
            ),
            (
                "Shelf::add(char const*, unsigned long) const",
                "auto Shelf::add(Shelf *this, char *, uint64_t)",
            ),
            ("Shelf::~Shelf()", "auto Shelf::~Shelf(Shelf *this)"),
            (
                "(anonymous namespace)::f(int, ...)",
                "auto (anonymous namespace)::f(int, ...)",
            ),
            (
                "void sort<int*, bool (*)(int, int)>(int*, int*, bool (*)(int, int))",
                "void sort<int*, bool (*)(int, int)>(int *, int *, bool (*)(int, int))",
            ),
            (
                "char const* find<char [4]>(char const (&) [4])",
                "char *find<char [4]>(char *)",
            ),
            (
                "Money::operator()(int) const",
                "auto Money::operator()(Money *this, int)",
            ),
            ("operator new(unsigned long)", "auto operator new(uint64_t)"),
            (
                "public: virtual int __thiscall Shape::sides(void)const ",
                "int Shape::sides(Shape *this)",
            ),
            (
                "public: static class Shape * __cdecl Shape::make(int)",
                "Shape *Shape::make(int)",
            ),
        ] {
            assert_eq!(declared(symbol), prototype);
        }
        assert!(parse_declaration("vtable for Shape", DataModel::LP64).is_none());
        assert!(parse_declaration("counter", DataModel::LP64).is_none());
    }

    #[test]
    fn containers_have_the_right_size() {
        let size = |name: &str, runtime| {
            let library = layout(name, runtime, DataModel::LP64).expect(name);
            match &library.types[name].kind {
                TypeKind::Struct { size, .. } | TypeKind::Union { size, .. } => *size,
                other => panic!("{other:?}"),
            }
        };
        for (runtime, string, map, list) in [
            (Runtime::LibcxxAlternate, 24, 24, 24),
            (Runtime::Libcxx, 24, 24, 24),
            (Runtime::Libstdcxx, 32, 48, 24),
            (Runtime::Msvc, 32, 16, 16),
        ] {
            assert_eq!(size("std::string", runtime), string);
            assert_eq!(size("std::wstring", runtime), string);
            assert_eq!(size("std::map<int, char const*>", runtime), map);
            assert_eq!(size("std::list<int>", runtime), list);
            assert_eq!(size("std::vector<std::vector<int>>", runtime), 24);
            assert_eq!(size("std::shared_ptr<Shape>", runtime), 16);
        }
        assert_eq!(size("std::unordered_map<int, int>", Runtime::Libcxx), 40);
        assert_eq!(size("std::unordered_map<int, int>", Runtime::Libstdcxx), 56);
        assert_eq!(size("std::deque<int>", Runtime::Libcxx), 48);
        assert_eq!(size("std::deque<int>", Runtime::Libstdcxx), 80);
    }
}
