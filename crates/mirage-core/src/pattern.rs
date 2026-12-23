//! Bytes as people write them: `48 8b ?? 05`, `90 90` or `"text"`.

/// Bytes to look for. Some of them, or halves of them, may be anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// Values, and which of their bits matter.
    parts: Vec<(u8, u8)>,
}

impl Pattern {
    /// Reads hexadecimal bytes with `?` for unknown digits, text in quotes, or text in quotes with
    /// an `L` in front for the two bytes per letter that Windows uses.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let quoted = |text: &str| Some(text.strip_prefix('"')?.strip_suffix('"')?.to_string());
        let exact = |bytes: Vec<u8>| bytes.into_iter().map(|b| (b, 0xff)).collect::<Vec<_>>();
        let parts = if let Some(text) = quoted(text) {
            exact(text.into_bytes())
        } else if let Some(text) = text.strip_prefix('L').and_then(quoted) {
            exact(text.encode_utf16().flat_map(u16::to_le_bytes).collect())
        } else {
            let mut parts = Vec::new();
            for word in text.split(|c: char| c.is_whitespace() || c == ',') {
                let word = word.strip_prefix("0x").unwrap_or(word);
                if word == "?" {
                    parts.push((0, 0));
                    continue;
                }
                let digits: Vec<char> = word.chars().collect();
                if !digits.len().is_multiple_of(2) {
                    return None;
                }
                for pair in digits.chunks(2) {
                    let (mut value, mut mask) = (0, 0);
                    for &digit in pair {
                        let known = match digit {
                            '?' => None,
                            digit => Some(digit.to_digit(16)? as u8),
                        };
                        value = value << 4 | known.unwrap_or(0);
                        mask = mask << 4 | if known.is_some() { 0xf } else { 0 };
                    }
                    parts.push((value, mask));
                }
            }
            parts
        };
        // Something has to be known, or everything would match.
        parts
            .iter()
            .any(|(_, mask)| *mask != 0)
            .then_some(Self { parts })
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The bytes themselves, if all of them are known.
    pub fn exact(&self) -> Option<Vec<u8>> {
        let parts = self.parts.iter();
        parts
            .map(|&(value, mask)| (mask == 0xff).then_some(value))
            .collect()
    }

    /// Where the pattern is found, in order. Finds may overlap.
    pub fn find_in<'a>(&'a self, bytes: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
        // Looking for one known byte first skips most of the rest quickly.
        let anchor = self.parts.iter().position(|(_, mask)| *mask == 0xff);
        let last = bytes.len().checked_sub(self.parts.len());
        let starts = last.map_or(0..0, |last| 0..last + 1);
        starts.filter(move |&at| {
            anchor.is_none_or(|n| bytes[at + n] == self.parts[n].0)
                && self
                    .parts
                    .iter()
                    .zip(&bytes[at..])
                    .all(|((value, mask), byte)| byte & mask == *value)
        })
    }
}

/// Bytes the way `Pattern` reads them.
pub fn hex(bytes: &[u8]) -> String {
    let words: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(pattern: &str, bytes: &[u8]) -> Vec<usize> {
        Pattern::parse(pattern).unwrap().find_in(bytes).collect()
    }

    #[test]
    fn finds_bytes_and_text() {
        let bytes = b"\x48\x8b\x05\x01abab\x48\x8bab";
        assert_eq!(found("48 8b", bytes), [0, 8]);
        assert_eq!(found("488b", bytes), [0, 8]);
        assert_eq!(found("48 8b ?? 01", bytes), [0]);
        assert_eq!(found("4? ? 05", bytes), [0]);
        assert_eq!(found("\"ab\"", bytes), [4, 6, 10]);
        assert_eq!(found("L\"a\"", b"xa\0a\0"), [1, 3]);
        assert!(found("01 02 03", b"\x01").is_empty());
    }

    #[test]
    fn refuses_what_is_not_bytes() {
        for text in ["", "??", "4", "zz", "48 8", "\"", "\"\""] {
            assert_eq!(Pattern::parse(text), None, "{text}");
        }
        assert_eq!(
            Pattern::parse("90 0x90").unwrap().exact(),
            Some(vec![0x90, 0x90])
        );
        assert_eq!(Pattern::parse("9? 90").unwrap().exact(), None);
        assert_eq!(hex(&[1, 0xab]), "01 ab");
    }
}
