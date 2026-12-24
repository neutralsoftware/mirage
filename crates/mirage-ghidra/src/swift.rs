//! Names of Swift functions, as people write them: without modules and types.

/// Short forms of what the full name says about where a function comes from.
const PREFIXES: [(&str, &str); 6] = [
    ("reabstraction thunk helper ", "thunk "),
    ("partial apply forwarder for ", "partial apply for "),
    ("dispatch thunk of ", "dispatch "),
    ("@objc ", "@objc "),
    ("merged ", ""),
    ("outlined ", "outlined "),
];

/// The operations that the runtime needs for every type.
const WITNESSES: [(&str, &str); 16] = [
    ("wCP", "initializeBufferWithCopyOfBuffer"),
    ("wxx", "destroy"),
    ("wcp", "initializeWithCopy"),
    ("wca", "assignWithCopy"),
    ("wtk", "initializeWithTake"),
    ("wta", "assignWithTake"),
    ("wet", "getEnumTagSinglePayload"),
    ("wst", "storeEnumTagSinglePayload"),
    ("wug", "getEnumTag"),
    ("wup", "destructiveProjectEnumData"),
    ("wui", "destructiveInjectEnumTag"),
    ("wTK", "initializeBufferWithTakeOfBuffer"),
    ("WOh", "outlined destroy"),
    ("WOe", "outlined release"),
    ("MF", "field descriptor"),
    ("MB", "builtin descriptor"),
];

pub fn is_swift(symbol: &str) -> bool {
    ["$s", "$S", "$e", "_T0"]
        .iter()
        .any(|prefix| symbol.starts_with(prefix))
}

/// The readable name of a symbol, or `None` when it is not one of Swift.
pub fn readable(symbol: &str) -> Option<String> {
    if !is_swift(symbol) {
        return None;
    }
    let full = |symbol: &str| {
        let name = demangler::swift::parse(symbol.as_bytes(), demangler::Budget::default());
        name.ok().map(|name| name.to_string())
    };
    if let Some(name) = full(symbol) {
        return Some(shorten(&name));
    }
    let (end, operation) = WITNESSES.iter().find(|(end, _)| symbol.ends_with(end))?;
    let ty = symbol.get(..symbol.len() - end.len())?;
    let described = full(&format!("{ty}Mn"))?;
    let name = described.rsplit(" for ").next()?;
    Some(format!("{operation} for {}", shorten(name)))
}

/// Where the brackets that open at the start of `text` are closed.
fn closing(text: &str) -> usize {
    let mut depth = 0i32;
    let mut before = ' ';
    for (n, c) in text.char_indices() {
        match c {
            '(' | '[' | '<' => depth += 1,
            '>' if before == '-' => {}
            ')' | ']' | '>' => depth -= 1,
            _ => {}
        }
        before = c;
        if depth == 0 {
            return n + c.len_utf8();
        }
    }
    text.len()
}

/// The length of a type, which ends where the sentence goes on.
fn type_length(text: &str) -> usize {
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with(" in ") || rest.starts_with(" with unmangled") {
            return at;
        }
        if rest.starts_with(['(', '[', '<']) {
            at += closing(rest);
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    at
}

/// How far it is to the bracket that closes what `text` is in.
fn enclosed_length(text: &str) -> usize {
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if rest.starts_with(['(', '[', '<']) {
            at += closing(rest);
        } else if rest.starts_with("->") {
            at += 2;
        } else if rest.starts_with([')', ']', '>']) {
            return at;
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    at
}

/// `(windowId: UInt32, Int)` becomes `(windowId:_:)`.
fn labels(arguments: &str) -> String {
    let inner = &arguments[1..arguments.len() - 1];
    if inner.is_empty() {
        return "()".into();
    }
    let mut out = String::from("(");
    let mut at = 0;
    let mut start = 0;
    let mut add = |part: &str| {
        let label = part.trim_start().split_once(": ").map(|(label, _)| label);
        let is_name = |label: &&str| label.chars().all(|c| c.is_alphanumeric() || c == '_');
        out.push_str(label.filter(is_name).unwrap_or("_"));
        out.push(':');
    };
    while at < inner.len() {
        let rest = &inner[at..];
        if rest.starts_with(['(', '[', '<']) {
            at += closing(rest);
            continue;
        }
        if rest.starts_with(", ") {
            add(&inner[start..at]);
            start = at + 2;
        }
        at += rest.chars().next().map_or(1, char::len_utf8);
    }
    add(&inner[start..]);
    out.push(')');
    out
}

fn shorten(full: &str) -> String {
    let mut plain = full.to_string();
    for attribute in [" @Swift.MainActor", " @MainActor", " @Sendable"] {
        plain = plain.replace(attribute, "");
    }
    while let Some(start) = plain.find("(extension in ") {
        let end = plain[start..]
            .find("):")
            .map_or(plain.len(), |n| start + n + 2);
        plain.replace_range(start..end, "");
    }
    let mut text = plain.as_str();
    // Asynchronous functions are split wherever they wait.
    if text.starts_with('(')
        && let Some((_, function)) = text.split_once(" resume partial function for ")
    {
        text = function;
    }
    let mut out = String::new();
    loop {
        if let Some((old, new)) = PREFIXES.iter().find(|(old, _)| text.starts_with(old)) {
            out.push_str(new);
            text = &text[old.len()..];
            continue;
        }
        // `generic specialization <Int> of f` is one version of `f`.
        let special = [
            "generic ",
            "function signature ",
            "generic not re-abstracted ",
        ]
        .iter()
        .find_map(|kind| text.strip_prefix(kind)?.strip_prefix("specialization "));
        match special {
            Some(rest) if rest.starts_with('<') => {
                let rest = &rest[closing(rest)..];
                if !out.ends_with("specialized ") {
                    out.push_str("specialized ");
                }
                text = rest.strip_prefix(" of ").unwrap_or(rest);
            }
            _ => break,
        }
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let before = text[..at].chars().next_back();
        if rest.starts_with(" with unmangled suffix") {
            break;
        }
        // `<A where A: Hashable>`
        if rest.starts_with(" where ") && out.contains('<') {
            at += enclosed_length(rest);
            continue;
        }
        if rest.starts_with(" in ")
            && rest[4..].chars().all(is_word)
            && [
                "protocol ",
                "lazy ",
                "reflection ",
                "instantiation ",
                "associated ",
                "base ",
            ]
            .iter()
            .any(|kind| text.starts_with(kind))
        {
            break;
        }
        // The type of a property, or the protocol of a conformance.
        let is_dictionary = text[..at].matches('[').count() > text[..at].matches(']').count();
        if rest.starts_with(" : ") && !is_dictionary {
            at += type_length(rest);
            // Which module says so does not matter.
            if text[at..].starts_with(" in ") && text[..at].contains(" in conformance ") {
                break;
            }
            continue;
        }
        // Private names say which file they are from.
        if let Some((name, file)) = rest.strip_prefix('(').and_then(|r| r.split_once(" in _"))
            && name.chars().all(is_word)
            && file.starts_with(|c: char| c.is_ascii_hexdigit())
        {
            out.push_str(name);
            at += closing(rest);
            continue;
        }
        let before = out.chars().next_back().or(before);
        if rest.starts_with('(') && before.is_some_and(|c| is_word(c) || c == '>' || c == ' ') {
            let end = closing(rest);
            let after = &rest[end..];
            let returns = [" async", " throws", " -> "]
                .iter()
                .any(|next| after.starts_with(next));
            let is_closure = before == Some(' ') && returns;
            if is_closure || before != Some(' ') {
                match is_closure {
                    true => _ = out.pop(),
                    false => out.push_str(&labels(&rest[..end])),
                }
                at += end;
                if returns {
                    at += type_length(after);
                }
                continue;
            }
        }
        if rest.starts_with(is_word) && !before.is_some_and(|c| is_word(c) || c == '.') {
            let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            let word = &rest[..end];
            // Paths begin with a module. `A.Element` is a type of a type.
            let is_path = rest[end..]
                .strip_prefix('.')
                .is_some_and(|rest| rest.starts_with(|c: char| is_word(c) || c == '('));
            if is_path && word.len() > 1 {
                at += end + 1;
                let rest = &text[at..];
                let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
                out.push_str(&rest[..end]);
                at += end;
            } else {
                out.push_str(word);
                at += end;
            }
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        at += c.len_utf8();
    }
    match out.trim() {
        "" | "specialized" => full.to_string(),
        name => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_modules_and_types() {
        let cases = [
            (
                "static AppBundle.MacWindow.getOrRegister(windowId: Swift.UInt32, macApp: AppBundle.MacApp) async throws -> AppBundle.MacWindow",
                "static MacWindow.getOrRegister(windowId:macApp:)",
            ),
            (
                "closure #1 (_RopeModule.Rope<A>) -> Swift.Int in _RopeModule.Rope._Node.prepare(inout _RopeModule._RopePath<A.Summary>) -> Swift.Int",
                "closure #1 in Rope._Node.prepare(_:)",
            ),
            (
                "protocol witness for Swift.Hashable.hashValue.getter : Swift.Int in conformance AppBundle.KnownBundleId : Swift.Hashable in AppBundle",
                "protocol witness for Hashable.hashValue.getter in conformance KnownBundleId",
            ),
            (
                "generic specialization <A, B> of Swift._NativeDictionary._insert(at: Swift._HashTable.Bucket, value: __owned B) -> ()",
                "specialized _NativeDictionary._insert(at:value:)",
            ),
            (
                "nominal type descriptor for BitCollections.BitSet.Iterator",
                "nominal type descriptor for BitSet.Iterator",
            ),
        ];
        for (full, short) in cases {
            assert_eq!(shorten(full), short);
        }
    }

    #[test]
    fn symbols_are_read() {
        let name = |symbol| readable(symbol).unwrap_or_default();
        assert_eq!(
            name("$s9AppBundle12SplitCommandVwca"),
            "assignWithCopy for SplitCommand"
        );
        assert_eq!(name("$s4main3addyS2i_SitF"), "add(_:_:)");
        assert_eq!(readable("_ZN3foo3barEv"), None);
    }
}
