//! Looks for many things in many places at once.
//!
//! A `Searcher` holds what to look for. An `Index` holds what has names, and the text of the
//! functions that were read before, so that the next search over them takes no time.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};
use serde::{Deserialize, Serialize};

use crate::db::ProjectAnnotations;
use crate::engine::AnalysisEngine;
use crate::error::CoreResult;
use crate::pattern::{Pattern, hex};
use crate::types::{Address, FunctionInfo, FunctionOrigin};

/// Where to look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Names,
    Strings,
    Types,
    Comments,
    Bytes,
    Assembly,
    Code,
}

impl Scope {
    pub const ALL: [Scope; 7] = [
        Scope::Names,
        Scope::Strings,
        Scope::Types,
        Scope::Comments,
        Scope::Bytes,
        Scope::Assembly,
        Scope::Code,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Names => "Names",
            Scope::Strings => "Strings",
            Scope::Types => "Types",
            Scope::Comments => "Comments",
            Scope::Bytes => "Bytes",
            Scope::Assembly => "Assembly",
            Scope::Code => "C code",
        }
    }

    /// Whether every function has to be read for it.
    pub fn is_slow(self) -> bool {
        matches!(self, Scope::Assembly | Scope::Code)
    }
}

/// How a term has to match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    #[default]
    Text,
    /// Not as a part of a longer word.
    Word,
    Regex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<String>,
    pub scopes: Vec<Scope>,
    pub how: How,
    pub is_case_sensitive: bool,
}

impl Query {
    /// One term per line. Lines that start with `#` are notes.
    pub fn terms(text: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("# ") && *line != "#")
            .filter(|line| seen.insert(line.to_string()))
            .map(ToString::to_string)
            .collect()
    }
}

/// One line on which one term was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Position of the term in the query.
    pub term: usize,
    pub scope: Scope,
    /// Zero for types, which are not anywhere.
    pub address: Address,
    /// The function around it, for code.
    pub function: Option<Address>,
    /// What it is or where: `import`, or the name of a function.
    pub place: String,
    pub text: String,
    /// The part of the text that matches.
    pub span: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// How often each term was found in each place, also when not all of it was kept.
    counts: HashMap<(usize, Scope), usize>,
}

impl Found {
    /// So many are kept for each term and place.
    pub const MOST: usize = 5000;

    fn add(&mut self, hit: Hit) {
        let count = self.counts.entry((hit.term, hit.scope)).or_default();
        *count += 1;
        if *count <= Self::MOST {
            self.hits.push(hit);
        }
    }

    pub fn extend(&mut self, more: Found) {
        for (key, count) in more.counts {
            *self.counts.entry(key).or_default() += count;
        }
        self.hits.extend(more.hits);
    }

    pub fn count(&self, term: Option<usize>, scope: Option<Scope>) -> usize {
        let matching = self.counts.iter().filter(|((t, s), _)| {
            term.is_none_or(|term| term == *t) && scope.is_none_or(|scope| scope == *s)
        });
        matching.map(|(_, count)| count).sum()
    }

    /// Everything as a table with tabs, for other programs.
    pub fn table(&self, terms: &[String]) -> String {
        let clean = |text: &str| text.replace(['\t', '\n', '\r'], " ");
        let mut out = String::from("Term\tWhere\tAddress\tPlace\tText\n");
        for hit in &self.hits {
            let address = match hit.scope {
                Scope::Types => String::new(),
                _ => format!("{:#x}", hit.address),
            };
            let term = terms.get(hit.term).map_or("", String::as_str);
            out.push_str(&format!(
                "{}\t{}\t{address}\t{}\t{}\n",
                clean(term),
                hit.scope.label(),
                clean(&hit.place),
                clean(&hit.text),
            ));
        }
        out
    }
}

type Lines = Vec<(Address, String)>;

/// What the program calls things, and the text of functions that were searched before.
pub struct Index {
    functions: Vec<FunctionInfo>,
    names: HashMap<Address, String>,
    code: HashMap<Address, Lines>,
}

impl Index {
    pub fn new(engine: &dyn AnalysisEngine, annotations: &ProjectAnnotations) -> CoreResult<Self> {
        let mut names = HashMap::new();
        for text in engine.strings()?.iter() {
            let short: String = text.text.chars().take(80).collect();
            names.insert(text.address, format!("{short:?}"));
        }
        for symbol in engine.data_symbols()? {
            names.insert(symbol.address, symbol.name);
        }
        for import in engine.imports()? {
            for address in import.slot.into_iter().chain(import.thunk) {
                names.insert(address, import.name.clone());
            }
        }
        let functions = engine.functions()?;
        for function in &functions {
            names.insert(function.address, function.name.clone());
        }
        names.extend(annotations.renames.clone());
        Ok(Self {
            functions,
            names,
            code: HashMap::new(),
        })
    }

    /// Functions that have code of their own.
    pub fn functions(&self) -> impl Iterator<Item = Address> {
        let own = self.functions.iter();
        own.filter(|f| f.origin != FunctionOrigin::ImportStub)
            .map(|f| f.address)
    }

    fn name(&self, address: Address) -> String {
        let name = self.names.get(&address).cloned();
        name.unwrap_or_else(|| format!("{address:#x}"))
    }

    fn around(&self, address: Address) -> Option<Address> {
        let at = self.functions.partition_point(|f| f.address <= address);
        let function = self.functions.get(at.checked_sub(1)?)?;
        let size = function.size_hint.unwrap_or(1).max(1);
        (address - function.address < size).then_some(function.address)
    }

    /// The assembly of a function, with the names of what it refers to.
    fn assembly(&self, engine: &dyn AnalysisEngine, function: Address) -> CoreResult<Lines> {
        let xrefs = engine.xrefs()?;
        let instructions = engine.disassemble(function, 20_000)?;
        let lines = instructions.iter().map(|instruction| {
            let at = instruction.address;
            let mut text = format!("{} {}", instruction.mnemonic, instruction.operands);
            let targets = xrefs.from_range(at, at + 1).iter();
            let named: Vec<&str> = targets
                .filter_map(|xref| self.names.get(&xref.to))
                .map(String::as_str)
                .collect();
            if !named.is_empty() {
                text.push_str("  ; ");
                text.push_str(&named.join(", "));
            }
            (at, text)
        });
        Ok(lines.collect())
    }

    fn code(&mut self, engine: &dyn AnalysisEngine, function: Address) -> CoreResult<&Lines> {
        Ok(match self.code.entry(function) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(place) => {
                let code = engine.decompile_function(function)?;
                let mut last = function;
                let lines = code.lines.iter().map(|line| {
                    last = line.addresses().first().copied().unwrap_or(last);
                    (last, line.text().trim().to_string())
                });
                place.insert(lines.filter(|(_, text)| !text.is_empty()).collect())
            }
        })
    }
}

/// A query that is ready to run.
pub struct Searcher {
    scopes: Vec<Scope>,
    /// Finds out which terms are on a line at all.
    set: RegexSet,
    terms: Vec<Regex>,
    bytes: Vec<Vec<Pattern>>,
}

impl Searcher {
    /// Fails with a message about the first term that cannot be read.
    pub fn new(query: &Query) -> Result<Self, String> {
        let escaped = |term: &String| match query.how {
            How::Text => regex::escape(term),
            How::Word => {
                // Only letters and digits have an edge.
                let edge = |c: Option<char>| match c {
                    Some(c) if c.is_alphanumeric() || c == '_' => r"\b",
                    _ => "",
                };
                let (first, last) = (term.chars().next(), term.chars().next_back());
                format!("{}{}{}", edge(first), regex::escape(term), edge(last))
            }
            How::Regex => term.clone(),
        };
        let sources: Vec<String> = query.terms.iter().map(escaped).collect();
        let mut terms = Vec::new();
        for (source, term) in sources.iter().zip(&query.terms) {
            let regex = RegexBuilder::new(source)
                .case_insensitive(!query.is_case_sensitive)
                .build()
                .map_err(|err| {
                    let text = err.to_string();
                    let reason = text.lines().last().unwrap_or_default();
                    format!("`{term}` is not a regular expression: {}", reason.trim())
                })?;
            if regex.is_match("") {
                return Err(format!("`{term}` matches everything"));
            }
            terms.push(regex);
        }
        let set = RegexSetBuilder::new(&sources)
            .case_insensitive(!query.is_case_sensitive)
            .size_limit(64 << 20)
            .build()
            .map_err(|_| "These are too many terms for one search".to_string())?;
        Ok(Self {
            scopes: query.scopes.clone(),
            set,
            terms,
            bytes: query
                .terms
                .iter()
                .map(|t| byte_patterns(t, query.how))
                .collect(),
        })
    }

    pub fn is_slow(&self) -> bool {
        self.scopes.iter().any(|scope| scope.is_slow())
    }

    fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }

    fn line(&self, out: &mut Found, text: &str, hit: impl Fn() -> Hit) {
        for term in &self.set.matches(text) {
            let Some(found) = self.terms[term].find(text) else {
                continue;
            };
            let (text, span) = excerpt(text, found.range());
            out.add(Hit {
                term,
                text,
                span,
                ..hit()
            });
        }
    }

    /// Looks everywhere except in the text of the functions.
    pub fn program(
        &self,
        engine: &dyn AnalysisEngine,
        annotations: &ProjectAnnotations,
        index: &Index,
    ) -> CoreResult<Found> {
        let mut out = Found::default();
        let hit = |scope, address, place: &str| Hit {
            term: 0,
            scope,
            address,
            function: None,
            place: place.to_string(),
            text: String::new(),
            span: 0..0,
        };
        if self.has(Scope::Names) {
            let mut seen = HashSet::new();
            let mut name = |address: Address, original: &str, place: &str| {
                let renamed = annotations.renames.get(&address);
                let name = renamed.map_or(original, String::as_str);
                if seen.insert((address, name.to_string())) {
                    self.line(&mut out, name, || hit(Scope::Names, address, place));
                }
            };
            for import in engine.imports()? {
                let place = match &import.library {
                    Some(library) => format!("import from {library}"),
                    None => "import".into(),
                };
                let address = import.thunk.or(import.slot).unwrap_or(0);
                name(address, &import.name, &place);
            }
            for function in &index.functions {
                name(function.address, &function.name, "function");
            }
            for export in engine.exports()? {
                name(export.address, &export.name, "export");
            }
            for symbol in engine.data_symbols()? {
                name(symbol.address, &symbol.name, "data");
            }
        }
        if self.has(Scope::Strings) {
            for text in engine.strings()?.iter() {
                self.line(&mut out, &text.text, || {
                    hit(Scope::Strings, text.address, "string")
                });
            }
        }
        if self.has(Scope::Types) {
            for (name, def) in &engine.types()?.types {
                for line in def.definition().lines() {
                    // Offsets are not part of the type.
                    let line = line.split("  //").next().unwrap_or(line).trim();
                    self.line(&mut out, line, || hit(Scope::Types, 0, name));
                }
            }
        }
        if self.has(Scope::Comments) {
            let notes = annotations.comments.iter().chain(&annotations.bookmarks);
            for (&address, text) in notes {
                let around = index.around(address);
                let place = around.map_or_else(|| "comment".into(), |f| index.name(f));
                for line in text.lines() {
                    self.line(&mut out, line, || hit(Scope::Comments, address, &place));
                }
            }
        }
        if self.has(Scope::Bytes) {
            for (term, pattern) in self
                .bytes
                .iter()
                .enumerate()
                .flat_map(|(n, all)| all.iter().map(move |pattern| (n, pattern)))
            {
                for address in engine.find_bytes(pattern, Found::MOST)? {
                    let function = index.around(address);
                    let place = match function {
                        Some(function) => index.name(function),
                        None => section(engine, address),
                    };
                    let bytes = engine.read_bytes(address, pattern.len().max(16))?;
                    out.add(Hit {
                        term,
                        function,
                        span: 0..(pattern.len() * 3).saturating_sub(1),
                        text: hex(&bytes),
                        ..hit(Scope::Bytes, address, &place)
                    });
                }
            }
        }
        Ok(out)
    }

    /// Looks in the assembly and C code of one function.
    pub fn function(
        &self,
        engine: &dyn AnalysisEngine,
        index: &mut Index,
        function: Address,
    ) -> Found {
        let mut out = Found::default();
        let place = index.name(function);
        for scope in [Scope::Assembly, Scope::Code] {
            if !self.has(scope) {
                continue;
            }
            // Functions that cannot be read have nothing to find.
            let assembly;
            let lines = match scope {
                Scope::Assembly => {
                    assembly = index.assembly(engine, function).unwrap_or_default();
                    &assembly
                }
                _ => match index.code(engine, function) {
                    Ok(lines) => lines,
                    Err(_) => continue,
                },
            };
            for (address, text) in lines {
                self.line(&mut out, text, || Hit {
                    term: 0,
                    scope,
                    address: *address,
                    function: Some(function),
                    place: place.clone(),
                    text: String::new(),
                    span: 0..0,
                });
            }
        }
        out
    }
}

fn section(engine: &dyn AnalysisEngine, address: Address) -> String {
    let sections = engine.binary_info().map(|info| info.sections.as_slice());
    let mut sections = sections.unwrap_or_default().iter();
    let around = sections.find(|s| (s.address..s.address + s.size).contains(&address));
    around.map(|s| s.name.clone()).unwrap_or_default()
}

/// The bytes a term means: hexadecimal digits, or else the text the way programs store it.
fn byte_patterns(term: &str, how: How) -> Vec<Pattern> {
    let is_spelled_out =
        term.contains([' ', '?', '"']) || term.contains(|c: char| c.is_ascii_digit());
    if let Some(pattern) = Pattern::parse(term).filter(|_| is_spelled_out) {
        return vec![pattern];
    }
    if how == How::Regex || term.contains('"') {
        return Vec::new();
    }
    let forms = [format!("\"{term}\""), format!("L\"{term}\"")];
    forms
        .iter()
        .filter_map(|form| Pattern::parse(form))
        .collect()
}

/// Shortens a long line to what is around the match.
fn excerpt(text: &str, span: Range<usize>) -> (String, Range<usize>) {
    const MOST: usize = 400;
    let clean = |text: &str| text.replace(['\n', '\r', '\t'], " ");
    if text.len() <= MOST {
        return (clean(text), span);
    }
    let floor = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let start = floor(span.start.saturating_sub(MOST / 4));
    let end = floor((start + MOST).min(text.len())).max(start);
    let dots = if start > 0 { "…" } else { "" };
    let shown = clean(&text[start..end]);
    let from = span.start - start + dots.len();
    let to = (span.end.min(end) - start + dots.len()).max(from);
    (format!("{dots}{shown}"), from..to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searcher(terms: &[&str], how: How) -> Searcher {
        let query = Query {
            terms: terms.iter().map(ToString::to_string).collect(),
            scopes: Scope::ALL.to_vec(),
            how,
            is_case_sensitive: false,
        };
        Searcher::new(&query).unwrap()
    }

    fn found(searcher: &Searcher, text: &str) -> Vec<(usize, String)> {
        let mut out = Found::default();
        searcher.line(&mut out, text, || Hit {
            term: 0,
            scope: Scope::Names,
            address: 0,
            function: None,
            place: String::new(),
            text: String::new(),
            span: 0..0,
        });
        let hits = out.hits.into_iter();
        hits.map(|hit| (hit.term, hit.text[hit.span].to_string()))
            .collect()
    }

    #[test]
    fn terms_come_from_lines() {
        let text = "malloc\n\n  free \n# allocation\nmalloc\n#define";
        assert_eq!(Query::terms(text), ["malloc", "free", "#define"]);
    }

    #[test]
    fn several_terms_match_one_line() {
        let all = searcher(&["alloc", "FREE", "x*("], How::Text);
        assert_eq!(
            found(&all, "free(malloc(x*(3)))"),
            [(0, "alloc".into()), (1, "free".into()), (2, "x*(".into())]
        );
        let words = searcher(&["alloc", "free", "->x"], How::Word);
        assert_eq!(found(&words, "malloc; free;"), [(1, "free".into())]);
        assert_eq!(found(&words, "a->x; a->xy"), [(2, "->x".into())]);
        let regex = searcher(&[r"str\w*cpy", r"\d{3}"], How::Regex);
        assert_eq!(found(&regex, "strncpy(a, b, 100)").len(), 2);
    }

    #[test]
    fn terms_that_cannot_work_are_named() {
        let problem = |term: &str| {
            let query = Query {
                terms: vec!["fine".into(), term.into()],
                scopes: vec![Scope::Names],
                how: How::Regex,
                is_case_sensitive: true,
            };
            Searcher::new(&query).err().unwrap()
        };
        assert!(problem("a(").starts_with("`a(` is not a regular expression"));
        assert_eq!(problem("a*"), "`a*` matches everything");
    }

    #[test]
    fn terms_become_bytes() {
        let count = |term| byte_patterns(term, How::Text).len();
        assert_eq!(count("48 8b ?? 05"), 1);
        assert_eq!(count("488b05"), 1);
        // A word that happens to consist of hexadecimal digits.
        assert_eq!(count("face"), 2);
        assert_eq!(count("https://"), 2);
        assert_eq!(byte_patterns("a.*b", How::Regex).len(), 0);
    }

    #[test]
    fn long_lines_are_shortened_around_the_match() {
        let text = format!("{}needle{}", "é".repeat(600), "x".repeat(600));
        let at = text.find("needle").unwrap();
        let (short, span) = excerpt(&text, at..at + 6);
        assert!(short.len() < 410);
        assert_eq!(&short[span], "needle");
        assert_eq!(excerpt("a\tb", 2..3), ("a b".into(), 2..3));
    }

    #[test]
    fn counts_go_on_when_enough_is_kept() {
        let mut out = Found::default();
        for _ in 0..Found::MOST + 10 {
            out.add(Hit {
                term: 1,
                scope: Scope::Code,
                address: 0x10,
                function: None,
                place: "main".into(),
                text: "a\tb".into(),
                span: 0..1,
            });
        }
        assert_eq!(out.hits.len(), Found::MOST);
        assert_eq!(out.count(Some(1), None), Found::MOST + 10);
        assert_eq!(out.count(Some(0), None), 0);
        let terms = ["x".to_string(), "y".to_string()];
        let table = out.table(&terms);
        assert!(table.contains("y\tC code\t0x10\tmain\ta b\n"));
    }
}
