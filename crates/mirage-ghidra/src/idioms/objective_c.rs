//! Messages the way people send them: `[note addLine:text]` instead of
//! `objc_msgSend$addLine:(note, text)`.

use std::collections::HashSet;

use mirage_core::{CodeLine, CodeToken, Decompilation, TokenKind};

use super::{matches, solid};
use crate::objc::{self, Metadata};

/// Lines get as long as they need to be, and are broken in the end.
const WIDTH: usize = 110;

pub(super) fn apply(out: &mut Decompilation, objc: &Metadata, is_class: &dyn Fn(&str) -> bool) {
    drop_checks(out);
    let mut dead = HashSet::new();
    for line in &mut out.lines {
        if line.tokens.iter().any(|t| t.kind == TokenKind::Comment) {
            continue;
        }
        constants(&mut line.tokens, objc);
        casts(&mut line.tokens, is_class);
        messages(&mut line.tokens, objc, &mut dead);
    }
    if !dead.is_empty() {
        drop_super(out, &dead);
    }
    let lines = std::mem::take(&mut out.lines);
    out.lines = lines.into_iter().flat_map(wrap).collect();
}

fn text(tokens: &[CodeToken], at: usize) -> &str {
    tokens.get(at).map_or("", |token| token.text.trim())
}

/// The name of the class whose object a token stands for.
fn class_of(token: &CodeToken) -> Option<&str> {
    let is_object = token.kind == TokenKind::Global;
    token.text.strip_prefix(objc::CLASS).filter(|_| is_object)
}

/// `&` in front of strings and classes, and selectors that look like text.
fn constants(tokens: &mut Vec<CodeToken>, objc: &Metadata) {
    let mut at = 0;
    while at < tokens.len() {
        let next = solid(tokens, at + 1).next();
        if text(tokens, at) == "&"
            && let Some(next) = next
            && (tokens[next].text.starts_with('@') || class_of(&tokens[next]).is_some())
        {
            tokens.drain(at..next);
        }
        let token = &mut tokens[at];
        for (name, value) in [("&__kCFBooleanTrue", "@YES"), ("&__kCFBooleanFalse", "@NO")] {
            if token.text == name {
                token.text = value.into();
            }
        }
        if token.kind == TokenKind::Text
            && let Some(selector) = token.target.and_then(|at| objc.selectors.get(&at))
        {
            token.text = format!("@selector({selector})");
        }
        at += 1;
    }
}

/// Any object can take the place of any other, so nobody writes these casts.
fn casts(tokens: &mut Vec<CodeToken>, is_class: &dyn Fn(&str) -> bool) {
    let mut at = 0;
    while at < tokens.len() {
        let pointer = matches(tokens, at, &["(", "*", "*", ")", "*"])
            .filter(|found| is_class(text(tokens, found[1])) && text(tokens, found[2]) == "*");
        let plain = matches(tokens, at, &["(", "*", ")", "*"]).filter(|found| {
            let name = text(tokens, found[1]);
            name == "id"
                || (["SEL", "Class", "CFStringRef"].contains(&name)
                    && tokens[found[3]].text.starts_with('@'))
                || (name == "Class" && class_of(&tokens[found[3]]).is_some())
        });
        let found = pointer.or(plain).filter(|found| found[0] == at);
        let Some(found) = found else {
            at += 1;
            continue;
        };
        let operand = found[found.len() - 1];
        let is_type = tokens[found[1]].kind == TokenKind::Type;
        // `((Note *)x)->count` needs it.
        let after: Vec<&str> = solid(tokens, operand + 1)
            .take(2)
            .map(|n| text(tokens, n))
            .collect();
        let is_needed = matches!(after[..], [")", "->" | "." | "["]);
        if is_type && !is_needed {
            tokens.drain(at..operand);
        } else {
            at += 1;
        }
    }
}

/// The arguments of the call at `open`, and where its closing bracket is.
fn arguments(tokens: &[CodeToken], open: usize) -> Option<(Vec<Vec<CodeToken>>, usize)> {
    let mut depth = 0;
    let mut out = vec![Vec::new()];
    for (n, token) in tokens.iter().enumerate().skip(open) {
        let is_plain = token.kind != TokenKind::Text;
        match token.text.trim() {
            "(" | "[" | "{" if is_plain => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            ")" | "]" | "}" if is_plain => {
                depth -= 1;
                if depth == 0 {
                    for part in &mut out {
                        trim(part);
                    }
                    out.retain(|part| !part.is_empty());
                    return Some((out, n));
                }
            }
            "," if depth == 1 => {
                out.push(Vec::new());
                continue;
            }
            _ => {}
        }
        out.last_mut()?.push(token.clone());
    }
    None
}

fn trim(tokens: &mut Vec<CodeToken>) {
    let is_space = |token: &CodeToken| token.text.trim().is_empty();
    while tokens.last().is_some_and(is_space) {
        tokens.pop();
    }
    let start = tokens.iter().take_while(|token| is_space(token)).count();
    tokens.drain(..start);
}

fn plain(text: &str) -> CodeToken {
    CodeToken::new(text, TokenKind::Plain)
}

/// Who a message goes to.
fn receiver(mut tokens: Vec<CodeToken>) -> Vec<CodeToken> {
    const OPERATORS: [&str; 9] = ["+", "-", "?", "=", "|", "&&", "||", "==", "!="];
    if let [only] = &mut tokens[..]
        && let Some(class) = class_of(only).map(ToString::to_string)
    {
        only.text = class;
        only.kind = TokenKind::Type;
        return tokens;
    }
    let is_whole = text(&tokens, 0) == "[";
    let is_sum = tokens
        .iter()
        .any(|token| OPERATORS.contains(&token.text.trim()));
    if is_sum && !is_whole {
        tokens.insert(0, plain("("));
        tokens.push(plain(")"));
    }
    tokens
}

/// Parts of selectors that take something other than an object.
const POINTERS: [&str; 6] = ["error:", "context:", "info:", "stop:", "pointer:", "bytes:"];

/// Classes that are passed on have to be asked for.
fn argument(mut tokens: Vec<CodeToken>) -> Vec<CodeToken> {
    if let [only] = &mut tokens[..] {
        if class_of(only).is_some() {
            return message(tokens, "class", Vec::new(), None);
        }
        only.text = match only.text.as_str() {
            "true" => "YES".into(),
            "false" => "NO".into(),
            text => text.to_string(),
        };
    }
    tokens
}

fn message(
    to: Vec<CodeToken>,
    selector: &str,
    arguments: Vec<Vec<CodeToken>>,
    target: Option<u64>,
) -> Vec<CodeToken> {
    let part = |text: &str| CodeToken {
        target,
        ..CodeToken::new(text, TokenKind::Function)
    };
    let mut out = vec![plain("[")];
    out.extend(receiver(to));
    out.push(plain(" "));
    if arguments.is_empty() {
        out.push(part(selector));
    }
    let mut parts = selector.split_inclusive(':');
    let mut given = "";
    for (n, tokens) in arguments.into_iter().enumerate() {
        match parts.next().filter(|part| part.ends_with(':')) {
            Some(name) => {
                if n > 0 {
                    out.push(plain(" "));
                }
                out.push(part(name));
                given = name;
            }
            // `stringWithFormat:` takes more than it has names for.
            None => out.push(plain(", ")),
        }
        let mut tokens = argument(tokens);
        if let [only] = &mut tokens[..]
            && only.text == "NULL"
            && !POINTERS
                .iter()
                .any(|name| given.to_lowercase().ends_with(name))
        {
            only.text = "nil".into();
        }
        out.extend(tokens);
    }
    out.push(plain("]"));
    out
}

/// Rewrites every call that sends a message. The last ones come first, as they can be arguments.
fn messages(tokens: &mut Vec<CodeToken>, objc: &Metadata, dead: &mut HashSet<String>) {
    for at in (0..tokens.len()).rev() {
        if tokens[at].kind != TokenKind::Function {
            continue;
        }
        let name = tokens[at].text.trim().to_string();
        let Some(open) = solid(tokens, at + 1).next() else {
            continue;
        };
        if text(tokens, open) != "(" || !name.starts_with("objc_") {
            continue;
        }
        let Some((mut parts, close)) = arguments(tokens, open) else {
            continue;
        };
        let sent = tokens[at].target;
        let target = |selector: &str| objc.only_method(selector).or(sent);
        let selector_in = |part: &[CodeToken]| match part {
            [only] => only
                .text
                .strip_prefix("@selector(")
                .and_then(|text| text.strip_suffix(')'))
                .map(ToString::to_string),
            _ => None,
        };
        if let Some((selector, Some(class))) = objc::stub(&name) {
            let class = CodeToken::new(format!("{}{class}", objc::CLASS), TokenKind::Global);
            let new = message(vec![class], selector, parts, target(selector));
            super::replace(tokens, at, close, new);
            continue;
        }
        if parts.is_empty() {
            continue;
        }
        let to = parts.remove(0);
        let new = match name.as_str() {
            "objc_msgSend" | "objc_msgSendSuper2" => {
                let Some(selector) = parts.first().and_then(|part| selector_in(part)) else {
                    continue;
                };
                parts.remove(0);
                let to = if name == "objc_msgSend" {
                    to
                } else {
                    // The first argument is a note of who sends the message on.
                    if let [and, place] = &to[..]
                        && and.text.trim() == "&"
                    {
                        dead.insert(place.text.clone());
                    }
                    vec![CodeToken::new("super", TokenKind::Keyword)]
                };
                message(to, &selector, parts, target(&selector))
            }
            "objc_alloc" => message(to, "alloc", parts, None),
            "objc_opt_new" => message(to, "new", parts, None),
            "objc_alloc_init" => {
                let made = message(to, "alloc", Vec::new(), None);
                message(made, "init", parts, None)
            }
            "objc_opt_class" => message(to, "class", parts, None),
            "objc_opt_isKindOfClass" => message(to, "isKindOfClass:", parts, None),
            "objc_opt_respondsToSelector" => message(to, "respondsToSelector:", parts, None),
            "objc_opt_self" if text(&to, 0).starts_with(objc::CLASS) => receiver(to),
            _ => match objc::stub(&name) {
                Some((selector, _)) => message(to, selector, parts, target(selector)),
                None => continue,
            },
        };
        super::replace(tokens, at, close, new);
    }
}

/// Before the last call of a function, programs for newer processors make sure that nobody changed
/// where it returns to. That has nothing to do with what the function does.
fn drop_checks(out: &mut Decompilation) {
    let holds = |line: &CodeLine, word: &str| line.tokens.iter().any(|t| t.text.trim() == word);
    let mut at = 0;
    let mut names = HashSet::new();
    while at < out.lines.len() {
        let line = &out.lines[at];
        let is_check = holds(line, "if") && holds(line, "unaff_x30") && holds(line, "0x3e");
        let ends = |line: &CodeLine| holds(line, "}") && line.indent == out.lines[at].indent;
        let end = (at..out.lines.len().min(at + 6))
            .skip(1)
            .find(|&n| ends(&out.lines[n]));
        let Some(end) = end.filter(|&end| {
            is_check && (at..end).any(|n| holds(&out.lines[n], "SoftwareBreakpoint"))
        }) else {
            at += 1;
            continue;
        };
        for token in out.lines.drain(at..=end).flat_map(|line| line.tokens) {
            if token.kind == TokenKind::Variable {
                names.insert(token.text);
            }
        }
    }
    if !names.is_empty() {
        drop_unused(out, &names);
    }
}

/// Removes the declarations of variables that nothing uses any more.
fn drop_unused(out: &mut Decompilation, names: &HashSet<String>) {
    let mut uses = std::collections::HashMap::new();
    let tokens = out.lines.iter().flat_map(|line| &line.tokens);
    for token in tokens.filter(|token| token.kind == TokenKind::Variable) {
        *uses.entry(token.text.clone()).or_insert(0) += 1;
    }
    let is_gone = |name: &String| names.contains(name) && uses.get(name).copied() == Some(1);
    out.lines.retain(|line| {
        let mut tokens = line.tokens.iter();
        !tokens.any(|token| token.kind == TokenKind::Variable && is_gone(&token.text))
    });
    out.locals.retain(|local| !is_gone(&local.name));
}

/// `[super init]` leaves behind the structure that was made for it.
fn drop_super(out: &mut Decompilation, dead: &HashSet<String>) {
    let sets = |line: &CodeLine| {
        let solid: Vec<&CodeToken> = line
            .tokens
            .iter()
            .filter(|t| !t.text.trim().is_empty())
            .collect();
        match solid[..] {
            [name, dot, field, equals, ..] => {
                dead.contains(&name.text)
                    && dot.text.trim() == "."
                    && matches!(field.text.as_str(), "receiver" | "super_class")
                    && equals.text.trim() == "="
            }
            _ => false,
        }
    };
    out.lines.retain(|line| !sets(line));
    drop_unused(out, dead);
}

/// Breaks a long line where it reads best: between arguments and parts of a selector.
fn wrap(line: CodeLine) -> Vec<CodeLine> {
    let length = |tokens: &[CodeToken]| -> usize {
        tokens.iter().map(|token| token.text.chars().count()).sum()
    };
    let mut out = Vec::new();
    let mut indent = line.indent;
    let mut rest = line.tokens;
    while indent + length(&rest) > WIDTH {
        let mut column = indent;
        let mut depth = 0usize;
        let mut best: Option<(usize, usize)> = None;
        for (n, token) in rest.iter().enumerate() {
            let is_plain = token.kind != TokenKind::Text;
            let word = token.text.trim();
            let is_part = n > 2
                && token.kind == TokenKind::Function
                && word.ends_with(':')
                && !matches!(text(&rest, n - 2), "[");
            let begins = is_part || matches!(word, "&&" | "||");
            if begins && n > 0 && best.is_none_or(|(_, known)| depth <= known) {
                best = Some((n, depth));
            }
            column += token.text.chars().count();
            if column > WIDTH && best.is_some() {
                break;
            }
            match word {
                "(" | "[" if is_plain => depth += 1,
                ")" | "]" if is_plain => depth = depth.saturating_sub(1),
                _ => {}
            }
            if word == "," && best.is_none_or(|(_, known)| depth <= known) {
                best = Some((n + 1, depth));
            }
        }
        let Some((at, _)) = best.filter(|(at, _)| *at < rest.len()) else {
            break;
        };
        let mut later = rest.split_off(at);
        trim(&mut later);
        trim(&mut rest);
        if let Some(last) = rest.last_mut() {
            last.text.truncate(last.text.trim_end().len());
        }
        out.push(CodeLine {
            indent,
            tokens: std::mem::replace(&mut rest, later),
        });
        indent = line.indent + 4;
    }
    out.push(CodeLine {
        indent,
        tokens: rest,
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(code: &str) -> Vec<CodeToken> {
        let words = code.split(' ').flat_map(|word| {
            let kind = match word {
                _ if word.starts_with("objc_") => TokenKind::Function,
                _ if word.starts_with(objc::CLASS) => TokenKind::Global,
                _ if word.starts_with(['@', '"']) => TokenKind::Text,
                "NSString" | "id" | "Note" => TokenKind::Type,
                _ if word.starts_with(|c: char| c.is_ascii_alphabetic()) => TokenKind::Variable,
                _ => TokenKind::Plain,
            };
            [CodeToken::new(word, kind), plain(" ")]
        });
        words.collect()
    }

    fn rewritten(code: &str) -> String {
        let mut out = Decompilation {
            lines: vec![CodeLine {
                indent: 0,
                tokens: tokens(code),
            }],
            ..Decompilation::default()
        };
        let is_class = |name: &str| ["NSString", "Note"].contains(&name);
        apply(&mut out, &Metadata::default(), &is_class);
        let lines: Vec<String> = out.lines.iter().map(CodeLine::text).collect();
        lines.join("\n").trim().to_string()
    }

    #[test]
    fn calls_become_messages() {
        assert_eq!(
            rewritten("objc_msgSend$addLine:from: ( note , objc_msgSend$text ( line ) , 3 ) ;"),
            "[note addLine:[line text] from:3] ;"
        );
        assert_eq!(
            rewritten("objc_msgSend$array ( & OBJC_CLASS_$_NSMutableArray ) ;"),
            "[NSMutableArray array] ;"
        );
        assert_eq!(
            rewritten("objc_msgSend$log: ( x , @\"a\" , b , true ) ;"),
            "[x log:@\"a\", b, YES] ;"
        );
        assert_eq!(
            rewritten("objc_msgSend ( x , @selector(count) ) ;"),
            "[x count] ;"
        );
        assert_eq!(
            rewritten("objc_opt_isKindOfClass ( x , & OBJC_CLASS_$_Note ) ;"),
            "[x isKindOfClass:[Note class]] ;"
        );
    }

    #[test]
    fn casts_between_objects_disappear() {
        assert_eq!(rewritten("a = ( NSString * ) b ;"), "a = b ;");
        assert_eq!(rewritten("a = ( id ) b ;"), "a = b ;");
        let needed = "a = ( ( Note * ) b ) -> count ;";
        assert_eq!(rewritten(needed), needed);
    }

    #[test]
    fn long_messages_are_broken_between_their_parts() {
        let long = "x".repeat(50);
        let code = format!("objc_msgSend$first:second:third: ( a , {long} , {long} , {long} ) ;");
        let lines = rewritten(&code);
        assert_eq!(lines.lines().count(), 3);
        assert!(lines.lines().nth(1).unwrap().starts_with("    second:"));
    }
}
