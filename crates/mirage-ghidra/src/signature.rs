//! Recognizes functions of static libraries inside stripped programs.
//!
//! A library file still has its names. What the compiler wrote for each function is the same once
//! it is linked, except for the places that the linker fills in, and the library lists those.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;

use mirage_core::Address;

use crate::image::Image;

const HEADER: &str = "mirage-signatures 1";
/// Shorter functions look alike.
const SHORTEST: usize = 16;
const FEWEST_KNOWN: usize = 12;
const HEAD: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Signature {
    name: String,
    size: usize,
    /// The first bytes, without those that linking changes.
    head: Vec<Option<u8>>,
    /// Parts that linking changes.
    holes: Vec<Range<usize>>,
    /// Checksum of everything else.
    sum: u64,
}

/// Signatures of one library.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Signatures {
    pub name: String,
    language: String,
    list: Vec<Signature>,
}

fn checksum(bytes: &[u8], holes: &[Range<usize>]) -> u64 {
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    let mut holes = holes.iter().peekable();
    for (n, &byte) in bytes.iter().enumerate() {
        while holes.next_if(|hole| hole.end <= n).is_some() {}
        let is_hole = holes.peek().is_some_and(|hole| hole.contains(&n));
        let byte = if is_hole { 0 } else { byte };
        sum = (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    sum
}

impl Signatures {
    /// `functions` gives the address, name and size of everything in a library.
    pub fn make(
        name: &str,
        image: &Image,
        functions: impl Iterator<Item = (Address, String, u64)>,
    ) -> Self {
        let mut list = Vec::new();
        for (address, name, size) in functions {
            let size = size as usize;
            let Some(bytes) = image.slice(address).get(..size) else {
                continue;
            };
            let end = address + size as u64;
            let first = image.patched.partition_point(|r| r.end <= address);
            let holes: Vec<Range<usize>> = image.patched[first..]
                .iter()
                .take_while(|r| r.start < end)
                .map(|r| {
                    let start = r.start.max(address) - address;
                    start as usize..(r.end.min(end) - address) as usize
                })
                .collect();
            let hidden: usize = holes.iter().map(Range::len).sum();
            if size < SHORTEST || size.saturating_sub(hidden) < FEWEST_KNOWN {
                continue;
            }
            let head = (0..size.min(HEAD))
                .map(|n| (!holes.iter().any(|hole| hole.contains(&n))).then_some(bytes[n]))
                .collect();
            list.push(Signature {
                name,
                size,
                head,
                sum: checksum(bytes, &holes),
                holes,
            });
        }
        list.sort_by(|a, b| (&a.name, a.size, a.sum).cmp(&(&b.name, b.size, b.sum)));
        list.dedup();
        Self {
            name: name.into(),
            language: image.info.language_id.clone(),
            list,
        }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn write(&self) -> String {
        let mut out = format!("{HEADER}\t{}\t{}\n", self.language, self.name);
        for s in &self.list {
            let head: String = s
                .head
                .iter()
                .map(|byte| byte.map_or_else(|| "..".into(), |b| format!("{b:02x}")))
                .collect();
            let holes: Vec<String> = s
                .holes
                .iter()
                .map(|hole| format!("{:x}+{:x}", hole.start, hole.len()))
                .collect();
            let _ = writeln!(
                out,
                "{:x}\t{:016x}\t{head}\t{}\t{}",
                s.size,
                s.sum,
                holes.join(","),
                s.name
            );
        }
        out
    }

    pub fn read(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let mut header = lines.next()?.split('\t');
        if header.next()? != HEADER {
            return None;
        }
        let hex = |text: &str| usize::from_str_radix(text, 16).ok();
        let entry = |line: &str| {
            let mut parts = line.splitn(5, '\t');
            let size = hex(parts.next()?)?;
            let sum = u64::from_str_radix(parts.next()?, 16).ok()?;
            let head = parts.next()?;
            let head = (0..head.len() / 2)
                .map(|n| {
                    let pair = head.get(n * 2..n * 2 + 2)?;
                    u8::from_str_radix(pair, 16).ok()
                })
                .collect();
            let holes = parts
                .next()?
                .split(',')
                .filter_map(|hole| {
                    let (start, len) = hole.split_once('+')?;
                    let start = hex(start)?;
                    Some(start..start.checked_add(hex(len)?)?)
                })
                .collect();
            let name = parts.next()?.to_string();
            Some(Signature {
                name,
                size,
                head,
                holes,
                sum,
            })
        };
        Some(Self {
            language: header.next()?.into(),
            name: header.next()?.into(),
            list: lines.filter_map(entry).collect(),
        })
    }
}

/// Reads every signature file in a folder. Unreadable ones are left out.
pub fn read_folder(folder: &Path) -> Vec<Signatures> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "sig"))
        .collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|path| Signatures::read(&std::fs::read_to_string(path).ok()?))
        .collect()
}

/// Names for the functions at `unnamed`: the name and the library it comes from.
pub fn recognize(
    libraries: &[Signatures],
    image: &Image,
    unnamed: impl Iterator<Item = Address>,
) -> BTreeMap<Address, (String, String)> {
    // The compiler specification at the end differs between ways to open the same code.
    let processor = |id: &str| id.rsplit_once(':').map(|(id, _)| id.to_string());
    let wanted = processor(&image.info.language_id);
    let mut by_start: HashMap<[u8; 4], Vec<(&Signature, &str)>> = HashMap::new();
    let mut others = Vec::new();
    for library in libraries {
        if processor(&library.language) != wanted {
            continue;
        }
        for signature in &library.list {
            let start: Option<Vec<u8>> = signature.head.iter().take(4).copied().collect();
            let found = (signature, library.name.as_str());
            match start.as_deref().and_then(|s| s.first_chunk::<4>()) {
                Some(start) => by_start.entry(*start).or_default().push(found),
                None => others.push(found),
            }
        }
    }
    let mut out = BTreeMap::new();
    if by_start.is_empty() && others.is_empty() {
        return out;
    }
    for address in unnamed {
        let code = image.slice(address);
        let candidates = code
            .first_chunk::<4>()
            .and_then(|start| by_start.get(start))
            .into_iter()
            .flatten()
            .chain(&others);
        let mut best: Option<(&Signature, &str)> = None;
        let mut is_clear = true;
        for &(signature, library) in candidates {
            let Some(bytes) = code.get(..signature.size) else {
                continue;
            };
            let same_head = signature
                .head
                .iter()
                .zip(bytes)
                .all(|(wanted, byte)| wanted.is_none_or(|wanted| wanted == *byte));
            if !same_head || checksum(bytes, &signature.holes) != signature.sum {
                continue;
            }
            match best {
                Some((known, _)) if known.size > signature.size => {}
                Some((known, _)) if known.size == signature.size => {
                    is_clear &= known.name == signature.name;
                }
                _ => {
                    best = Some((signature, library));
                    is_clear = true;
                }
            }
        }
        if let Some((signature, library)) = best.filter(|_| is_clear) {
            out.insert(address, (signature.name.clone(), library.to_string()));
        }
    }
    out
}
