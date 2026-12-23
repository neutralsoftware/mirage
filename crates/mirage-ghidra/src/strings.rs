//! Finds text in data sections.

use std::collections::BTreeSet;

use mirage_core::{Address, StringInfo, TextEncoding};

use crate::image::Image;

const PACKED: usize = 256;
const SHORTEST: usize = 4;
const LONGEST: usize = 4096;

/// Tables that only contain text by accident, or names shown elsewhere.
const SKIPPED: [&str; 18] = [
    ".eh_frame",
    ".eh_frame_hdr",
    ".dynstr",
    ".dynsym",
    ".gnu.hash",
    ".hash",
    ".rela.dyn",
    ".rela.plt",
    ".rel.dyn",
    ".rel.plt",
    ".gnu.version",
    ".gnu.version_r",
    ".note.gnu.build-id",
    ".pdata",
    ".reloc",
    "__unwind_info",
    "__eh_frame",
    ".gcc_except_table",
];

/// `referenced` holds every address that code or data points to. Languages without terminators
/// pack their literals together, and those addresses are where one literal ends and another starts.
pub fn find(image: &Image, referenced: &BTreeSet<Address>) -> Vec<StringInfo> {
    let mut out = Vec::new();
    for section in &image.info.sections {
        let is_debug = section.name.starts_with(".debug") || section.name.starts_with("__debug");
        if section.is_executable
            || section.address == 0
            || is_debug
            || !section.is_readable
            || SKIPPED.contains(&section.name.as_str())
        {
            continue;
        }
        let data = image.slice(section.address);
        let len = usize::try_from(section.size).unwrap_or(0).min(data.len());
        narrow(section.address, &data[..len], referenced, &mut out);
        if image.is_pe() {
            wide(section.address, &data[..len], &mut out);
        }
    }
    // Two or three letters are as likely the low bytes of an address.
    out.retain(|s| {
        s.text.len() >= SHORTEST || {
            let size = image.pointer_size() as u64;
            let word = image.number(s.address - s.address % size, size as usize);
            !word.is_some_and(|value| image.is_mapped(value))
        }
    });
    out.sort_by_key(|s| s.address);
    out.dedup_by_key(|s| s.address);
    out
}

fn is_text(byte: u8) -> bool {
    matches!(byte, b' '..=b'~' | b'\t' | b'\n' | b'\r' | 0x1b)
}

fn narrow(base: Address, data: &[u8], referenced: &BTreeSet<Address>, out: &mut Vec<StringInfo>) {
    let mut at = 0;
    while at < data.len() {
        let len = text_len(&data[at..]);
        if len == 0 {
            at += 1;
            continue;
        }
        let end = at + len;
        let terminated = data.get(end) == Some(&0);
        // Short ones end where their zero is. References into the middle mean a shared ending,
        // while Go and Rust pack all of their text into one long run.
        let is_start = referenced.contains(&(base + at as u64));
        let is_packed = len > PACKED || !terminated;
        let mut cuts: Vec<usize> = referenced
            .range(base + at as u64 + 1..base + end as u64)
            .map(|&address| (address - base) as usize)
            // The byte of a number right before a text can look like its first letter.
            .filter(|cut| is_packed || (!is_start && cut - at < SHORTEST))
            .filter(|&cut| std::str::from_utf8(&data[at..cut]).is_ok())
            .collect();
        cuts.push(end);
        let mut start = at;
        for cut in cuts {
            let is_last = cut == end;
            // Unterminated runs are usually numbers that happen to be printable.
            let shortest = if is_last && terminated {
                SHORTEST
            } else {
                SHORTEST + 2
            };
            let is_known = referenced.contains(&(base + start as u64));
            if cut - start >= shortest || (is_known && terminated && cut - start >= 2) {
                let text = String::from_utf8_lossy(&data[start..cut.min(start + LONGEST)]);
                out.push(StringInfo {
                    address: base + start as u64,
                    size: (cut - start + usize::from(is_last && terminated)) as u64,
                    text: text.into_owned(),
                    encoding: TextEncoding::Utf8,
                });
            }
            start = cut;
        }
        at = end + 1;
    }
}

/// Length of the printable run at the start of `data`, including multi-byte characters.
fn text_len(data: &[u8]) -> usize {
    let mut at = 0;
    while at < data.len() {
        if is_text(data[at]) {
            at += 1;
            continue;
        }
        let width = match data[at] {
            0xc3..=0xdf => 2,
            0xe1..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => break,
        };
        // Only accept other scripts inside text that has already started.
        match data.get(at..at + width).map(std::str::from_utf8) {
            Some(Ok(_)) if at > 0 => at += width,
            _ => break,
        }
    }
    at
}

fn wide(base: Address, data: &[u8], out: &mut Vec<StringInfo>) {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let mut at = 0;
    while at < units.len() {
        let len = units[at..]
            .iter()
            .take_while(|&&unit| u8::try_from(unit).is_ok_and(is_text))
            .count();
        if len >= SHORTEST && units.get(at + len) == Some(&0) {
            out.push(StringInfo {
                address: base + at as u64 * 2,
                size: (len as u64 + 1) * 2,
                text: String::from_utf16_lossy(&units[at..at + len.min(LONGEST)]),
                encoding: TextEncoding::Utf16,
            });
        }
        at += len + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_packed_literals_at_references() {
        let split = |tail: &str| {
            let data = format!("warningfailure{tail}\0\u{1}\u{2}ok\0");
            let mut out = Vec::new();
            let referenced = BTreeSet::from([0x100, 0x107]);
            narrow(0x100, data.as_bytes(), &referenced, &mut out);
            out
        };
        let packed = split(&"!".repeat(PACKED));
        assert_eq!(packed[0].text, "warning");
        assert!(packed[1].text.starts_with("failure!"));
        assert_eq!(packed[1].size, 8 + PACKED as u64);
        // A short text that something points into is still one text.
        assert_eq!(split("")[0].text, "warningfailure");
    }

    #[test]
    fn reads_utf16() {
        let mut data: Vec<u8> = "Hello".encode_utf16().flat_map(u16::to_le_bytes).collect();
        data.extend([0, 0]);
        let mut out = Vec::new();
        wide(0, &data, &mut out);
        assert_eq!(out[0].text, "Hello");
        assert_eq!(out[0].size, 12);
    }
}
