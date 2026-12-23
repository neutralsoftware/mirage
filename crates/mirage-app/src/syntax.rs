use crate::theme::*;
use gpui::{HighlightStyle, Rgba, StyledText};
use std::ops::Range;

fn color(word: &str, rest: &str, asm: bool) -> Rgba {
    if word.as_bytes()[0].is_ascii_digit() {
        return C_NUMBER;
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
            return C_KEYWORD;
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
            return C_TYPE;
        }
        return C_STRING;
    }
    match word {
        "if" | "else" | "return" | "goto" | "while" | "for" | "do" | "switch" | "case"
        | "default" | "break" | "continue" | "sizeof" | "typedef" | "const" | "static"
        | "volatile" | "struct" | "union" | "enum" => C_KEYWORD,
        "true" | "false" | "NULL" => C_NUMBER,
        "void" | "long" | "short" | "signed" | "unsigned" | "char" | "bool" | "byte" | "word"
        | "dword" | "qword" | "double" | "size_t" => C_TYPE,
        _ if word.ends_with("_t")
            || ["int", "uint", "float", "undefined", "xunknown"]
                .contains(&word.trim_end_matches(|c: char| c.is_ascii_digit())) =>
        {
            C_TYPE
        }
        _ if rest.trim_start().starts_with('(') => C_STRING,
        _ if word.starts_with("param_") => MNEM_DEFAULT,
        _ => TEXT_PRIMARY,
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
            C_COMMENT
        } else if s.starts_with("//") || (asm && first == ';') {
            i = line.len();
            C_COMMENT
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
            C_STRING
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
                MNEM_CTRL
            } else {
                TEXT_SECONDARY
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
            .any(|(r, c)| &s[r.clone()] == "0x42" && *c == C_NUMBER)
    );
    assert_eq!(spans("end */ return", false, &mut block)[1].1, C_KEYWORD);
    assert!(!block);
    let asm = spans("RAX, [x2,#0x80]", true, &mut block);
    assert_eq!(asm[0].1, C_TYPE);
    assert_eq!(asm[3].1, C_TYPE);
    assert_eq!(asm[6].1, C_NUMBER);
}
