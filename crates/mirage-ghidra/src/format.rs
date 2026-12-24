//! Argument types from `printf` and `scanf` format strings.

use mirage_core::{CType, DataModel};

/// Types of the arguments that a format string consumes, or `None` when it cannot be trusted.
pub fn arguments(format: &str, is_scan: bool, model: DataModel) -> Option<Vec<CType>> {
    let int = |size, signed| CType::Int { size, signed };
    let mut out = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        if chars.next_if_eq(&'%').is_some() {
            continue;
        }
        let mut suppressed = false;
        // Flags, width and precision.
        while let Some(c) = chars.next_if(|c| {
            matches!(
                c,
                '-' | '+' | ' ' | '#' | '\'' | '.' | '*' | '$' | '0'..='9'
            )
        }) {
            match c {
                '*' if is_scan => suppressed = true,
                '*' => out.push(int(4, true)),
                '$' => return None, // Positional arguments can come in any order.
                _ => {}
            }
        }
        let mut length = String::new();
        while let Some(c) =
            chars.next_if(|c| matches!(c, 'h' | 'l' | 'j' | 'z' | 't' | 'L' | 'q' | 'w' | 'I'))
        {
            length.push(c);
            if c == 'I' {
                // Microsoft: `%I64d`.
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    length.push(digit);
                }
            }
        }
        let size = match length.as_str() {
            "hh" if is_scan => 1,
            "h" if is_scan => 2,
            "l" => model.long,
            "ll" | "j" | "q" | "I64" => 8,
            "z" | "t" | "I" => model.pointer,
            _ => 4,
        };
        let is_wide = matches!(length.as_str(), "l" | "w");
        let ty = match chars.next()? {
            'd' | 'i' => int(size, true),
            'u' | 'x' | 'X' | 'o' | 'b' => int(size, false),
            'c' if is_scan => CType::Char,
            'c' | 'C' => int(4, true),
            's' if is_wide => CType::WChar { size: model.wchar },
            'S' => CType::WChar { size: model.wchar },
            's' => CType::Char,
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' if is_scan && !is_wide => {
                CType::Float { size: 4 }
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' => match length.as_str() {
                "L" => return None,
                _ => CType::Float { size: 8 },
            },
            '@' => CType::named("id"),
            'p' => CType::Void.pointer_to(),
            'n' => int(4, true).pointer_to(),
            '[' if is_scan => {
                chars.next_if_eq(&'^');
                chars.next_if_eq(&']');
                chars.by_ref().find(|&c| c == ']')?;
                CType::Char
            }
            _ => return None,
        };
        let is_text = matches!(ty, CType::Char | CType::WChar { .. });
        if !suppressed {
            out.push(if is_scan || is_text {
                ty.pointer_to()
            } else {
                ty
            });
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(format: &str, is_scan: bool) -> Option<String> {
        let args = arguments(format, is_scan, DataModel::LP64)?;
        Some(
            args.iter()
                .map(|ty| ty.declare(""))
                .collect::<Vec<_>>()
                .join(", "),
        )
    }

    #[test]
    fn reads_formats() {
        assert_eq!(
            types("%s: %d x%u\n", false).unwrap(),
            "char *, int, uint32_t"
        );
        assert_eq!(
            types("%-*.*f 100%% %lx", false).unwrap(),
            "int, int, double, uint64_t"
        );
        assert_eq!(
            types("%d %31s %*d %lf %[^,]", true).unwrap(),
            "int *, char *, double *, char *"
        );
        assert_eq!(types("%2$s", false), None);
        assert_eq!(types("plain", false).unwrap(), "");
    }
}
