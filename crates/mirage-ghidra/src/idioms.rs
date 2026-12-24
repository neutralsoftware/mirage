//! Rewrites what the decompiler prints into what people write.

use mirage_core::{CodeLine, CodeToken, Decompilation, TokenKind};

use crate::objc::Metadata;

mod objective_c;

/// Positions of tokens that are more than space, from `start` on.
fn solid(tokens: &[CodeToken], start: usize) -> impl Iterator<Item = usize> {
    let later = tokens.iter().enumerate().skip(start);
    later
        .filter(|(_, token)| !token.text.trim().is_empty())
        .map(|(n, _)| n)
}

/// The next tokens, if they read like this. `*` stands for anything.
fn matches(tokens: &[CodeToken], start: usize, wanted: &[&str]) -> Option<Vec<usize>> {
    let found: Vec<usize> = solid(tokens, start).take(wanted.len()).collect();
    let is_match = found.len() == wanted.len()
        && found
            .iter()
            .zip(wanted)
            .all(|(&n, &want)| want == "*" || tokens[n].text.trim() == want);
    is_match.then_some(found)
}

fn replace(tokens: &mut Vec<CodeToken>, from: usize, to: usize, with: Vec<CodeToken>) {
    let address = tokens[from..=to].iter().find_map(|token| token.address);
    let with = with.into_iter().map(|mut token| {
        token.address = token.address.or(address);
        token
    });
    tokens.splice(from..=to, with);
}

fn is_value(token: &CodeToken) -> bool {
    matches!(
        token.kind,
        TokenKind::Variable | TokenKind::Param | TokenKind::Global
    )
}

/// Whether the token before is one that an operand can follow without changing its meaning.
fn begins_operand(tokens: &[CodeToken], at: usize) -> bool {
    let before = tokens[..at].iter().rfind(|t| !t.text.trim().is_empty());
    before.is_none_or(|token| ["(", "&&", "||", "=", "return", ","].contains(&token.text.trim()))
}

fn ends_operand(tokens: &[CodeToken], at: usize) -> bool {
    let after = solid(tokens, at + 1).next().map(|n| tokens[n].text.trim());
    after.is_none_or(|text| [")", "&&", "||", ";", ","].contains(&text))
}

/// Results and handles of Windows have their own way to say that something went wrong.
fn windows(tokens: &mut Vec<CodeToken>) {
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at].text.trim().is_empty() {
            at += 1;
            continue;
        }
        let call = |name: &str, value: CodeToken| {
            vec![
                CodeToken::new(name, TokenKind::Function),
                CodeToken::new("(", TokenKind::Plain),
                value,
                CodeToken::new(")", TokenKind::Plain),
            ]
        };
        if let Some(found) = matches(tokens, at, &["~", "S_OK", "<", "*"])
            && is_value(&tokens[found[3]])
            && begins_operand(tokens, at)
            && ends_operand(tokens, found[3])
        {
            let value = tokens[found[3]].clone();
            replace(tokens, at, found[3], call("SUCCEEDED", value));
        } else if let Some(found) = matches(tokens, at, &["*", "<", "S_OK"])
            && is_value(&tokens[at])
            && begins_operand(tokens, at)
            && ends_operand(tokens, found[2])
        {
            let value = tokens[at].clone();
            replace(tokens, at, found[2], call("FAILED", value));
        } else if let Some(found) = matches(tokens, at, &["(", "HANDLE", ")", "*"])
            && ["0xffffffffffffffff", "0xffffffff"].contains(&tokens[found[3]].text.trim())
        {
            let name = CodeToken::new("INVALID_HANDLE_VALUE", TokenKind::Number);
            replace(tokens, at, found[3], vec![name]);
        }
        at += 1;
    }
}

/// Which way of writing things a program follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    Plain,
    Windows,
    ObjectiveC,
}

pub fn apply(
    out: &mut Decompilation,
    dialect: Dialect,
    objc: &Metadata,
    is_class: &dyn Fn(&str) -> bool,
) {
    count_unreachable(out);
    if dialect == Dialect::ObjectiveC {
        objective_c::apply(out, objc, is_class);
    }
    for line in &mut out.lines {
        if dialect == Dialect::Windows {
            windows(&mut line.tokens);
        }
    }
}

/// One comment for all blocks that are left out, instead of one for each.
fn count_unreachable(out: &mut Decompilation) {
    let mut count = 0;
    out.lines.retain(|line| {
        let is_one = line.text().contains("WARNING: Removing unreachable block");
        count += usize::from(is_one);
        !is_one
    });
    let text = match count {
        0 => return,
        1 => "// One block that is never reached is left out".to_string(),
        n => format!("// {n} blocks that are never reached are left out"),
    };
    let line = CodeLine {
        indent: 0,
        tokens: vec![CodeToken::new(text, TokenKind::Comment)],
    };
    out.lines.insert(0, line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_blocks_are_counted() {
        let text = "// WARNING: Removing unreachable block (ram,0x10)\n\
                    // WARNING: Removing unreachable block (ram,0x20)\n\nint main(void)";
        let mut out = Decompilation::from_text(0, text);
        count_unreachable(&mut out);
        let lines: Vec<String> = out.lines.iter().map(CodeLine::text).collect();
        assert_eq!(
            lines,
            [
                "// 2 blocks that are never reached are left out",
                "",
                "int main(void)"
            ]
        );
    }

    fn tokens(text: &str) -> Vec<CodeToken> {
        let mut out = Vec::new();
        for word in text.split(' ') {
            let kind = match word {
                "hr" | "file" => TokenKind::Variable,
                _ => TokenKind::Plain,
            };
            out.push(CodeToken::new(word, kind));
            out.push(CodeToken::new(" ", TokenKind::Plain));
        }
        out
    }

    fn rewritten(text: &str) -> String {
        let mut tokens = tokens(text);
        windows(&mut tokens);
        tokens.iter().map(|token| token.text.as_str()).collect()
    }

    #[test]
    fn windows_results_are_tested_with_macros() {
        assert_eq!(rewritten("if ( ~ S_OK < hr )"), "if ( SUCCEEDED(hr) ) ");
        assert_eq!(rewritten("if ( hr < S_OK )"), "if ( FAILED(hr) ) ");
        let other = "if ( hr < S_OK + file ) ";
        assert_eq!(rewritten(other.trim_end()), other);
        let handle = "file == ( HANDLE ) 0xffffffffffffffff )";
        assert_eq!(rewritten(handle), "file == INVALID_HANDLE_VALUE ) ");
    }
}
