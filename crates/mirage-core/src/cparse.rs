//! Parser for C declarations as found in headers.
//!
//! It understands structs, unions, enums, typedefs, variables and prototypes including function
//! pointers. Preprocessor lines, function bodies, attributes and calling conventions are skipped.

use std::collections::BTreeMap;

use crate::ctypes::{CType, DataModel, Field, FuncSig, Param, TypeKind, TypeLibrary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

/// Parses a header. `known` supplies types that the text may refer to without defining them.
pub fn parse_header(text: &str, model: DataModel, known: &TypeLibrary) -> Result<TypeLibrary> {
    let mut parser = Parser::new(text, model, known)?;
    while !parser.at_end() {
        parser.external_declaration()?;
    }
    Ok(parser.out)
}

/// Parses `int main(int argc, char **argv)`, with or without the trailing semicolon.
pub fn parse_signature(
    text: &str,
    model: DataModel,
    known: &TypeLibrary,
) -> Result<(String, FuncSig)> {
    let mut parser = Parser::new(text, model, known)?;
    let spec = parser.specifiers()?;
    let (name, ty) = parser.declarator(spec.ty)?;
    parser.skip_annotations();
    parser.eat(";");
    if !parser.at_end() {
        return Err(parser.error("unexpected text after the signature"));
    }
    match ty {
        CType::Function(mut sig) => {
            sig.noreturn = spec.noreturn;
            parser.check_known(&CType::Function(sig.clone()))?;
            Ok((name, *sig))
        }
        _ => Err(parser.error("this is not a function signature")),
    }
}

/// Parses a type name such as `struct node *` or `char[16]`.
pub fn parse_type(text: &str, model: DataModel, known: &TypeLibrary) -> Result<CType> {
    let mut parser = Parser::new(text, model, known)?;
    let spec = parser.specifiers()?;
    let (_, ty) = parser.declarator(spec.ty)?;
    if !parser.at_end() {
        return Err(parser.error("unexpected text after the type"));
    }
    parser.check_known(&ty)?;
    Ok(ty)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Number(i64),
    Text,
    Punct(&'static str),
    /// Fields start at multiples of this at most, from `#pragma pack` on.
    Pack(u64),
}

const PUNCT: [&str; 26] = [
    "...", "<<", ">>", "->", "&&", "||", "==", "!=", "(", ")", "{", "}", "[", "]", ";", ",", "*",
    ":", "=", "+", "-", "/", "&", "|", "~", "!",
];
const MORE_PUNCT: [&str; 7] = ["<", ">", "%", "^", "?", ".", "@"];

fn lex(text: &str) -> Result<Vec<(Tok, usize)>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut line = 1;
    let mut at = 0;
    let mut line_start = true;
    let mut packs = vec![u64::MAX];
    while at < bytes.len() {
        let c = bytes[at];
        if c == b'\n' {
            line += 1;
            at += 1;
            line_start = true;
        } else if c.is_ascii_whitespace() {
            at += 1;
        } else if c == b'#' && line_start {
            // Preprocessor directive, with backslash continuations.
            let directive = text[at..].lines().next().unwrap_or("");
            if let Some(pack) = packing(directive, &mut packs) {
                out.push((Tok::Pack(pack), line));
            }
            while at < bytes.len() && bytes[at] != b'\n' {
                if bytes[at] == b'\\' && bytes.get(at + 1) == Some(&b'\n') {
                    line += 1;
                    at += 1;
                }
                at += 1;
            }
        } else if text[at..].starts_with("//") {
            at += text[at..].find('\n').unwrap_or(text.len() - at);
        } else if text[at..].starts_with("/*") {
            let end = text[at + 2..].find("*/").ok_or(ParseError {
                line,
                message: "comment is never closed".into(),
            })?;
            line += text[at..at + 2 + end].matches('\n').count();
            at += end + 4;
        } else if c == b'"' || c == b'\'' {
            let start = at;
            at += 1;
            while at < bytes.len() && bytes[at] != c {
                at += if bytes[at] == b'\\' { 2 } else { 1 };
            }
            at = (at + 1).min(bytes.len());
            let inner = text.get(start + 1..at.saturating_sub(1)).unwrap_or("");
            out.push(match (c, inner.chars().next()) {
                (b'\'', Some(ch)) if inner.chars().count() == 1 => (Tok::Number(ch as i64), line),
                _ => (Tok::Text, line),
            });
            line_start = false;
        } else if c.is_ascii_digit() {
            let start = at;
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'.') {
                at += 1;
            }
            out.push((Tok::Number(number(&text[start..at])), line));
            line_start = false;
        } else if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 {
            let start = at;
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric()
                    || bytes[at] == b'_'
                    || bytes[at] == b'$'
                    || bytes[at] >= 0x80
                    // Namespaced names come from demangled symbols.
                    || (text[at..].starts_with("::")))
            {
                at += if text[at..].starts_with("::") { 2 } else { 1 };
            }
            // `std::vector<int>` is one name. So is `std::map<int, char>::node`.
            let mut name = text[start..at].to_string();
            if name.contains("::") && bytes.get(at) == Some(&b'<') {
                at = end_of_template(bytes, at);
                name = crate::cxx::shorten(&text[start..at]);
            }
            out.push((Tok::Ident(name), line));
            line_start = false;
        } else if let Some(p) = PUNCT
            .iter()
            .chain(&MORE_PUNCT)
            .find(|p| text[at..].starts_with(**p))
        {
            out.push((Tok::Punct(p), line));
            at += p.len();
            line_start = false;
        } else {
            return Err(ParseError {
                line,
                message: format!("unexpected character '{}'", c as char),
            });
        }
    }
    Ok(out)
}

/// What `#pragma pack(push, 1)` and its relatives set. The last of `packs` is what applies.
fn packing(directive: &str, packs: &mut Vec<u64>) -> Option<u64> {
    let words = directive.strip_prefix('#')?.trim_start();
    let words = words.strip_prefix("pragma")?.trim_start();
    let arguments = words.strip_prefix("pack")?.trim_start().strip_prefix('(')?;
    let arguments = arguments.split(')').next()?;
    let mut value = None;
    let mut is_pop = false;
    for argument in arguments.split(',').map(str::trim) {
        match argument {
            "push" => packs.push(*packs.last()?),
            "pop" => is_pop = true,
            _ => value = value.or(argument.parse().ok()),
        }
    }
    if is_pop && packs.len() > 1 {
        packs.pop();
    }
    let current = packs.last_mut()?;
    if arguments.trim().is_empty() {
        *current = u64::MAX;
    }
    if let Some(value) = value.filter(|&value| value > 0) {
        *current = value;
    }
    Some(*current)
}

/// Goes past the arguments that start here and past the members after them.
fn end_of_template(bytes: &[u8], mut at: usize) -> usize {
    let mut depth = 0usize;
    while at < bytes.len() {
        match bytes[at] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b';' | b'{' => break,
            c if depth == 0 && !c.is_ascii_alphanumeric() && c != b'_' && c != b':' => break,
            _ => {}
        }
        at += 1;
    }
    at
}

fn number(text: &str) -> i64 {
    let digits = text.trim_end_matches(['u', 'U', 'l', 'L']);
    let parsed = if let Some(hex) = digits.strip_prefix("0x").or(digits.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else if digits.len() > 1 && digits.starts_with('0') {
        u64::from_str_radix(&digits[1..], 8)
    } else {
        digits.parse()
    };
    parsed.unwrap_or(0) as i64
}

/// Declaration specifiers after parsing: the base type plus what matters about storage.
struct Spec {
    ty: CType,
    typedef: bool,
    noreturn: bool,
}

struct Parser<'a> {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    model: DataModel,
    known: &'a TypeLibrary,
    out: TypeLibrary,
    constants: BTreeMap<String, i64>,
    anonymous: usize,
    /// Tag of the type whose body is being read.
    outer: Option<String>,
    pack: u64,
}

/// Words that never affect layout or a signature.
fn is_ignored(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "volatile"
            | "static"
            | "inline"
            | "__inline"
            | "__inline__"
            | "__forceinline"
            | "extern"
            | "register"
            | "restrict"
            | "__restrict"
            | "__restrict__"
            | "auto"
            | "__extension__"
            | "__cdecl"
            | "__stdcall"
            | "__fastcall"
            | "__thiscall"
            | "__vectorcall"
            | "WINAPI"
            | "APIENTRY"
            | "CALLBACK"
            | "NTAPI"
            | "WINAPIV"
            | "WINBASEAPI"
            | "WINUSERAPI"
            | "_Nonnull"
            | "_Nullable"
            | "_Atomic"
            | "__unaligned"
            | "CONST"
            | "IN"
            | "OUT"
            | "OPTIONAL"
    ) || (word.starts_with('_') && word.ends_with('_') && word.len() > 3 && {
        // SAL annotations: `_In_`, `_Out_opt_`, `_Inout_updates_`.
        let inner = &word[1..word.len() - 1];
        [
            "In", "Out", "Inout", "Ret", "Outptr", "Reserved", "Frees", "Check",
        ]
        .iter()
        .any(|p| inner.starts_with(p))
    })
}

fn has_arguments(word: &str) -> bool {
    matches!(
        word,
        "__attribute__"
            | "__attribute"
            | "__declspec"
            | "__asm"
            | "__asm__"
            | "_Alignas"
            | "alignas"
    )
}

impl<'a> Parser<'a> {
    fn new(text: &str, model: DataModel, known: &'a TypeLibrary) -> Result<Self> {
        Ok(Self {
            toks: lex(text)?,
            pos: 0,
            model,
            known,
            out: TypeLibrary::default(),
            constants: BTreeMap::new(),
            anonymous: 0,
            outer: None,
            pack: u64::MAX,
        })
    }

    fn at_end(&self) -> bool {
        self.pos >= self.toks.len()
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(t, _)| t)
    }

    fn peek_ident(&self) -> Option<&str> {
        match self.peek() {
            Some(Tok::Ident(word)) => Some(word),
            _ => None,
        }
    }

    fn is(&self, punct: &str) -> bool {
        matches!(self.peek(), Some(Tok::Punct(p)) if *p == punct)
    }

    fn eat(&mut self, punct: &str) -> bool {
        let hit = self.is(punct);
        self.pos += usize::from(hit);
        hit
    }

    fn eat_pack(&mut self) -> bool {
        let Some(&Tok::Pack(pack)) = self.peek() else {
            return false;
        };
        self.pack = pack;
        self.pos += 1;
        true
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let hit = self.peek_ident() == Some(word);
        self.pos += usize::from(hit);
        hit
    }

    fn expect(&mut self, punct: &str) -> Result<()> {
        if self.eat(punct) {
            return Ok(());
        }
        Err(self.error(&format!("expected '{punct}'")))
    }

    fn ident(&mut self) -> Option<String> {
        let word = self.peek_ident()?.to_string();
        self.pos += 1;
        Some(word)
    }

    fn error(&self, message: &str) -> ParseError {
        let line = self
            .toks
            .get(self.pos)
            .or(self.toks.last())
            .map_or(1, |(_, line)| *line);
        let found = match self.peek() {
            Some(Tok::Ident(word)) => format!(" near '{word}'"),
            Some(Tok::Punct(p)) => format!(" near '{p}'"),
            Some(Tok::Number(n)) => format!(" near '{n}'"),
            Some(Tok::Text) => " near a string".into(),
            None => " at the end".into(),
            Some(Tok::Pack(_)) => " before #pragma pack".into(),
        };
        ParseError {
            line,
            message: format!("{message}{found}"),
        }
    }

    /// Skips a balanced group whose opening bracket is the current token.
    fn skip_group(&mut self) {
        let mut depth = 0usize;
        while let Some(tok) = self.peek() {
            match tok {
                Tok::Punct("(" | "{" | "[") => depth += 1,
                Tok::Punct(")" | "}" | "]") => depth = depth.saturating_sub(1),
                _ => {}
            }
            self.pos += 1;
            if depth == 0 {
                break;
            }
        }
    }

    /// Consumes qualifiers and attributes, reporting whether one of them was `noreturn`.
    fn skip_annotations(&mut self) -> bool {
        let mut noreturn = false;
        while let Some(word) = self.peek_ident() {
            if matches!(
                word,
                "_Noreturn" | "noreturn" | "__noreturn" | "DECLSPEC_NORETURN"
            ) {
                noreturn = true;
                self.pos += 1;
            } else if has_arguments(word) {
                self.pos += 1;
                let start = self.pos;
                if self.is("(") {
                    self.skip_group();
                }
                noreturn |= self.toks[start..self.pos].iter().any(
                    |(t, _)| matches!(t, Tok::Ident(w) if w == "noreturn" || w == "__noreturn__"),
                );
            } else if is_ignored(word) {
                self.pos += 1;
                // `_In_reads_(n)` carries an argument, a plain qualifier never does.
                if self.is("(")
                    && matches!(&self.toks[self.pos - 1].0, Tok::Ident(w) if w.ends_with('_') && !w.starts_with("__"))
                {
                    self.skip_group();
                }
            } else {
                break;
            }
        }
        noreturn
    }

    fn external_declaration(&mut self) -> Result<()> {
        if self.eat(";") || self.eat("}") || self.eat_pack() {
            return Ok(());
        }
        if self.peek_ident() == Some("extern")
            && matches!(self.toks.get(self.pos + 1), Some((Tok::Text, _)))
        {
            // extern "C" { ... }: the closing brace is swallowed above.
            self.pos += 2;
            self.eat("{");
            return Ok(());
        }
        if matches!(self.peek_ident(), Some("_Static_assert" | "static_assert")) {
            self.pos += 1;
            self.skip_group();
            return Ok(());
        }
        let spec = self.specifiers()?;
        if self.eat(";") {
            return Ok(());
        }
        loop {
            let (name, ty) = self.declarator(spec.ty.clone())?;
            let noreturn = self.skip_annotations() || spec.noreturn;
            if name.is_empty() {
                return Err(self.error("expected a name"));
            }
            if spec.typedef {
                self.out.insert(&name, TypeKind::Typedef(ty));
            } else if let CType::Function(mut sig) = ty {
                sig.noreturn = noreturn;
                self.out.functions.insert(name, *sig);
                if self.is("{") {
                    self.skip_group();
                    return Ok(());
                }
            }
            if self.eat("=") {
                while !self.at_end() && !self.is(";") && !self.is(",") {
                    if self.is("{") || self.is("(") {
                        self.skip_group();
                    } else {
                        self.pos += 1;
                    }
                }
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(";")
    }

    fn specifiers(&mut self) -> Result<Spec> {
        let mut typedef = false;
        let mut noreturn = false;
        let mut signed = None;
        let mut longs = 0u8;
        let mut base: Option<CType> = None;
        let mut short = false;
        let mut plain_int = false;
        loop {
            noreturn |= self.skip_annotations();
            let Some(word) = self.peek_ident() else { break };
            let started = base.is_some() || signed.is_some() || longs > 0 || short || plain_int;
            match word {
                "typedef" => typedef = true,
                "signed" | "__signed" | "__signed__" => signed = Some(true),
                "unsigned" => signed = Some(false),
                "long" => longs += 1,
                "short" => short = true,
                "int" => plain_int = true,
                "struct" | "union" | "class" | "enum" => {
                    let keyword = word.to_string();
                    self.pos += 1;
                    base = Some(self.tagged(&keyword)?);
                    continue;
                }
                word => match self.builtin(word) {
                    Some(ty) => base = Some(ty),
                    // An identifier after a complete type is the declared name.
                    None if started => break,
                    None => base = Some(CType::named(word)),
                },
            }
            self.pos += 1;
        }
        let int = |size, signed| CType::Int { size, signed };
        let is_signed = signed.unwrap_or(true);
        let ty = match base {
            Some(CType::Char) if signed.is_some() => int(1, is_signed),
            Some(CType::Float { size: 8 }) if longs > 0 => CType::Float {
                size: if self.model.wchar == 2 { 8 } else { 10 },
            },
            Some(CType::Int { size, .. }) if signed.is_some() => int(size, is_signed),
            Some(ty) => ty,
            None if short => int(2, is_signed),
            None if longs >= 2 => int(8, is_signed),
            None if longs == 1 => int(self.model.long, is_signed),
            None if plain_int || signed.is_some() => int(4, is_signed),
            None => return Err(self.error("expected a type")),
        };
        Ok(Spec {
            ty,
            typedef,
            noreturn,
        })
    }

    fn builtin(&self, word: &str) -> Option<CType> {
        let int = |size, signed| Some(CType::Int { size, signed });
        let pointer = self.model.pointer;
        match word {
            "void" => Some(CType::Void),
            "bool" | "_Bool" => Some(CType::Bool),
            "char" => Some(CType::Char),
            "float" => Some(CType::Float { size: 4 }),
            "double" => Some(CType::Float { size: 8 }),
            "wchar_t" | "__wchar_t" => Some(CType::WChar {
                size: self.model.wchar,
            }),
            "char16_t" => Some(CType::WChar { size: 2 }),
            "char32_t" => Some(CType::WChar { size: 4 }),
            "int8_t" | "__int8" => int(1, true),
            "int16_t" | "__int16" => int(2, true),
            "int32_t" | "__int32" => int(4, true),
            "int64_t" | "__int64" => int(8, true),
            "uint8_t" => int(1, false),
            "uint16_t" => int(2, false),
            "uint32_t" => int(4, false),
            "uint64_t" => int(8, false),
            "__int128" => int(16, true),
            "__SIZE_TYPE__" | "uintptr_t" => int(pointer, false),
            "__PTRDIFF_TYPE__" | "intptr_t" => int(pointer, true),
            "byte" => Some(CType::Unknown { size: 1 }),
            "word" => Some(CType::Unknown { size: 2 }),
            "dword" => Some(CType::Unknown { size: 4 }),
            "qword" => Some(CType::Unknown { size: 8 }),
            _ => None,
        }
        .filter(|_| !self.out.types.contains_key(word) && !self.known.types.contains_key(word))
    }

    /// After `struct`, `union` or `enum`.
    fn tagged(&mut self, keyword: &str) -> Result<CType> {
        self.skip_annotations();
        let tag = self.ident();
        self.skip_annotations();
        let mut underlying = None;
        if keyword == "enum" && self.eat(":") {
            underlying = match self.specifiers()?.ty {
                CType::Int { size, signed } => Some((size, signed)),
                _ => None,
            };
        }
        let defines = self.is("{");
        let name = match tag {
            Some(tag) => tag,
            None if defines => {
                self.anonymous += 1;
                self.typedef_name_after_body()
                    .unwrap_or_else(|| match &self.outer {
                        Some(outer) => format!("{outer}_{}", self.anonymous),
                        None => format!("anon_{keyword}_{}", self.anonymous),
                    })
            }
            None => return Err(self.error(&format!("expected a name after '{keyword}'"))),
        };
        if !defines {
            if !self.known.types.contains_key(&name) {
                self.out.insert(&name, TypeKind::Opaque);
            }
            return Ok(CType::Named(name));
        }
        self.expect("{")?;
        let kind = if keyword == "enum" {
            self.enum_body(underlying)?
        } else {
            // Registered first so that members can point to the type being defined.
            self.out.insert(&name, TypeKind::Opaque);
            let outer = self.outer.clone().unwrap_or_else(|| name.clone());
            let outer = self.outer.replace(outer);
            let body = self.record_body(keyword == "union");
            self.outer = outer;
            body?
        };
        self.out.insert(&name, kind);
        Ok(CType::Named(name))
    }

    /// `typedef struct { ... } point;` should produce `point`, not a synthetic tag.
    fn typedef_name_after_body(&self) -> Option<String> {
        let mut depth = 0usize;
        let mut at = self.pos;
        while let Some((tok, _)) = self.toks.get(at) {
            match tok {
                Tok::Punct("{") => depth += 1,
                Tok::Punct("}") => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            at += 1;
        }
        let typedef = self.toks[..self.pos]
            .iter()
            .rev()
            .take(4)
            .any(|(t, _)| matches!(t, Tok::Ident(w) if w == "typedef"));
        match (self.toks.get(at + 1), self.toks.get(at + 2)) {
            (Some((Tok::Ident(name), _)), Some((Tok::Punct(";" | ","), _))) if typedef => {
                Some(name.clone())
            }
            _ => None,
        }
    }

    fn enum_body(&mut self, underlying: Option<(u8, bool)>) -> Result<TypeKind> {
        let mut variants = Vec::new();
        let mut next = 0i64;
        while !self.eat("}") {
            let Some(name) = self.ident() else {
                return Err(self.error("expected an enum constant"));
            };
            if self.eat("=") {
                next = self.constant()?;
            }
            self.constants.insert(name.clone(), next);
            variants.push((name, next));
            next = next.wrapping_add(1);
            if !self.eat(",") {
                self.expect("}")?;
                break;
            }
        }
        let has_negative = variants.iter().any(|(_, v)| *v < 0);
        let (size, signed) = underlying.unwrap_or((4, has_negative));
        Ok(TypeKind::Enum {
            size,
            signed,
            variants,
        })
    }

    fn record_body(&mut self, union: bool) -> Result<TypeKind> {
        let mut fields: Vec<Field> = Vec::new();
        let mut end = 0u64;
        let mut align = 1u64;
        // Bits already used in the storage unit that starts at `unit.0`.
        let mut unit: Option<(u64, u64, u64)> = None;
        while !self.eat("}") {
            if self.at_end() {
                return Err(self.error("expected '}'"));
            }
            if self.eat(";") || self.eat_pack() {
                continue;
            }
            let spec = self.specifiers()?;
            loop {
                let (name, ty) = if self.is(";") || self.is(":") {
                    (String::new(), spec.ty.clone())
                } else {
                    self.declarator(spec.ty.clone())?
                };
                let bits = if self.eat(":") {
                    Some(self.constant()? as u32)
                } else {
                    None
                };
                self.skip_annotations();
                let Some((size, field_align)) = self.layout(&ty) else {
                    return Err(self.error(&format!("field '{name}' has an incomplete type")));
                };
                let field_align = field_align.min(self.pack);
                align = align.max(field_align);
                let offset = match (union, bits) {
                    (true, _) => 0,
                    (false, Some(0)) => {
                        unit = None;
                        end = end.next_multiple_of(field_align);
                        end
                    }
                    (false, Some(width)) => {
                        let width = u64::from(width);
                        match unit {
                            Some((start, used, unit_size))
                                if unit_size == size && used + width <= size * 8 =>
                            {
                                unit = Some((start, used + width, unit_size));
                                start
                            }
                            _ => {
                                let start = end.next_multiple_of(field_align);
                                unit = Some((start, width, size));
                                end = start + size;
                                start
                            }
                        }
                    }
                    (false, None) => {
                        unit = None;
                        let start = end.next_multiple_of(field_align);
                        end = start + size;
                        start
                    }
                };
                if union {
                    end = end.max(size);
                }
                if !name.is_empty() || bits.is_none() {
                    let name = if name.is_empty() {
                        format!("field_{offset:x}")
                    } else {
                        name
                    };
                    fields.push(Field {
                        name,
                        offset,
                        ty,
                        bits,
                    });
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(";")?;
        }
        let size = end.next_multiple_of(align);
        Ok(if union {
            TypeKind::Union { size, fields }
        } else {
            TypeKind::Struct { size, fields }
        })
    }

    fn layout(&self, ty: &CType) -> Option<(u64, u64)> {
        // Flexible array members take no space.
        if let CType::Array(element, 0) = ty {
            return self.layout(element).map(|(_, align)| (0, align));
        }
        TypeLibrary::layout_among(&[&self.out, self.known], ty, self.model)
    }

    fn check_known(&self, ty: &CType) -> Result<()> {
        match ty {
            CType::Named(name) => {
                let is_standard = name.starts_with("std::");
                if is_standard
                    || self.known.types.contains_key(name)
                    || self.out.types.contains_key(name)
                {
                    Ok(())
                } else {
                    Err(ParseError {
                        line: 1,
                        message: format!("unknown type '{name}'"),
                    })
                }
            }
            CType::Pointer(inner) | CType::Array(inner, _) => self.check_known(inner),
            CType::Function(sig) => {
                self.check_known(&sig.ret)?;
                sig.params.iter().try_for_each(|p| self.check_known(&p.ty))
            }
            _ => Ok(()),
        }
    }

    /// Parses pointers, a name and suffixes around `base`. The name is empty when abstract.
    fn declarator(&mut self, base: CType) -> Result<(String, CType)> {
        self.skip_annotations();
        if self.eat("*") || self.eat("&") || self.eat("^") {
            return self.declarator(base.pointer_to());
        }
        // `(` opens a nested declarator only when it is not a parameter list.
        let nested = self.is("(")
            && match self.toks.get(self.pos + 1).map(|(t, _)| t) {
                Some(Tok::Punct("*" | "^" | "&" | "(")) => true,
                Some(Tok::Ident(word)) => {
                    is_ignored(word)
                        && {
                            let mut at = self.pos + 1;
                            while matches!(&self.toks.get(at), Some((Tok::Ident(w), _)) if is_ignored(w))
                            {
                                at += 1;
                            }
                            matches!(self.toks.get(at), Some((Tok::Punct("*"), _)))
                        }
                }
                _ => false,
            };
        if nested {
            self.pos += 1;
            let inner_start = self.pos;
            self.pos -= 1;
            self.skip_group();
            let ty = self.suffixes(base)?;
            let after = self.pos;
            self.pos = inner_start;
            let result = self.declarator(ty)?;
            self.expect(")")?;
            self.pos = after;
            return Ok(result);
        }
        let name = self.ident().unwrap_or_default();
        self.skip_annotations();
        let ty = self.suffixes(base)?;
        Ok((name, ty))
    }

    fn suffixes(&mut self, base: CType) -> Result<CType> {
        if self.eat("[") {
            self.skip_annotations();
            let len = if self.is("]") { 0 } else { self.constant()? };
            self.expect("]")?;
            let element = self.suffixes(base)?;
            return Ok(CType::Array(Box::new(element), len.max(0) as u64));
        }
        if self.eat("(") {
            let (params, variadic) = self.params()?;
            let ret = self.suffixes(base)?;
            return Ok(CType::Function(Box::new(FuncSig {
                ret,
                params,
                variadic,
                noreturn: false,
            })));
        }
        Ok(base)
    }

    fn params(&mut self) -> Result<(Vec<Param>, bool)> {
        let mut params = Vec::new();
        if self.eat(")") {
            return Ok((params, false));
        }
        loop {
            if self.eat("...") {
                self.expect(")")?;
                return Ok((params, true));
            }
            let spec = self.specifiers()?;
            let (name, ty) = self.declarator(spec.ty)?;
            self.skip_annotations();
            // Arrays and functions decay when passed.
            let ty = match ty {
                CType::Array(element, _) => CType::Pointer(element),
                CType::Function(_) => ty.pointer_to(),
                other => other,
            };
            if ty != CType::Void {
                params.push(Param { name, ty });
            }
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        Ok((params, false))
    }

    fn constant(&mut self) -> Result<i64> {
        self.binary(0)
    }

    fn binary(&mut self, min: u8) -> Result<i64> {
        let mut left = self.unary()?;
        loop {
            let (op, level) = match self.peek() {
                Some(Tok::Punct("|")) => ("|", 1),
                Some(Tok::Punct("&")) => ("&", 2),
                Some(Tok::Punct("<<")) => ("<<", 3),
                Some(Tok::Punct(">>")) => (">>", 3),
                Some(Tok::Punct("+")) => ("+", 4),
                Some(Tok::Punct("-")) => ("-", 4),
                Some(Tok::Punct("*")) => ("*", 5),
                Some(Tok::Punct("/")) => ("/", 5),
                _ => return Ok(left),
            };
            if level <= min {
                return Ok(left);
            }
            self.pos += 1;
            let right = self.binary(level)?;
            left = match op {
                "|" => left | right,
                "&" => left & right,
                "<<" => left.wrapping_shl(right as u32),
                ">>" => left.wrapping_shr(right as u32),
                "+" => left.wrapping_add(right),
                "-" => left.wrapping_sub(right),
                "*" => left.wrapping_mul(right),
                _ => left.checked_div(right).unwrap_or(0),
            };
        }
    }

    fn unary(&mut self) -> Result<i64> {
        if self.eat("-") {
            return Ok(self.unary()?.wrapping_neg());
        }
        if self.eat("~") {
            return Ok(!self.unary()?);
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat_word("sizeof") {
            self.expect("(")?;
            let spec = self.specifiers()?;
            let (_, ty) = self.declarator(spec.ty)?;
            self.expect(")")?;
            return self
                .layout(&ty)
                .map(|(size, _)| size as i64)
                .ok_or_else(|| self.error("sizeof an incomplete type"));
        }
        if self.eat("(") {
            let value = self.constant()?;
            self.expect(")")?;
            return Ok(value);
        }
        match self.peek().cloned() {
            Some(Tok::Number(value)) => {
                self.pos += 1;
                Ok(value)
            }
            Some(Tok::Ident(name)) => {
                let value = self.constants.get(&name).copied().or_else(|| {
                    self.known.types.values().find_map(|def| match &def.kind {
                        TypeKind::Enum { variants, .. } => {
                            variants.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
                        }
                        _ => None,
                    })
                });
                let value = value.ok_or_else(|| self.error("expected a constant"))?;
                self.pos += 1;
                Ok(value)
            }
            _ => Err(self.error("expected a constant")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(text: &str) -> TypeLibrary {
        parse_header(text, DataModel::LP64, &TypeLibrary::default()).expect(text)
    }

    #[test]
    fn prototypes_round_trip_through_declare() {
        for text in [
            "int main(int argc, char **argv)",
            "void *memcpy(void *dst, void *src, uint64_t n)",
            "int printf(char *format, ...)",
            "void qsort(void *base, uint64_t n, uint64_t size, int (*cmp)(void *, void *))",
            "void (*signal(int sig, void (*handler)(int)))(int)",
            "double atof(char *text)",
            "void abort(void)",
        ] {
            let (name, sig) =
                parse_signature(text, DataModel::LP64, &TypeLibrary::default()).expect(text);
            assert_eq!(sig.declare(&name), text);
        }
    }

    #[test]
    fn multiword_integers_follow_the_data_model() {
        let unsigned_long =
            |model| parse_type("unsigned long int", model, &TypeLibrary::default()).unwrap();
        assert_eq!(
            unsigned_long(DataModel::LP64),
            CType::Int {
                size: 8,
                signed: false
            }
        );
        assert_eq!(
            unsigned_long(DataModel::LLP64),
            CType::Int {
                size: 4,
                signed: false
            }
        );
    }

    #[test]
    fn struct_layout_matches_the_abi() {
        let lib = header(
            "#define N 3\n\
             enum { WIDTH = 2 << 1 };\n\
             typedef struct node {\n\
               char tag; /* padding follows */\n\
               struct node *next;\n\
               short values[WIDTH + 1];\n\
               unsigned flags : 3, mode : 5;\n\
               union { int i; double d; } u;\n\
             } node_t;",
        );
        let TypeKind::Struct { size, fields } = &lib.types["node"].kind else {
            panic!("node is a struct");
        };
        let offsets: Vec<(&str, u64)> =
            fields.iter().map(|f| (f.name.as_str(), f.offset)).collect();
        assert_eq!(
            offsets,
            [
                ("tag", 0),
                ("next", 8),
                ("values", 16),
                ("flags", 28),
                ("mode", 28),
                ("u", 32)
            ]
        );
        assert_eq!(*size, 40);
        assert_eq!(
            lib.types["node_t"].kind,
            TypeKind::Typedef(CType::named("node"))
        );
    }

    #[test]
    fn anonymous_typedefs_take_the_typedef_name() {
        let lib = header("typedef struct { int x, y; } point; typedef enum { A, B = 5, C } kind;");
        assert!(matches!(
            lib.types["point"].kind,
            TypeKind::Struct { size: 8, .. }
        ));
        let TypeKind::Enum { variants, .. } = &lib.types["kind"].kind else {
            panic!("kind is an enum");
        };
        assert_eq!(variants[2], ("C".to_string(), 6));
    }

    #[test]
    fn real_header_noise_is_skipped() {
        let lib = header(
            "extern \"C\" {\n\
             __declspec(dllimport) int __stdcall MessageBoxA(_In_opt_ void *w, const char *t);\n\
             static inline int twice(int x) { return x * 2; }\n\
             void die(const char *fmt, ...) __attribute__((noreturn, format(printf, 1, 2)));\n\
             extern int table[4], other;\n\
             }",
        );
        assert_eq!(lib.functions["MessageBoxA"].params.len(), 2);
        assert_eq!(lib.functions["twice"].params.len(), 1);
        assert!(lib.functions["die"].noreturn && lib.functions["die"].variadic);
    }

    #[test]
    fn errors_name_the_line_and_unknown_types() {
        let err = parse_header(
            "int ok;\nstruct {",
            DataModel::LP64,
            &TypeLibrary::default(),
        );
        assert_eq!(err.unwrap_err().line, 2);
        let err = parse_signature("int f(widget *w)", DataModel::LP64, &TypeLibrary::default());
        assert_eq!(err.unwrap_err().message, "unknown type 'widget'");
        assert!(parse_type("int; int", DataModel::LP64, &TypeLibrary::default()).is_err());
    }
}
