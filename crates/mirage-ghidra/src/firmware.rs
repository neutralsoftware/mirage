//! Memory images without an executable header: plain bytes, Intel HEX, S-records and UF2.

use std::ops::Range;

use mirage_core::{Address, ArchKind};

use crate::image::Image;

pub struct Memory {
    pub base: Address,
    pub bytes: Vec<u8>,
    pub blocks: Vec<Range<Address>>,
    pub entry: Option<Address>,
}

/// Images this spread out are several memories. The part after such a gap is left out.
const LARGEST_GAP: u64 = 64 << 20;

pub fn read(bytes: &[u8], base: Address) -> Memory {
    let parsed = intel_hex(bytes)
        .or_else(|| s_records(bytes))
        .or_else(|| uf2(bytes));
    match parsed {
        Some((chunks, entry)) => join((chunks, entry)),
        None => Memory {
            base,
            blocks: std::iter::once(base..base + bytes.len() as u64).collect(),
            bytes: bytes.to_vec(),
            entry: None,
        },
    }
}

/// Whether the file says where its bytes go, so nobody has to be asked.
pub fn has_addresses(bytes: &[u8]) -> bool {
    intel_hex(bytes).is_some() || s_records(bytes).is_some() || uf2(bytes).is_some()
}

type Chunks = (Vec<(Address, Vec<u8>)>, Option<Address>);

fn join((mut chunks, entry): Chunks) -> Memory {
    chunks.sort_by_key(|chunk| chunk.0);
    let base = chunks.first().map_or(0, |chunk| chunk.0);
    let mut bytes = Vec::new();
    let mut blocks: Vec<Range<Address>> = Vec::new();
    for (address, data) in chunks {
        let end = base + bytes.len() as u64;
        if address > end + LARGEST_GAP {
            break;
        }
        let at = (address - base) as usize;
        bytes.resize(bytes.len().max(at + data.len()), 0);
        bytes[at..at + data.len()].copy_from_slice(&data);
        let stop = address + data.len() as u64;
        match blocks.last_mut() {
            Some(last) if address <= last.end + 64 => last.end = last.end.max(stop),
            _ => blocks.push(address..stop),
        }
    }
    Memory {
        base,
        bytes,
        blocks,
        entry,
    }
}

fn hex(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn lines(bytes: &[u8]) -> Option<impl Iterator<Item = &str>> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.lines().map(str::trim).filter(|line| !line.is_empty()))
}

fn intel_hex(bytes: &[u8]) -> Option<Chunks> {
    if bytes.first() != Some(&b':') {
        return None;
    }
    let (mut chunks, mut entry, mut upper) = (Vec::new(), None, 0);
    for line in lines(bytes)? {
        let record = hex(line.strip_prefix(':')?)?;
        let [len, high, low, kind, rest @ ..] = &record[..] else {
            return None;
        };
        let data = rest.get(..usize::from(*len))?;
        let number = || data.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
        match kind {
            0 => chunks.push((
                upper + (u64::from(*high) << 8 | u64::from(*low)),
                data.to_vec(),
            )),
            1 => break,
            2 => upper = number() << 4,
            4 => upper = number() << 16,
            5 => entry = Some(number()),
            _ => {}
        }
    }
    (!chunks.is_empty()).then_some((chunks, entry))
}

fn s_records(bytes: &[u8]) -> Option<Chunks> {
    if bytes.first() != Some(&b'S') || !bytes.get(1)?.is_ascii_digit() {
        return None;
    }
    let (mut chunks, mut entry) = (Vec::new(), None);
    for line in lines(bytes)? {
        let kind = *line.as_bytes().get(1)?;
        let record = hex(line.get(2..)?)?;
        let width = match kind {
            b'1' | b'9' => 2,
            b'2' | b'8' => 3,
            b'3' | b'7' => 4,
            _ => continue,
        };
        let address = record.get(1..=width)?;
        let address = address.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
        match kind {
            b'1'..=b'3' => {
                let data = record.get(1 + width..record.len() - 1)?;
                chunks.push((address, data.to_vec()));
            }
            _ => entry = Some(address).filter(|&address| address != 0),
        }
    }
    (!chunks.is_empty()).then_some((chunks, entry))
}

fn uf2(bytes: &[u8]) -> Option<Chunks> {
    if !bytes.starts_with(b"UF2\n") {
        return None;
    }
    let mut chunks = Vec::new();
    for block in bytes.as_chunks::<512>().0 {
        let word = |at: usize| u32::from_le_bytes(block[at..at + 4].try_into().expect("four"));
        let size = (word(16) as usize).min(476);
        // Blocks with this flag are not for the main memory.
        if word(8) & 1 == 0 {
            chunks.push((u64::from(word(12)), block[32..32 + size].to_vec()));
        }
    }
    (!chunks.is_empty()).then_some((chunks, None))
}

/// Handlers in the table that Cortex-M chips start from. The first one is the reset handler. Their
/// lowest bit is set, for Thumb code.
pub fn vectors(image: &Image) -> Vec<Address> {
    let base = image.info.image_base;
    if image.info.arch != ArchKind::Arm {
        return Vec::new();
    }
    let word = |n: u64| image.number(base + n * 4, 4);
    // The table begins with the initial stack pointer, in RAM.
    let has_stack =
        word(0).is_some_and(|sp| sp % 4 == 0 && (0x1000_0000..0x4000_0000).contains(&sp));
    if !has_stack {
        return Vec::new();
    }
    let mut out = Vec::new();
    for n in 1..256 {
        match word(n) {
            Some(0) if n < 16 => {}
            Some(at) if at & 1 == 1 && image.is_code(at & !1) => {
                if !out.contains(&at) {
                    out.push(at);
                }
            }
            _ => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_hex_files() {
        let text = b":020000040800F2\r\n:0401000001020304F1\n:0400000508000101ED\n:00000001FF\n";
        let memory = read(text, 0);
        assert_eq!(memory.base, 0x0800_0100);
        assert_eq!(memory.bytes, [1, 2, 3, 4]);
        assert_eq!(memory.entry, Some(0x0800_0101));
        let memory = read(b"S1070100AABBCCDDE9\nS9030000FC\n", 0);
        assert_eq!((memory.base, memory.bytes.len()), (0x100, 4));
        assert!(!has_addresses(b":nothing"));
    }

    #[test]
    fn plain_bytes_go_where_they_are_told() {
        let memory = read(&[1, 2, 3], 0x8000);
        assert_eq!(memory.blocks.len(), 1);
        assert_eq!(memory.blocks[0], 0x8000..0x8003);
    }
}
