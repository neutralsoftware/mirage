//! Gives variables the names a person would pick, going by what the code does with them.

use std::collections::{HashMap, HashSet};

use mirage_core::{Address, CodeToken, Decompilation, LocalVar, TokenKind};

/// Results of well known functions.
const RESULTS: &[(&str, &[&str])] = &[
    (
        "length",
        &["strlen", "wcslen", "strnlen", "lstrlenW", "lstrlenA"],
    ),
    (
        "buffer",
        &[
            "malloc",
            "calloc",
            "realloc",
            "HeapAlloc",
            "LocalAlloc",
            "GlobalAlloc",
            "VirtualAlloc",
        ],
    ),
    (
        "fd",
        &["open", "openat", "creat", "dup", "socket", "accept"],
    ),
    (
        "file",
        &[
            "fopen",
            "fdopen",
            "freopen",
            "tmpfile",
            "CreateFileW",
            "CreateFileA",
        ],
    ),
    ("dir", &["opendir", "fdopendir"]),
    ("entry", &["readdir"]),
    ("pid", &["fork", "getpid", "waitpid", "wait"]),
    (
        "count",
        &[
            "read", "write", "recv", "send", "fread", "fwrite", "pread", "pwrite",
        ],
    ),
    ("env", &["getenv"]),
    (
        "found",
        &[
            "strchr", "strrchr", "strstr", "memchr", "strpbrk", "memmem", "bsearch",
        ],
    ),
    (
        "order",
        &[
            "strcmp",
            "strncmp",
            "strcasecmp",
            "strncasecmp",
            "memcmp",
            "wcscmp",
        ],
    ),
    ("copy", &["strdup", "strndup", "wcsdup"]),
    ("token", &["strtok", "strtok_r", "strsep"]),
    (
        "number",
        &[
            "atoi", "atol", "strtol", "strtoul", "strtoll", "strtoull", "atof", "strtod",
        ],
    ),
    ("ch", &["getc", "fgetc", "getchar", "tolower", "toupper"]),
    ("now", &["time"]),
    ("error", &["GetLastError", "WSAGetLastError", "dlerror"]),
    (
        "module",
        &[
            "LoadLibraryA",
            "LoadLibraryW",
            "GetModuleHandleA",
            "GetModuleHandleW",
            "dlopen",
        ],
    ),
    ("symbol", &["GetProcAddress", "dlsym"]),
    ("random", &["rand", "random", "arc4random"]),
    ("option", &["getopt", "getopt_long"]),
];

/// Names of types that say what an object is.
const OBJECTS: &[(&str, &str)] = &[
    ("FILE", "file"),
    ("Block_layout", "block"),
    ("DIR", "dir"),
    ("dirent", "entry"),
    ("stat_t", "info"),
    ("std::string", "text"),
    ("std::string_view", "text"),
    ("std::wstring", "text"),
    ("std::ostream", "stream"),
    ("std::istream", "stream"),
    ("MSG", "msg"),
    ("RECT", "rect"),
    ("POINT", "point"),
    ("PAINTSTRUCT", "ps"),
    ("SYSTEMTIME", "systemTime"),
    ("FILETIME", "fileTime"),
    ("SECURITY_ATTRIBUTES", "securityAttributes"),
    ("CRITICAL_SECTION", "criticalSection"),
    ("SYSTEM_INFO", "systemInfo"),
    ("MEMORY_BASIC_INFORMATION", "memoryInfo"),
    ("PROCESS_INFORMATION", "processInfo"),
    ("OVERLAPPED", "overlapped"),
    ("WSADATA", "wsaData"),
    ("CONTEXT", "context"),
    ("GUID", "guid"),
    ("TOKEN_PRIVILEGES", "privileges"),
    ("SERVICE_STATUS", "serviceStatus"),
    ("BITMAPINFOHEADER", "bitmapInfo"),
    ("IUnknown", "unknown"),
    ("WNDCLASSEXW", "wndClass"),
    ("WNDCLASSEXA", "wndClass"),
    ("WNDCLASSW", "wndClass"),
    ("WNDCLASSA", "wndClass"),
    ("WIN32_FIND_DATAW", "findData"),
    ("WIN32_FIND_DATAA", "findData"),
    ("STARTUPINFOW", "startupInfo"),
    ("STARTUPINFOA", "startupInfo"),
    ("STARTUPINFOEXW", "startupInfo"),
    ("STARTUPINFOEXA", "startupInfo"),
    ("PROCESSENTRY32W", "processEntry"),
    ("PROCESSENTRY32A", "processEntry"),
    ("MODULEENTRY32W", "moduleEntry"),
    ("MODULEENTRY32A", "moduleEntry"),
    ("OPENFILENAMEW", "openFileName"),
    ("OPENFILENAMEA", "openFileName"),
    ("NOTIFYICONDATAW", "notifyIcon"),
    ("NOTIFYICONDATAA", "notifyIcon"),
    ("OSVERSIONINFOW", "versionInfo"),
    ("OSVERSIONINFOA", "versionInfo"),
    ("OSVERSIONINFOEXW", "versionInfo"),
    ("OSVERSIONINFOEXA", "versionInfo"),
];

const RESERVED: &[&str] = &[
    "auto", "break", "case", "char", "class", "const", "default", "delete", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "int", "long", "new", "operator", "register",
    "return", "short", "signed", "sizeof", "static", "struct", "switch", "this", "typedef",
    "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "NULL", "byte",
    "word", "dword", "qword", "code",
];

/// Types that have the name of a class and hold a number.
const NUMBERS: [&str; 5] = [
    "CGFloat",
    "NSUInteger",
    "NSInteger",
    "CFIndex",
    "NSTimeInterval",
];

/// `iVar3`, `auStack_40` and `param_1` say nothing. What the user or the compiler chose does.
pub fn is_automatic(name: &str) -> bool {
    // The prefix has one letter for every part of the type.
    let is_prefix = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_lowercase())
            && text.chars().all(|c| c.is_ascii_alphabetic())
            && text.len() < 8
            || text.len() == 1 && text.starts_with(|c: char| c.is_ascii_uppercase())
    };
    if let Some((prefix, number)) = name.split_once("Var") {
        return is_prefix(prefix) && !number.is_empty() && is_number(number);
    }
    if let Some((prefix, offset)) = name.split_once("Stack_") {
        return is_prefix(prefix) && offset.chars().all(|c| c.is_ascii_hexdigit() || c == '_');
    }
    name.strip_prefix("param_").is_some_and(is_number) || name == "rethidden"
}

fn is_number(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii_digit())
}

/// The part of an automatic name that stays the same when the type changes.
pub fn stem(name: &str) -> Option<&str> {
    let at = name.find("Var").or_else(|| name.find("Stack_"))?;
    is_automatic(name).then(|| &name[at..])
}

/// Turns the name of a type into one for an object: `HashTable *` becomes `hashTable`.
fn from_type(ty: &str) -> Option<String> {
    let base = ty.trim_end_matches(['*', ' ']);
    if ty.matches('*').count() > 1 {
        return None;
    }
    let plain = base.split(['<', '[']).next().unwrap_or(base).trim();
    if let Some((_, name)) = OBJECTS.iter().find(|(known, _)| *known == plain) {
        return Some((*name).to_string());
    }
    let last = plain.rsplit("::").next().unwrap_or(plain);
    let is_class = last.starts_with(|c: char| c.is_ascii_uppercase())
        && last.chars().any(|c| c.is_ascii_lowercase())
        && last.chars().all(|c| c.is_ascii_alphanumeric());
    if NUMBERS.contains(&last) || !is_class || !(3..=24).contains(&last.len()) {
        return None;
    }
    // Interfaces: `IShellLinkW` is a shell link.
    let is_interface = last.starts_with('I')
        && last[1..].starts_with(|c: char| c.is_ascii_uppercase())
        && last[2..].starts_with(|c: char| c.is_ascii_lowercase());
    let last = match is_interface {
        true => last[1..].trim_end_matches(['W', 'A']),
        false => last,
    };
    // Classes begin with the initials of who made them, and some say more than anyone needs.
    let capitals = last.chars().take_while(char::is_ascii_uppercase).count();
    let last = &last[capitals.saturating_sub(1)..];
    let last = last.strip_suffix("Ref").unwrap_or(last);
    let last = last.strip_prefix("Mutable").unwrap_or(last);
    if last == "Type" {
        return Some("object".into());
    }
    let mut chars = last.chars();
    let first = chars.next()?.to_ascii_lowercase();
    Some(std::iter::once(first).chain(chars).collect())
}

/// What a message answers with: `componentsJoinedByString:` makes components.
fn from_selector(selector: &str) -> Option<&str> {
    const LINKS: [&str; 14] = [
        "With",
        "By",
        "From",
        "For",
        "Joined",
        "At",
        "In",
        "Of",
        "Using",
        "To",
        "And",
        "On",
        "Matching",
        "Containing",
    ];
    const VAGUE: [&str; 14] = [
        "init",
        "object",
        "value",
        "copy",
        "mutableCopy",
        "new",
        "alloc",
        "is",
        "array",
        "string",
        "dictionary",
        "data",
        "shared",
        "default",
    ];
    let name = selector.split(':').next()?;
    let is_end = |at: usize| {
        let rest = &name[at..];
        LINKS.iter().any(|link| {
            let after = rest.strip_prefix(link);
            after.is_some_and(|after| after.is_empty() || after.starts_with(char::is_uppercase))
        })
    };
    let end = (1..name.len()).find(|&at| name.is_char_boundary(at) && is_end(at));
    let name = &name[..end.unwrap_or(name.len())];
    (!VAGUE.contains(&name) && is_telling(name)).then_some(name)
}

fn is_telling(name: &str) -> bool {
    let is_plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.starts_with(|c: char| c.is_ascii_alphabetic());
    let is_made_up = [
        "field_", "param_", "method_", "arg_", "_pad", "vtable", "this", "result", "self",
    ];
    is_plain
        && (2..=24).contains(&name.len())
        && !is_made_up.iter().any(|prefix| name.starts_with(prefix))
}

struct Hints {
    /// Suggested names, best first, by current name.
    found: HashMap<String, Vec<(u8, String)>>,
    /// What messages answer with, by variable.
    answers: HashMap<String, HashSet<String>>,
}

impl Hints {
    fn add(&mut self, variable: &str, weight: u8, name: impl Into<String>) {
        let known = self.found.entry(variable.to_string()).or_default();
        known.push((weight, name.into()));
    }
}

fn is_variable(token: &CodeToken) -> bool {
    matches!(token.kind, TokenKind::Variable | TokenKind::Param)
}

/// Looks at how the code uses its variables.
fn read(tokens: &[&CodeToken], parameters: impl Fn(Address) -> Vec<String>) -> Hints {
    let mut hints = Hints {
        found: HashMap::new(),
        answers: HashMap::new(),
    };
    let text = |n: usize| tokens.get(n).map_or("", |t| t.text.trim());
    let mut zeroed: HashSet<&str> = HashSet::new();
    let mut counted: HashSet<&str> = HashSet::new();
    let mut indexes: HashSet<&str> = HashSet::new();
    for (n, token) in tokens.iter().enumerate() {
        let name = token.text.as_str();
        if is_variable(token) && text(n + 1) == "=" {
            // What follows, without casts.
            let mut at = n + 2;
            while text(at) == "(" {
                let close = (at..tokens.len().min(at + 12)).find(|&n| text(n) == ")");
                let is_cast = close.is_some_and(|close| {
                    tokens[at + 1..close]
                        .iter()
                        .all(|t| t.kind == TokenKind::Type || matches!(t.text.trim(), "*" | ""))
                });
                match close.filter(|_| is_cast) {
                    Some(close) => at = close + 1,
                    None => break,
                }
            }
            if text(at) == "0" || text(at) == "1" {
                zeroed.insert(name);
            }
            if text(at) == name && text(at + 1) == "+" && text(at + 2) == "1" {
                counted.insert(name);
            }
            if tokens
                .get(at)
                .is_some_and(|t| t.kind == TokenKind::Function)
            {
                let known = RESULTS
                    .iter()
                    .find(|(_, functions)| functions.contains(&text(at).trim_start_matches('_')));
                if let Some((result, _)) = known {
                    hints.add(name, 5, *result);
                }
                let selector = crate::objc::stub(text(at))
                    .map(|(selector, _)| selector)
                    .or_else(|| {
                        // `objc_msgSend(lines, "count")`
                        let end = tokens.len().min(at + 24);
                        let mut rest = (at..end).filter(|_| text(at) == "objc_msgSend");
                        let first = rest.find(|&n| tokens[n].kind == TokenKind::Text)?;
                        Some(text(first).trim_matches('"'))
                    });
                if let Some(result) = selector.and_then(from_selector) {
                    let answers = hints.answers.entry(name.to_string()).or_default();
                    answers.insert(result.to_string());
                }
            }
            // `size = list->size;`
            let arrow = (at..tokens.len().min(at + 12)).take_while(|&n| text(n) != ";");
            let last = arrow.last().unwrap_or(at);
            let is_path = tokens[at.min(tokens.len())..=last.min(tokens.len() - 1)]
                .iter()
                .all(|t| {
                    is_variable(t)
                        || t.kind == TokenKind::Field
                        || matches!(t.text.trim(), "->" | "." | "")
                });
            if is_path
                && tokens[last].kind == TokenKind::Field
                && is_telling(tokens[last].text.as_str())
            {
                hints.add(name, 4, tokens[last].text.clone());
            }
        }
        if is_variable(token) && text(n + 1) == "+=" && text(n + 2) == "1" {
            counted.insert(name);
        }
        if is_variable(token) && text(n + 1) == "]" && text(n.wrapping_sub(1)) == "[" {
            indexes.insert(name);
        }
        if token.kind == TokenKind::Function
            && text(n + 1) == "("
            && let Some(names) = token.target.map(&parameters)
        {
            arguments(tokens, n + 2, &names, &mut hints);
        }
    }
    for (name, answers) in std::mem::take(&mut hints.answers) {
        // Registers are used for one thing after the other.
        if answers.len() == 1 {
            hints
                .found
                .entry(name)
                .or_default()
                .extend(answers.into_iter().map(|answer| (4, answer)));
        }
    }
    for name in counted {
        if zeroed.contains(name) {
            let weight = if indexes.contains(name) { 6 } else { 3 };
            hints.add(name, weight, "i");
        }
    }
    hints
}

/// A variable that is passed on as it is gets the name of the parameter.
fn arguments(tokens: &[&CodeToken], mut at: usize, names: &[String], hints: &mut Hints) {
    let mut depth = 0;
    let mut index = 0;
    let mut start = at;
    while let Some(token) = tokens.get(at) {
        let text = token.text.trim();
        let ends = depth == 0 && matches!(text, "," | ")");
        if ends {
            let argument: Vec<&&CodeToken> = tokens[start..at]
                .iter()
                .filter(|t| !t.text.trim().is_empty())
                .collect();
            let argument = match argument[..] {
                [and, ref place @ ..] if and.text.trim() == "&" => place,
                ref all => all,
            };
            if let [only] = argument[..]
                && is_variable(only)
                && let Some(name) = names.get(index).filter(|name| is_telling(name))
            {
                hints.add(&only.text, 2, name.clone());
            }
            index += 1;
            start = at + 1;
        }
        match text {
            "(" | "[" => depth += 1,
            ")" | "]" if depth == 0 => return,
            ")" | "]" => depth -= 1,
            ";" => return,
            _ => {}
        }
        at += 1;
    }
}

/// Replaces automatic names, except those that someone chose. `parameters` gives the names of a
/// function's parameters.
pub fn improve(
    out: &mut Decompilation,
    chosen: &HashSet<String>,
    parameters: impl Fn(Address) -> Vec<String>,
) {
    let tokens: Vec<&CodeToken> = out
        .lines
        .iter()
        .flat_map(|line| &line.tokens)
        .filter(|token| token.kind != TokenKind::Comment && !token.text.trim().is_empty())
        .collect();
    let hints = read(&tokens, parameters);
    let is_open = |local: &&mut LocalVar| {
        local.name == local.original && is_automatic(&local.name) && !chosen.contains(&local.name)
    };
    let mut taken: HashSet<String> = RESERVED.iter().map(ToString::to_string).collect();
    for token in tokens {
        if matches!(
            token.kind,
            TokenKind::Variable
                | TokenKind::Param
                | TokenKind::Global
                | TokenKind::Function
                | TokenKind::Type
        ) && (!is_automatic(&token.text) || chosen.contains(&token.text))
        {
            taken.insert(token.text.clone());
        }
    }
    let mut names: HashMap<String, String> = HashMap::new();
    let mut number = 0;
    for local in out.locals.iter_mut().filter(is_open) {
        let mut found = hints.found.get(&local.name).cloned().unwrap_or_default();
        if local.name == "rethidden" {
            found.push((9, "result".into()));
        }
        // Memory with a structure in it is more than a buffer.
        if local.ty.trim_end_matches(['*', ' ']).starts_with("struct_") {
            found.retain(|(_, name)| name != "buffer");
        }
        if let Some(name) = from_type(&local.ty) {
            found.push((3, name));
        }
        // Names that several uses agree on come first.
        let mut best: Vec<(usize, String)> = Vec::new();
        for (weight, name) in found {
            let score = usize::from(weight) * 4;
            match best.iter_mut().find(|(_, known)| *known == name) {
                Some(known) => known.0 = known.0.max(score) + 1,
                None => best.push((score, name)),
            }
        }
        best.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let is_counter = best.first().is_some_and(|(_, name)| name == "i");
        let name = match best.into_iter().next() {
            Some(_) if is_counter && local.ty.contains('*') => None,
            Some((_, name)) if is_counter => {
                let mut counters = [name.as_str(), "j", "k", "m", "n"].into_iter();
                counters
                    .find(|name| !taken.contains(*name))
                    .map(String::from)
            }
            Some((_, name)) => {
                let mut options =
                    std::iter::once(name.clone()).chain((2..100).map(|n| format!("{name}{n}")));
                options.find(|name| !taken.contains(name))
            }
            None => None,
        };
        let name = match name {
            Some(name) => name,
            None if local.is_param => continue,
            None => loop {
                number += 1;
                let name = format!("v{number}");
                if !taken.contains(&name) {
                    break name;
                }
            },
        };
        taken.insert(name.clone());
        names.insert(local.name.clone(), name.clone());
        local.name = name;
    }
    for token in out.lines.iter_mut().flat_map(|line| &mut line.tokens) {
        if is_variable(token)
            && let Some(name) = names.get(&token.text)
        {
            token.text.clone_from(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_names_are_recognised() {
        for name in ["iVar1", "ppuVar12", "pPVar4", "auStack_40", "param_3"] {
            assert!(is_automatic(name), "{name}");
        }
        for name in ["myVar", "in_x8", "count", "Stack_10", "aVarious", "Var1"] {
            assert!(!is_automatic(name), "{name}");
        }
        assert_eq!(stem("puVar12"), Some("Var12"));
        assert_eq!(stem("auStack_40"), Some("Stack_40"));
        assert_eq!(stem("param_1"), None);
    }

    #[test]
    fn types_become_names() {
        assert_eq!(from_type("Person *").as_deref(), Some("person"));
        assert_eq!(
            from_type("net::HttpClient *").as_deref(),
            Some("httpClient")
        );
        assert_eq!(from_type("std::vector<int> *"), None);
        assert_eq!(from_type("FILE *").as_deref(), Some("file"));
        assert_eq!(from_type("Person **"), None);
        assert_eq!(from_type("int"), None);
    }
}
