//! What an engine knows about a loaded program beyond its function list.

use serde::{Deserialize, Serialize};

use crate::types::Address;

/// Role of a piece of decompiled text. Drives colour and what a click on it means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TokenKind {
    #[default]
    Plain,
    Keyword,
    Comment,
    Type,
    Function,
    Variable,
    Param,
    Global,
    Field,
    Number,
    Text,
    Label,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeToken {
    pub text: String,
    pub kind: TokenKind,
    /// Instruction this token was produced from.
    pub address: Option<Address>,
    /// Address of the function or global that the token names.
    pub target: Option<Address>,
}

impl CodeToken {
    pub fn new(text: impl Into<String>, kind: TokenKind) -> Self {
        Self {
            text: text.into(),
            kind,
            address: None,
            target: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeLine {
    /// Leading spaces.
    pub indent: usize,
    pub tokens: Vec<CodeToken>,
}

impl CodeLine {
    pub fn text(&self) -> String {
        let mut out = " ".repeat(self.indent);
        for token in &self.tokens {
            out.push_str(&token.text);
        }
        out
    }

    /// Every instruction behind this line, ascending.
    pub fn addresses(&self) -> Vec<Address> {
        let mut out: Vec<_> = self.tokens.iter().filter_map(|t| t.address).collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalVar {
    /// Name shown in the listing.
    pub name: String,
    /// Name before user edits. Edits are keyed by it, so it must be stable between runs.
    pub original: String,
    pub ty: String,
    /// Human-readable location, such as `stack[-0x18]` or `RCX`.
    pub storage: String,
    pub is_param: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decompilation {
    pub address: Address,
    pub signature: String,
    pub lines: Vec<CodeLine>,
    pub locals: Vec<LocalVar>,
}

impl Decompilation {
    /// Wraps plain C for engines that cannot produce tokens.
    pub fn from_text(address: Address, text: &str) -> Self {
        let lines: Vec<CodeLine> = text
            .lines()
            .map(|line| {
                let body = line.trim_start();
                CodeLine {
                    indent: line.len() - body.len(),
                    tokens: vec![CodeToken::new(body, TokenKind::Plain)],
                }
            })
            .collect();
        Self {
            address,
            signature: String::new(),
            lines,
            locals: Vec::new(),
        }
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&line.text());
            out.push('\n');
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum XrefKind {
    Call,
    Jump,
    Read,
    Write,
    /// The address itself is taken, by code or by a pointer stored in data.
    Address,
}

impl XrefKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Jump => "jump",
            Self::Read => "read",
            Self::Write => "write",
            Self::Address => "address",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Xref {
    pub to: Address,
    pub from: Address,
    pub kind: XrefKind,
}

/// Cross references, searchable from both ends.
#[derive(Clone, Debug, Default)]
pub struct XrefTable {
    by_target: Vec<Xref>,
    by_source: Vec<Xref>,
}

impl XrefTable {
    pub fn new(mut refs: Vec<Xref>) -> Self {
        refs.sort_unstable();
        refs.dedup();
        let mut by_source = refs.clone();
        by_source.sort_unstable_by_key(|x| (x.from, x.to, x.kind));
        Self {
            by_target: refs,
            by_source,
        }
    }

    pub fn len(&self) -> usize {
        self.by_target.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_target.is_empty()
    }

    /// All references, ordered by target.
    pub fn iter(&self) -> impl Iterator<Item = &Xref> {
        self.by_target.iter()
    }

    /// References to any address in `start..end`.
    pub fn to_range(&self, start: Address, end: Address) -> &[Xref] {
        let first = self.by_target.partition_point(|x| x.to < start);
        let last = self.by_target.partition_point(|x| x.to < end);
        &self.by_target[first..last.max(first)]
    }

    pub fn to(&self, address: Address) -> &[Xref] {
        self.to_range(address, address.saturating_add(1))
    }

    /// References made by any address in `start..end`.
    pub fn from_range(&self, start: Address, end: Address) -> &[Xref] {
        let first = self.by_source.partition_point(|x| x.from < start);
        let last = self.by_source.partition_point(|x| x.from < end);
        &self.by_source[first..last.max(first)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEncoding {
    Utf8,
    Utf16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StringInfo {
    pub address: Address,
    /// Size in memory, including the terminator when there is one.
    pub size: u64,
    pub text: String,
    pub encoding: TextEncoding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportInfo {
    pub name: String,
    /// The name as the linker knows it.
    #[serde(default)]
    pub symbol: Option<String>,
    pub library: Option<String>,
    /// Pointer slot filled in by the dynamic loader.
    pub slot: Option<Address>,
    /// Local stub that jumps through the slot.
    pub thunk: Option<Address>,
    pub signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportInfo {
    pub name: String,
    pub address: Address,
}

/// A named object that is not a function.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSymbol {
    pub address: Address,
    pub name: String,
    pub size: u64,
    pub ty: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
}

/// A processor that raw bytes can be read as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessorInfo {
    /// The decompiler's name for it, such as `ARM:LE:32:Cortex:default`.
    pub id: String,
    pub description: String,
    pub bits: u8,
    pub big_endian: bool,
}

/// How to read a file that does not say it itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadOptions {
    /// Processor for raw bytes, or `None` to go by the file's header.
    pub processor: Option<String>,
    /// Address of the first byte of raw bytes.
    pub base: Address,
    /// Preferred part of a universal binary.
    pub slice: Option<crate::types::ArchKind>,
}

/// How much of a long task is done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

impl Progress {
    pub fn is_done(self) -> bool {
        self.done >= self.total
    }

    pub fn percent(self) -> usize {
        self.done * 100 / self.total.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xrefs_are_found_from_both_ends() {
        let x = |from, to, kind| Xref { from, to, kind };
        let table = XrefTable::new(vec![
            x(0x10, 0x100, XrefKind::Call),
            x(0x20, 0x100, XrefKind::Call),
            x(0x20, 0x100, XrefKind::Call),
            x(0x24, 0x200, XrefKind::Read),
        ]);
        assert_eq!(table.len(), 3);
        assert_eq!(table.to(0x100).len(), 2);
        assert_eq!(table.from_range(0x20, 0x30).len(), 2);
        assert!(table.to(0x101).is_empty());
        assert!(table.to_range(0x300, 0x200).is_empty());
    }

    #[test]
    fn plain_text_survives_the_round_trip() {
        let text = "int f(void)\n{\n    return 1;\n}\n";
        assert_eq!(Decompilation::from_text(1, text).text(), text);
    }
}
