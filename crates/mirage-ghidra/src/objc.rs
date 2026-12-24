//! What Objective-C programs say about themselves: classes, their methods and variables, and the
//! messages that are sent. The runtime needs all of it, so it is there even without symbols.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use mirage_core::catalog::Catalog;
use mirage_core::{Address, CType, Field, FuncSig, Param, TypeKind, TypeLibrary};

use crate::image::Image;

/// Classes of other libraries get addresses that nothing else can have.
const CLASSES: Address = 0x7e00_0000;

/// Prefix of the names of class objects.
pub const CLASS: &str = "OBJC_CLASS_$_";

/// Prefix of functions that send one message each.
const STUB: &str = "objc_msgSend$";

/// The same for messages to one class, whose name follows the selector.
const CLASS_STUB: &str = "objc_msgSendClass$";

/// A variable of a class.
#[derive(Clone, Debug, PartialEq)]
struct Variable {
    name: String,
    encoding: String,
    offset: u64,
    size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Class {
    parent: Option<String>,
    size: u64,
    variables: Vec<Variable>,
}

/// A method and where its code is.
#[derive(Clone, Debug, PartialEq)]
pub struct Method {
    pub address: Address,
    pub class: String,
    pub selector: String,
    pub is_static: bool,
    encoding: String,
}

impl Method {
    pub fn name(&self) -> String {
        name(&self.class, &self.selector, self.is_static)
    }
}

fn name(class: &str, selector: &str, is_static: bool) -> String {
    let sign = if is_static { '+' } else { '-' };
    format!("{sign}[{class} {selector}]")
}

/// Everything about the classes of one program.
#[derive(Debug, Default)]
pub struct Metadata {
    classes: BTreeMap<String, Class>,
    pub methods: BTreeMap<Address, Method>,
    /// Address of each method by name.
    by_name: HashMap<String, Address>,
    /// The type of each property, by class and name.
    properties: HashMap<(String, String), String>,
    /// Methods that protocols describe with all their types.
    described: HashMap<String, String>,
    /// Class objects.
    objects: BTreeMap<Address, String>,
    /// Places that hold a selector or class for good.
    pub fixed: BTreeSet<Address>,
    /// The text of each selector.
    pub selectors: BTreeMap<Address, String>,
    /// Functions that send one particular message, by selector, some of them to one class.
    pub stubs: BTreeMap<Address, (String, Option<String>)>,
    /// Constant string objects.
    pub texts: BTreeMap<Address, String>,
    /// Other constant objects, as they are written, and their size.
    pub literals: BTreeMap<Address, (String, u64)>,
    signatures: HashMap<Address, FuncSig>,
}

struct Reader<'a> {
    image: &'a Image,
    word: u64,
    out: Metadata,
}

/// Reads the metadata, and settles which class each reference to another library means.
pub fn read(image: &mut Image) -> Metadata {
    if !image.is_macho() || image.info.big_endian || image.flat.is_some() {
        return Metadata::default();
    }
    let mut objects = BTreeMap::new();
    let mut known: HashMap<String, Address> = HashMap::new();
    let mut slots = Vec::new();
    for (&slot, bound) in &image.bound {
        let Some(class) = bound.symbol.strip_prefix("_OBJC_CLASS_$_") else {
            continue;
        };
        let next = CLASSES + known.len() as u64 * 64;
        let object = *known.entry(class.to_string()).or_insert(next);
        objects.insert(object, class.to_string());
        slots.push((slot, object));
    }
    let fixed = slots.iter().map(|(slot, _)| *slot).collect();
    image.pointers.extend(slots);
    image.pointers.sort_unstable();
    image.pointers.dedup_by_key(|(slot, _)| *slot);
    let mut reader = Reader {
        image,
        word: image.pointer_size() as u64,
        out: Metadata {
            objects,
            fixed,
            ..Metadata::default()
        },
    };
    reader.read();
    reader.out
}

/// The most entries that a list can have before it must be something else.
const MOST: u64 = 1 << 16;

impl Reader<'_> {
    fn sections(&self, name: &str) -> Vec<(Address, u64)> {
        let sections = self.image.info.sections.iter();
        let matching = sections.filter(|section| section.name.contains(name));
        matching.map(|s| (s.address, s.size)).collect()
    }

    fn slots(&self, name: &str) -> Vec<Address> {
        let sections = self.sections(name).into_iter();
        let word = self.word as usize;
        sections
            .flat_map(|(start, size)| (start..start + size).step_by(word))
            .collect()
    }

    fn pointer(&self, at: Address) -> Option<Address> {
        self.image.pointer_at(at).filter(|&to| to != 0)
    }

    fn half(&self, at: Address) -> Option<u64> {
        self.image.number(at, 4)
    }

    fn text(&self, at: Address) -> Option<String> {
        let bytes = self.image.slice(at);
        let end = bytes.iter().take(4096).position(|&b| b == 0)?;
        String::from_utf8(bytes[..end].to_vec()).ok()
    }

    fn text_through(&self, slot: Address) -> Option<String> {
        self.text(self.pointer(slot)?)
    }

    fn read(&mut self) {
        for slot in self.slots("__objc_selrefs") {
            if let Some(at) = self.pointer(slot)
                && let Some(text) = self.text(at)
            {
                self.out.selectors.insert(at, text);
                self.out.fixed.insert(slot);
            }
        }
        for name in ["__objc_classrefs", "__objc_superrefs"] {
            self.out.fixed.extend(self.slots(name));
        }
        for (start, size) in self.sections("__cfstring") {
            for at in (start..start + size).step_by(4 * self.word as usize) {
                if let Some(text) = self.constant_string(at) {
                    self.out.texts.insert(at, text);
                }
            }
        }
        for (name, size) in [
            ("__objc_intobj", 24),
            ("__objc_doubleobj", 16),
            ("__objc_floatobj", 16),
            ("__objc_arrayobj", 24),
            ("__objc_dictobj", 40),
        ] {
            for (start, length) in self.sections(name) {
                for at in (start..start + length).step_by(size as usize) {
                    if let Some(text) = self.literal(at, 0) {
                        // It starts with its class, but what matters is the object.
                        self.out.fixed.remove(&at);
                        self.out.literals.insert(at, (text, size));
                    }
                }
            }
        }
        let classes = self.slots("__objc_classlist");
        let classes: Vec<Address> = classes.iter().filter_map(|&at| self.pointer(at)).collect();
        for &class in &classes {
            // The runtime keeps flags in the lowest bits.
            let data = self.pointer(class + 4 * self.word).map(|data| data & !7);
            if let Some(data) = data
                && let Some(name) = self.text_through(data + self.name_offset())
            {
                self.out.objects.insert(class, name);
            }
        }
        self.read_stubs();
        for class in classes {
            self.read_class(class);
        }
        for slot in self.slots("__objc_catlist") {
            self.read_category(slot);
        }
        for slot in self.slots("__objc_protolist") {
            self.read_protocol(slot);
        }
        let named = self.out.methods.values().map(|m| (m.name(), m.address));
        self.out.by_name = named.collect();
    }

    /// How to write the constant object at an address: `@3`, `@[@"a", @1.5]`.
    fn literal(&self, at: Address, depth: usize) -> Option<String> {
        if let Some(text) = self.out.texts.get(&at) {
            let text: String = text.chars().flat_map(char::escape_default).collect();
            return Some(format!("@\"{}\"", text.replace("\\'", "'")));
        }
        let sections = self.image.info.sections.iter();
        let mut holder = sections.filter(|s| (s.address..s.address + s.size).contains(&at));
        let section = holder.next()?.name.rsplit(',').next()?.to_string();
        let number = |at| self.image.number(at, 8);
        let list = |at: Address, count: u64| -> Option<Vec<String>> {
            let objects = (0..count.min(64)).map(|n| self.pointer(at + n * 8));
            objects
                .map(|object| self.literal(object?, depth + 1))
                .collect()
        };
        if depth > 4 {
            return None;
        }
        Some(match section.trim_start_matches('_') {
            "objc_intobj" => {
                let value = number(at + 16)?;
                match self.text_through(at + 8)?.as_str() {
                    "Q" | "L" | "I" => format!("@{value}"),
                    _ => format!("@{}", value as i64),
                }
            }
            "objc_doubleobj" => format!("@{:?}", f64::from_bits(number(at + 8)?)),
            "objc_floatobj" => format!("@{:?}f", f32::from_bits(self.half(at + 8)? as u32)),
            "objc_arrayobj" => {
                let objects = list(self.pointer(at + 16)?, number(at + 8)?)?;
                format!("@[{}]", objects.join(", "))
            }
            "objc_dictobj" => {
                let count = number(at + 16)?;
                let keys = list(self.pointer(at + 24)?, count)?;
                let values = list(self.pointer(at + 32)?, count)?;
                let pairs = keys.iter().zip(&values);
                let pairs: Vec<String> = pairs.map(|(k, v)| format!("{k}: {v}")).collect();
                format!("@{{{}}}", pairs.join(", "))
            }
            _ => return None,
        })
    }

    fn constant_string(&self, at: Address) -> Option<String> {
        let start = self.pointer(at + 2 * self.word)?;
        let length = self
            .image
            .number(at + 3 * self.word, self.word as usize)
            .filter(|&length| length < 1 << 20)? as usize;
        let bytes = self.image.slice(start);
        // The flags say whether the characters are bytes or UTF-16.
        if self.half(at + self.word)? & 0x10 != 0 {
            let units = bytes.get(..length * 2)?.as_chunks::<2>();
            let units: Vec<u16> = units.0.iter().map(|&b| u16::from_le_bytes(b)).collect();
            return Some(String::from_utf16_lossy(&units));
        }
        Some(String::from_utf8_lossy(bytes.get(..length)?).into_owned())
    }

    /// Each of these loads one selector, and maybe a class, and continues in the runtime.
    fn read_stubs(&mut self) {
        for (start, size) in self.sections("__objc_stubs") {
            for at in (start..start + size).step_by(4) {
                if let Some(selector) = self.loaded(at, 1).and_then(|slot| self.text_through(slot))
                {
                    self.out.stubs.insert(at, (selector, None));
                }
            }
        }
        for (start, size) in self.sections("__objc_clsstubs") {
            for at in (start..start + size).step_by(4) {
                // Classes of the program itself need no load.
                let class = self.loaded(at, 0).and_then(|slot| self.class_at(slot));
                let own = || self.out.objects.get(&self.computed(at, 0)?).cloned();
                let class = class.or_else(own);
                let selector = self
                    .loaded(at + 8, 1)
                    .and_then(|slot| self.text_through(slot));
                if let (Some(class), Some(selector)) = (class, selector) {
                    self.out.stubs.insert(at, (selector, Some(class)));
                }
            }
        }
    }

    /// The place that `adrp xN, page; ldr xN, [xN, #offset]` reads.
    fn loaded(&self, at: Address, register: u64) -> Option<Address> {
        let load = self.half(at + 4)?;
        let is_load = load & 0xffc0_03ff == 0xf940_0000 | register << 5 | register;
        let page = self.page(at, register)?;
        is_load.then(|| page + ((load >> 10) & 0xfff) * 8)
    }

    /// The address that `adrp xN, page; add xN, xN, #offset` makes.
    fn computed(&self, at: Address, register: u64) -> Option<Address> {
        let add = self.half(at + 4)?;
        let is_add = add & 0xffc0_03ff == 0x9100_0000 | register << 5 | register;
        let page = self.page(at, register)?;
        is_add.then(|| page + ((add >> 10) & 0xfff))
    }

    fn page(&self, at: Address, register: u64) -> Option<Address> {
        let page = self.half(at)?;
        if page & 0x9f00_001f != 0x9000_0000 | register {
            return None;
        }
        let high = (page >> 5) & 0x7_ffff;
        let pages = (high << 2 | (page >> 29) & 3) as i64;
        let pages = pages << 43 >> 43;
        Some((at & !0xfff).wrapping_add_signed(pages << 12))
    }

    /// Where the description of a class has its name: after three numbers and a layout.
    fn name_offset(&self) -> u64 {
        if self.word == 8 { 24 } else { 16 }
    }

    fn read_class(&mut self, class: Address) -> Option<()> {
        let word = self.word;
        let name = self.out.objects.get(&class)?.clone();
        let data = self.pointer(class + 4 * word)? & !7;
        let parent = self.class_at(class + word);
        let lists = data + self.name_offset() + word;
        self.read_methods(self.pointer(lists), &name, false);
        self.read_properties(self.pointer(lists + 4 * word), &name);
        let variables = self.read_variables(self.pointer(lists + 2 * word));
        let size = self.half(data + 8).unwrap_or(0);
        if let Some(meta) = self.pointer(class)
            && let Some(data) = self.pointer(meta + 4 * word).map(|data| data & !7)
        {
            self.read_methods(self.pointer(data + self.name_offset() + word), &name, true);
        }
        let class = Class {
            parent,
            size,
            variables,
        };
        self.out.classes.insert(name, class);
        Some(())
    }

    fn class_at(&self, slot: Address) -> Option<String> {
        self.out.objects.get(&self.pointer(slot)?).cloned()
    }

    fn read_category(&mut self, slot: Address) -> Option<()> {
        let word = self.word;
        let category = self.pointer(slot)?;
        let class = self.class_at(category + word)?;
        self.read_methods(self.pointer(category + 2 * word), &class, false);
        self.read_methods(self.pointer(category + 3 * word), &class, true);
        self.read_properties(self.pointer(category + 5 * word), &class);
        Some(())
    }

    fn read_protocol(&mut self, slot: Address) -> Option<()> {
        let word = self.word;
        let protocol = self.pointer(slot)?;
        // Four lists of methods, whose types follow each other in one more list.
        let types = self.pointer(protocol + 8 * word + 8)?;
        let mut n = 0;
        for list in 0..4 {
            for (selector, _, _) in self.list(self.pointer(protocol + (3 + list) * word)) {
                if let Some(encoding) = self.text_through(types + n * word) {
                    self.out.described.insert(selector, encoding);
                }
                n += 1;
            }
        }
        Some(())
    }

    /// Selector, encoded types and code of each method in a list.
    fn list(&self, list: Option<Address>) -> Vec<(String, String, Option<Address>)> {
        let Some(list) = list else {
            return Vec::new();
        };
        let (Some(flags), Some(count)) = (self.half(list), self.half(list + 4)) else {
            return Vec::new();
        };
        let is_small = flags & 0x8000_0000 != 0;
        let stride = flags & 0xfffc;
        if count > MOST || stride < 3 * 4 {
            return Vec::new();
        }
        let relative = |at: Address| {
            let distance = self.half(at)? as u32 as i32;
            (distance != 0).then(|| at.wrapping_add_signed(distance.into()))
        };
        let entries = (0..count).map(|n| list + 8 + n * stride);
        let read = |at: Address| match is_small {
            true => {
                let name = relative(at)?;
                // Shared caches point at the name itself.
                let name = match flags & 0x4000_0000 {
                    0 => self.text_through(name),
                    _ => self.text(name),
                };
                let types = relative(at + 4).and_then(|at| self.text(at));
                Some((name?, types.unwrap_or_default(), relative(at + 8)))
            }
            false => {
                let types = self.text_through(at + self.word);
                let code = self.pointer(at + 2 * self.word);
                Some((self.text_through(at)?, types.unwrap_or_default(), code))
            }
        };
        entries.filter_map(read).collect()
    }

    fn read_methods(&mut self, list: Option<Address>, class: &str, is_static: bool) {
        for (selector, encoding, code) in self.list(list) {
            let Some(address) = code.filter(|&code| self.image.is_code(code)) else {
                continue;
            };
            self.out.methods.entry(address).or_insert(Method {
                address,
                class: class.to_string(),
                selector,
                is_static,
                encoding,
            });
        }
    }

    fn read_properties(&mut self, list: Option<Address>, class: &str) -> Option<()> {
        let list = list?;
        let (stride, count) = (self.half(list)?, self.half(list + 4)?);
        for n in 0..count.min(MOST) {
            let at = list + 8 + n * stride;
            let (Some(name), Some(attributes)) =
                (self.text_through(at), self.text_through(at + self.word))
            else {
                continue;
            };
            // `T@"NSString",C,N,GisDone,V_title`
            let Some(ty) = attributes.strip_prefix('T') else {
                continue;
            };
            let mut getter = name.clone();
            let mut setter = format!("set{}:", capitalized(&name));
            for part in split_attributes(ty) {
                match part.as_bytes().first() {
                    Some(b'G') => getter = part[1..].to_string(),
                    Some(b'S') => setter = part[1..].to_string(),
                    _ => {}
                }
            }
            let ty = split_attributes(ty).first().copied().unwrap_or_default();
            for selector in [getter, setter] {
                let key = (class.to_string(), selector);
                self.out.properties.insert(key, ty.to_string());
            }
        }
        Some(())
    }

    fn read_variables(&mut self, list: Option<Address>) -> Vec<Variable> {
        let word = self.word;
        let mut out = Vec::new();
        let Some(list) = list else {
            return out;
        };
        let (stride, count) = (self.half(list), self.half(list + 4));
        for n in 0..count.unwrap_or(0).min(MOST) {
            let at = list + 8 + n * stride.unwrap_or(4 * word);
            let Some(place) = self.pointer(at) else {
                continue;
            };
            let (Some(name), Some(encoding), Some(offset), Some(size)) = (
                self.text_through(at + word),
                self.text_through(at + 2 * word),
                self.half(place),
                self.half(at + 3 * word + 4),
            ) else {
                continue;
            };
            self.out.fixed.insert(place);
            out.push(Variable {
                name,
                encoding,
                offset,
                size,
            });
        }
        out.sort_by_key(|variable| variable.offset);
        out
    }
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).collect()
}

fn lowercased(name: &str) -> String {
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_ascii_lowercase());
    first.into_iter().chain(chars).collect()
}

/// Commas separate attributes, except in names and structures.
fn split_attributes(text: &str) -> Vec<&str> {
    let mut depth = 0i32;
    let mut quoted = false;
    let mut out = Vec::new();
    let mut start = 0;
    for (n, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '{' | '(' | '[' if !quoted => depth += 1,
            '}' | ')' | ']' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(&text[start..n]);
                start = n + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// Reads types as the compiler encodes them.
struct Encoding<'a> {
    rest: &'a str,
    image: &'a Image,
    catalog: Catalog,
    library: &'a mut TypeLibrary,
}

fn int(size: u8, signed: bool) -> CType {
    CType::Int { size, signed }
}

fn is_id(ty: &CType) -> bool {
    *ty == CType::named("id")
}

impl Encoding<'_> {
    fn take(&mut self, c: char) -> bool {
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn until(&mut self, end: impl Fn(char) -> bool) -> &str {
        let at = self.rest.find(end).unwrap_or(self.rest.len());
        let (text, rest) = self.rest.split_at(at);
        self.rest = rest;
        text
    }

    fn number(&mut self) -> u64 {
        self.until(|c| !c.is_ascii_digit()).parse().unwrap_or(0)
    }

    fn quoted(&mut self) -> Option<String> {
        self.take('"').then(|| {
            let text = self.until(|c| c == '"').to_string();
            self.take('"');
            text
        })
    }

    fn mention(&mut self, name: &str) -> CType {
        let is_known = self.library.types.contains_key(name);
        if !is_known && !self.catalog.define(name, self.library) {
            self.library.insert(name, TypeKind::Opaque);
        }
        CType::named(name)
    }

    fn next(&mut self) -> Option<CType> {
        let long = self.image.data_model().long;
        loop {
            let c = self.rest.chars().next()?;
            self.rest = &self.rest[c.len_utf8()..];
            return Some(match c {
                'r' | 'n' | 'N' | 'o' | 'O' | 'R' | 'V' | 'A' | 'j' => continue,
                'c' | 'B' => self.mention("BOOL"),
                'C' => int(1, false),
                's' => int(2, true),
                'S' => int(2, false),
                'i' => int(4, true),
                'I' => int(4, false),
                'l' => int(4.min(long), true),
                'L' => int(4.min(long), false),
                'q' => int(8, true),
                'Q' => int(8, false),
                't' => int(16, true),
                'T' => int(16, false),
                'f' => CType::Float { size: 4 },
                'd' | 'D' => CType::Float { size: 8 },
                'v' => CType::Void,
                '*' => CType::Char.pointer_to(),
                '#' => self.mention("Class"),
                ':' => self.mention("SEL"),
                '@' if self.take('?') => {
                    if self.take('<') {
                        self.skip_signature();
                    }
                    self.mention("Block_layout").pointer_to()
                }
                '@' => {
                    let named = self.quoted().unwrap_or_default();
                    // Protocols follow in angle brackets.
                    match named.split('<').next().unwrap_or_default() {
                        "" => self.mention("id"),
                        class => self.mention(class).pointer_to(),
                    }
                }
                '^' => match self.next()? {
                    CType::Unknown { size: 0 } => CType::Void.pointer_to(),
                    ty => ty.pointer_to(),
                },
                '[' => {
                    let count = self.number();
                    let element = self.next()?;
                    self.take(']');
                    CType::Array(Box::new(element), count)
                }
                'b' => {
                    let bits = self.number();
                    CType::Unknown {
                        size: bits.div_ceil(8),
                    }
                }
                '{' => self.aggregate('}')?,
                '(' => self.aggregate(')')?,
                '?' => CType::Unknown { size: 0 },
                _ => return None,
            });
        }
    }

    /// The types of a block's own parameters.
    fn skip_signature(&mut self) {
        let mut depth = 1;
        while depth > 0 && !self.rest.is_empty() {
            match self.until(|c| c == '<' || c == '>') {
                _ if self.take('<') => depth += 1,
                _ if self.take('>') => depth -= 1,
                _ => return,
            }
        }
    }

    fn aggregate(&mut self, end: char) -> Option<CType> {
        let name = self.until(|c| c == '=' || c == end).to_string();
        let mut fields = Vec::new();
        if self.take('=') {
            while !self.rest.is_empty() && !self.rest.starts_with(end) {
                let name = self.quoted();
                fields.push((name, self.next()?));
            }
        }
        self.take(end);
        let model = self.image.data_model();
        let mut size = 0u64;
        let mut align = 1;
        let mut placed = Vec::new();
        for (n, (name, ty)) in fields.into_iter().enumerate() {
            let (of, to) = self.library.layout(&ty, model)?;
            let offset = if end == ')' {
                0
            } else {
                size.next_multiple_of(to.max(1))
            };
            size = size.max(offset + of);
            align = align.max(to);
            placed.push(Field {
                bits: None,
                name: name.unwrap_or_else(|| format!("field_{n}")),
                offset,
                ty,
            });
        }
        let size = size.next_multiple_of(align);
        let is_plain = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        if name.is_empty() || !is_plain {
            return Some(CType::Unknown { size });
        }
        let ty = self.mention(&name);
        let is_open = self
            .library
            .types
            .get(&name)
            .is_none_or(|def| def.is_open());
        if is_open && size > 0 {
            let kind = match end {
                ')' => TypeKind::Union {
                    size,
                    fields: placed,
                },
                _ => TypeKind::Struct {
                    size,
                    fields: placed,
                },
            };
            self.library.insert(&name, kind);
        }
        Some(ty)
    }
}

/// Names for the arguments of a message: `initWithFrame:style:` takes a frame and a style.
pub fn stub_name(selector: &str, class: Option<&str>) -> String {
    match class {
        Some(class) => format!("{CLASS_STUB}{selector}$_{CLASS}{class}"),
        None => format!("{STUB}{selector}"),
    }
}

/// The selector and class of a function that sends one message.
pub fn stub(name: &str) -> Option<(&str, Option<&str>)> {
    if let Some(name) = name.strip_prefix(CLASS_STUB) {
        let (selector, class) = name.split_once("$_")?;
        return Some((selector, Some(class.strip_prefix(CLASS)?)));
    }
    Some((name.strip_prefix(STUB)?, None))
}

pub fn argument_names(selector: &str) -> Vec<String> {
    const TAKEN: [&str; 12] = [
        "int", "char", "default", "for", "if", "switch", "return", "register", "static", "struct",
        "union", "double",
    ];
    let mut out: Vec<String> = Vec::new();
    if !selector.contains(':') {
        return out;
    }
    for part in selector.split_terminator(':') {
        let start = part
            .char_indices()
            .rev()
            .find(|(n, c)| c.is_ascii_uppercase() && !part[..*n].ends_with(char::is_uppercase))
            .map_or(0, |(n, _)| n);
        let word = &part[start..];
        let mut name = match word.chars().nth(1) {
            // `loadURL:` takes a `url`.
            Some(c) if c.is_ascii_uppercase() => word.to_ascii_lowercase(),
            _ => lowercased(word),
        };
        if name.is_empty() {
            name = "value".into();
        }
        if TAKEN.contains(&name.as_str()) {
            name.push_str("Value");
        }
        let same = out
            .iter()
            .filter(|other| other.trim_end_matches(|c: char| c.is_ascii_digit()) == name);
        let count = same.count();
        if count > 0 {
            name = format!("{name}{}", count + 1);
        }
        out.push(name);
    }
    out
}

/// Whether objects follow the last argument until there is a `nil`.
pub fn takes_list(selector: &str) -> bool {
    ["Objects:", "ObjectsAndKeys:", "ButtonTitles:"]
        .iter()
        .any(|end| selector.ends_with(end))
        && !matches!(selector, "addObjects:" | "removeObjects:" | "setObjects:")
}

/// Whether a class method makes an object of its own class: `+[Note noteWithTitle:]`.
fn is_factory(class: &str, selector: &str) -> bool {
    let bare = class.trim_start_matches(|c: char| !c.is_ascii_uppercase());
    let capitals = bare.chars().take_while(|c| c.is_ascii_uppercase()).count();
    let short = &bare[capitals.saturating_sub(1)..];
    [bare, short]
        .iter()
        .any(|name| name.len() > 2 && selector.starts_with(&lowercased(name)))
        || selector.starts_with("shared")
        || matches!(selector, "new" | "alloc" | "defaultManager" | "instance")
}

/// Whether a method answers with an object like the one it was sent to.
fn keeps_class(selector: &str) -> bool {
    let is_init = selector
        .strip_prefix("init")
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_lowercase()));
    is_init
        || matches!(
            selector,
            "alloc"
                | "new"
                | "self"
                | "retain"
                | "autorelease"
                | "allocWithZone:"
                | "copy"
                | "awakeAfterUsingCoder:"
        )
}

/// Who gets a message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Receiver {
    pub class: String,
    /// The class itself instead of one of its objects.
    pub is_static: bool,
}

impl Metadata {
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty() && self.selectors.is_empty() && self.objects.is_empty()
    }

    pub fn class_object(&self, address: Address) -> Option<&str> {
        self.objects.get(&address).map(String::as_str)
    }

    pub fn class_objects(&self) -> impl Iterator<Item = (Address, &str)> {
        self.objects.iter().map(|(&at, name)| (at, name.as_str()))
    }

    /// The classes that the program defines.
    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.classes.keys().map(String::as_str)
    }

    pub fn is_class(&self, name: &str) -> bool {
        self.classes.contains_key(name)
    }

    pub fn parent<'a>(&'a self, catalog: &Catalog, class: &str) -> Option<&'a str> {
        match self.classes.get(class) {
            Some(class) => class.parent.as_deref(),
            None => catalog.superclass(class),
        }
    }

    pub fn method(&self, class: &str, selector: &str, is_static: bool) -> Option<Address> {
        self.by_name.get(&name(class, selector, is_static)).copied()
    }

    /// The only method of the program that answers to a selector.
    pub fn only_method(&self, selector: &str) -> Option<Address> {
        let mut found = self.methods.values().filter(|m| m.selector == selector);
        let first = found.next()?;
        found.next().is_none().then_some(first.address)
    }

    pub fn signature(&self, address: Address) -> Option<&FuncSig> {
        self.signatures.get(&address)
    }

    /// Works out the types of all classes and methods.
    pub fn describe(&mut self, image: &Image, catalog: Catalog, library: &mut TypeLibrary) {
        if self.is_empty() {
            return;
        }
        // Runtime types that prototypes mention.
        for name in ["id", "Class", "SEL", "BOOL", "NSString", "Block_layout"] {
            catalog.define(name, library);
        }
        for name in self.classes.keys() {
            library.insert(name, TypeKind::Opaque);
        }
        let mut done = BTreeSet::new();
        for name in self.classes.keys() {
            self.define_class(name, image, catalog, library, &mut done);
        }
        let signatures = self.methods.values().map(|method| {
            let sig = self.sign(method, image, catalog, library);
            (method.address, sig)
        });
        self.signatures = signatures.collect();
    }

    fn define_class(
        &self,
        name: &str,
        image: &Image,
        catalog: Catalog,
        library: &mut TypeLibrary,
        done: &mut BTreeSet<String>,
    ) {
        if !done.insert(name.to_string()) {
            return;
        }
        let class = &self.classes[name];
        let model = image.data_model();
        let word = u64::from(model.pointer);
        let mut fields = Vec::new();
        let mut end = 0;
        if let Some(parent) = class
            .parent
            .as_ref()
            .filter(|p| self.classes.contains_key(*p))
        {
            self.define_class(parent, image, catalog, library, done);
            if let Some(def) = library.types.get(parent)
                && let TypeKind::Struct {
                    size,
                    fields: inherited,
                } = &def.kind
            {
                fields.clone_from(inherited);
                end = *size;
            }
        }
        if fields.is_empty() {
            fields.push(Field {
                bits: None,
                name: "isa".into(),
                offset: 0,
                ty: CType::named("Class"),
            });
            end = word;
        }
        for variable in &class.variables {
            let mut encoding = Encoding {
                rest: &variable.encoding,
                image,
                catalog,
                library,
            };
            let ty = encoding.next();
            let ty = ty.filter(|ty| {
                let size = library.layout(ty, model).map(|(size, _)| size);
                size == Some(variable.size) && variable.size > 0
            });
            // Swift says nothing about the types of its variables.
            let size = variable.size;
            fields.push(Field {
                bits: None,
                name: variable.name.replace(['.', '$'], "_"),
                offset: variable.offset,
                ty: ty.unwrap_or(CType::Unknown { size }),
            });
            end = end.max(variable.offset + size);
        }
        let size = end.max(class.size);
        library.insert(name, TypeKind::Struct { size, fields });
    }

    fn sign(
        &self,
        method: &Method,
        image: &Image,
        catalog: Catalog,
        library: &mut TypeLibrary,
    ) -> FuncSig {
        let Method {
            class, selector, ..
        } = method;
        let described = self.described.get(selector);
        let mut types = Vec::new();
        for text in [Some(&method.encoding), described].into_iter().flatten() {
            let mut encoding = Encoding {
                rest: text,
                image,
                catalog,
                library,
            };
            let mut found = Vec::new();
            while let Some(ty) = encoding.next() {
                found.push(ty);
                encoding.number();
            }
            if types.is_empty() || types.len() == found.len() {
                types = found;
            }
        }
        let count = selector.matches(':').count();
        let id = CType::named("id");
        types.resize(count + 3, id.clone());
        let mut params = types.split_off(3);
        let mut ret = types.swap_remove(0);
        let mut names = argument_names(selector);

        let model = image.data_model();
        let better = |old: &mut CType, new: &CType| {
            // Encodings know the size. The other source knows the meaning.
            let size = |ty: &CType| library.layout(ty, model).map(|(size, _)| size);
            if !is_id(new) && size(old) == size(new) {
                old.clone_from(new);
            }
        };
        let key = (class.clone(), selector.clone());
        if let Some(text) = self.properties.get(&key) {
            let mut scratch = TypeLibrary::default();
            let mut encoding = Encoding {
                rest: text,
                image,
                catalog,
                library: &mut scratch,
            };
            if let Some(ty) = encoding.next() {
                match params.first_mut() {
                    Some(param) => better(param, &ty),
                    None => better(&mut ret, &ty),
                }
            }
        }
        // What a class or protocol of the platform says about the same method.
        let mut scratch = TypeLibrary::default();
        let outer = self.outer(class, &catalog);
        let inherited = outer
            .and_then(|outer| catalog.method(outer, selector, method.is_static, &mut scratch))
            .or_else(|| catalog.selector(selector, &mut scratch));
        if let Some(sig) = inherited.filter(|sig| sig.params.len() == count) {
            for (n, param) in sig.params.iter().enumerate() {
                if is_id(&params[n]) || !matches!(params[n], CType::Pointer(_)) {
                    better(&mut params[n], &param.ty);
                }
                if !param.name.is_empty() {
                    names[n].clone_from(&param.name);
                }
            }
            if is_id(&ret) || !matches!(ret, CType::Pointer(_)) {
                better(&mut ret, &sig.ret);
            }
        }
        for (name, def) in scratch.types {
            if library.types.get(&name).is_none_or(|known| known.is_open()) {
                library.insert(&name, def.kind);
            }
        }
        let object = id.clone().pointer_to();
        for (name, ty) in names.iter().zip(&mut params) {
            if *ty == object && name.to_lowercase().ends_with("error") {
                *ty = CType::named("NSError").pointer_to().pointer_to();
            }
        }
        let own = CType::named(class.clone()).pointer_to();
        let makes_own = match method.is_static {
            true => is_factory(class, selector),
            false => keeps_class(selector) && selector != "copy",
        };
        if makes_own && matches!(ret, CType::Pointer(_)) | is_id(&ret) {
            ret = own.clone();
        }
        let hidden = [
            (
                "self",
                if method.is_static {
                    CType::named("Class")
                } else {
                    own
                },
            ),
            ("_cmd", CType::named("SEL")),
        ];
        let hidden = hidden.map(|(name, ty)| Param {
            name: name.into(),
            ty,
        });
        let shown = names.into_iter().zip(params);
        let shown = shown.map(|(name, ty)| Param { name, ty });
        FuncSig {
            ret,
            params: hidden.into_iter().chain(shown).collect(),
            variadic: false,
            noreturn: false,
        }
    }

    /// The closest class of the platform that a class extends.
    fn outer<'a>(&'a self, class: &'a str, catalog: &Catalog) -> Option<&'a str> {
        let mut class = class;
        for _ in 0..64 {
            let Some(own) = self.classes.get(class) else {
                return catalog.has_class(class).then_some(class);
            };
            class = own.parent.as_deref()?;
        }
        None
    }

    fn is_kind_of(&self, class: &str, other: &str, catalog: &Catalog) -> bool {
        let mut class = class;
        for _ in 0..64 {
            if class == other {
                return true;
            }
            match self.parent(catalog, class) {
                Some(parent) => class = parent,
                None => return false,
            }
        }
        false
    }

    /// The prototype of a message: the object and the arguments, without the selector.
    pub fn message(
        &self,
        catalog: &Catalog,
        library: &mut TypeLibrary,
        receiver: Option<&Receiver>,
        selector: &str,
        edited: &dyn Fn(Address) -> Option<FuncSig>,
    ) -> FuncSig {
        let count = selector.matches(':').count();
        let own = |address: Address| {
            let sig = edited(address).or_else(|| self.signature(address).cloned())?;
            // Without the object and the selector.
            Some(FuncSig {
                params: sig.params.get(2..)?.to_vec(),
                ..sig
            })
        };
        let mut found = None;
        if let Some(Receiver { class, is_static }) = receiver {
            let mut next = Some(class.as_str());
            while let Some(class) = next.filter(|class| self.classes.contains_key(*class)) {
                if let Some(address) = self.method(class, selector, *is_static) {
                    found = own(address);
                    break;
                }
                next = self.parent(catalog, class);
            }
            if found.is_none()
                && let Some(class) = next
            {
                found = catalog.method(class, selector, *is_static, library);
                // Categories add methods to classes of the platform.
                let mut next = Some(class);
                while let Some(class) = next.filter(|_| found.is_none()) {
                    found = self.method(class, selector, *is_static).and_then(own);
                    next = catalog.superclass(class);
                }
            }
        }
        let mut sig = found
            .or_else(|| self.only_method(selector).and_then(own))
            .or_else(|| catalog.selector(selector, library))
            .unwrap_or_else(|| {
                let names = argument_names(selector).into_iter();
                FuncSig {
                    ret: CType::named("id"),
                    params: names
                        .map(|name| Param {
                            name,
                            ty: CType::named("id"),
                        })
                        .collect(),
                    variadic: false,
                    noreturn: false,
                }
            });
        if sig.params.len() < count {
            let names = argument_names(selector);
            let missing = names.into_iter().skip(sig.params.len());
            let id = CType::named("id");
            sig.params.extend(missing.map(|name| Param {
                name,
                ty: id.clone(),
            }));
        }
        let is_object = |param: &Param| is_id(&param.ty) || matches!(param.ty, CType::Pointer(_));
        if takes_list(selector) && sig.params.last().is_some_and(is_object) {
            sig.variadic = true;
            // `initWithObjectsAndKeys:` does not start with the keys.
            if let Some(first) = sig.params.last_mut() {
                first.name = "object".into();
            }
        }
        let mut subject = CType::named("id");
        if let Some(Receiver { class, is_static }) = receiver {
            let object = CType::named(class.clone()).pointer_to();
            let answers_own = match &sig.ret {
                ty if is_id(ty) => {
                    keeps_class(selector) || (*is_static && is_factory(class, selector))
                }
                CType::Pointer(to) => match &**to {
                    CType::Named(ret) => {
                        (*is_static || keeps_class(selector))
                            && ret != class
                            && self.is_kind_of(class, ret, catalog)
                    }
                    _ => false,
                },
                _ => false,
            };
            if answers_own {
                sig.ret = object.clone();
            }
            subject = if *is_static {
                CType::named("Class")
            } else {
                object
            };
        }
        sig.params.insert(
            0,
            Param {
                name: "self".into(),
                ty: subject,
            },
        );
        sig
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_name_their_arguments() {
        let names = |selector| argument_names(selector).join(" ");
        assert_eq!(names("initWithFrame:style:"), "frame style");
        assert_eq!(names("addLine:"), "line");
        assert_eq!(names("loadURL:default:"), "url defaultValue");
        assert_eq!(names("moveFromPoint:toPoint:"), "point point2");
        assert_eq!(names("count"), "");
    }

    #[test]
    fn factories_are_recognised() {
        assert!(is_factory("Note", "noteWithTitle:"));
        assert!(is_factory("NXNoteController", "noteControllerWithNote:"));
        assert!(is_factory("AppState", "sharedState"));
        assert!(!is_factory("Note", "countOfNotes"));
        assert!(keeps_class("initWithFrame:") && keeps_class("init"));
        assert!(!keeps_class("initialValue"));
    }

    #[test]
    fn attributes_are_split_outside_of_names() {
        let parts = split_attributes("{CGRect={CGPoint=dd}{CGSize=dd}},N,V_frame");
        assert_eq!(parts.len(), 3);
        assert_eq!(split_attributes("@\"NSString\",C,V_a").len(), 3);
    }
}
