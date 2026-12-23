use crate::theme::*;
use gpui::{HighlightStyle, Rgba, StyledText};
use std::ops::Range;

fn color(word: &str, rest: &str, asm: bool) -> Rgba {
    if word.as_bytes()[0].is_ascii_digit() {
        return c_number();
    }
    if asm {
        let w = word.to_ascii_lowercase();
        if matches!(
            w.as_str(),
            "ptr"
                | "byte"
                | "word"
                | "dword"
                | "qword"
                | "xmmword"
                | "offset"
                | "lsl"
                | "lsr"
                | "asr"
        ) {
            return c_keyword();
        }
        if matches!(
            w.as_str(),
            "sp" | "pc"
                | "fp"
                | "lr"
                | "xzr"
                | "wzr"
                | "rip"
                | "eip"
                | "cs"
                | "ds"
                | "fs"
                | "gs"
                | "sil"
                | "dil"
                | "bpl"
                | "spl"
        ) || matches!(
            w.trim_start_matches(['r', 'e']),
            "ax" | "bx"
                | "cx"
                | "dx"
                | "si"
                | "di"
                | "bp"
                | "sp"
                | "ah"
                | "al"
                | "bl"
                | "bh"
                | "cl"
                | "ch"
                | "dl"
                | "dh"
        ) || ["x", "w", "r", "v", "s", "d", "q", "xmm", "ymm", "zmm"]
            .iter()
            .any(|p| {
                w.strip_prefix(p)
                    .is_some_and(|s| s.trim_end_matches(['b', 'd', 'w']).parse::<u8>().is_ok())
            })
        {
            return c_type();
        }
        return c_string();
    }
    match word {
        "if" | "else" | "return" | "goto" | "while" | "for" | "do" | "switch" | "case"
        | "default" | "break" | "continue" | "sizeof" | "typedef" | "const" | "static"
        | "volatile" | "struct" | "union" | "enum" => c_keyword(),
        "true" | "false" | "NULL" => c_number(),
        "void" | "long" | "short" | "signed" | "unsigned" | "char" | "bool" | "byte" | "word"
        | "dword" | "qword" | "double" | "size_t" => c_type(),
        _ if word.ends_with("_t")
            || ["int", "uint", "float", "undefined", "xunknown"]
                .contains(&word.trim_end_matches(|c: char| c.is_ascii_digit())) =>
        {
            c_type()
        }
        _ if rest.trim_start().starts_with('(') => c_string(),
        _ if word.starts_with("param_") => mnem_default(),
        _ => text_primary(),
    }
}

fn spans(line: &str, asm: bool, block: &mut bool) -> Vec<(Range<usize>, Rgba)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let start = i;
        let s = &line[i..];
        let first = s.chars().next().unwrap();
        let shade = if *block || s.starts_with("/*") {
            let offset = if *block { 0 } else { 2 };
            if let Some(end) = s[offset..].find("*/") {
                i += offset + end + 2;
                *block = false
            } else {
                i = line.len();
                *block = true
            }
            c_comment()
        } else if s.starts_with("//") || (asm && first == ';') {
            i = line.len();
            c_comment()
        } else if matches!(first, '"' | '\'') {
            i += 1;
            let mut escaped = false;
            for c in s[1..].chars() {
                i += c.len_utf8();
                if !escaped && c == first {
                    break;
                }
                escaped = !escaped && c == '\\';
            }
            c_string()
        } else if first.is_alphanumeric() || first == '_' {
            i += s
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(s.len());
            color(&line[start..i], &line[i..], asm)
        } else {
            i += first.len_utf8();
            if first.is_whitespace() {
                continue;
            }
            if "+-*/%=!&|^<>~?".contains(first) {
                mnem_ctrl()
            } else {
                text_secondary()
            }
        };
        out.push((start..i, shade));
    }
    out
}

pub fn highlight(line: String, asm: bool, block: &mut bool) -> StyledText {
    let styles = spans(&line, asm, block).into_iter().map(|(range, c)| {
        (
            range,
            HighlightStyle {
                color: Some(c.into()),
                ..Default::default()
            },
        )
    });
    StyledText::new(line).with_highlights(styles)
}

#[test]
fn mixed_tokens() {
    let mut block = false;
    let s = "if (f(\"é//\", 0x42)) /* x";
    let parts = spans(s, false, &mut block);
    assert!(block);
    assert!(
        parts
            .iter()
            .any(|(r, c)| &s[r.clone()] == "0x42" && *c == c_number())
    );
    assert_eq!(spans("end */ return", false, &mut block)[1].1, c_keyword());
    assert!(!block);
    let asm = spans("RAX, [x2,#0x80]", true, &mut block);
    assert_eq!(asm[0].1, c_type());
    assert_eq!(asm[3].1, c_type());
    assert_eq!(asm[6].1, c_number());
}
