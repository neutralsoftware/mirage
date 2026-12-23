//! Function names from Go's runtime table, which survives stripping.

use mirage_core::Address;

use crate::image::Image;

/// Start address and name of every Go function.
pub fn functions(image: &Image) -> Vec<(Address, String)> {
    let named = image.info.sections.iter().find(|s| {
        matches!(
            s.name.as_str(),
            ".gopclntab" | "__gopclntab" | ".data.rel.ro.gopclntab"
        )
    });
    let table = match named {
        Some(section) => Some(image.slice(section.address)),
        // Windows builds keep it inside `.rdata`.
        None => image
            .info
            .sections
            .iter()
            .find(|s| s.name == ".rdata")
            .and_then(|section| {
                let data = image.slice(section.address);
                let at = (0..data.len().saturating_sub(8))
                    .step_by(8)
                    .find(|&at| parse(image, &data[at..]).is_some())?;
                Some(&data[at..])
            }),
    };
    table
        .and_then(|table| parse(image, table))
        .unwrap_or_default()
}

fn parse(image: &Image, table: &[u8]) -> Option<Vec<(Address, String)>> {
    let word = |at: usize| Some(u32::from_le_bytes(table.get(at..at + 4)?.try_into().ok()?));
    let is_current = match word(0)? {
        0xffff_fff1 => true, // Go 1.20 and later.
        0xffff_fff0 => true, // Go 1.18.
        _ => false,
    };
    if !is_current || table.get(4..6)? != [0, 0] || !matches!(table.get(7)?, 4 | 8) {
        return None;
    }
    let size = usize::from(table[7]);
    let field = |n: usize| -> Option<u64> {
        let bytes = table.get(8 + n * size..8 + (n + 1) * size)?;
        Some(match size {
            4 => u64::from(u32::from_le_bytes(bytes.try_into().ok()?)),
            _ => u64::from_le_bytes(bytes.try_into().ok()?),
        })
    };
    let count = usize::try_from(field(0)?).ok()?;
    let names = usize::try_from(field(3)?).ok()?;
    let entries = usize::try_from(field(7)?).ok()?;
    if count == 0 || count > 2_000_000 {
        return None;
    }
    // Newer toolchains leave the text start out of the header. It is where Go's code begins.
    let text = match field(2)? {
        0 => {
            image
                .info
                .sections
                .iter()
                .find(|s| matches!(s.name.as_str(), ".text" | "__text"))?
                .address
        }
        address => address,
    };
    let mut out = Vec::with_capacity(count);
    for n in 0..count {
        let entry = word(entries + n * 8)?;
        let record = entries + word(entries + n * 8 + 4)? as usize;
        let name = names + word(record + 4)? as usize;
        let bytes = table.get(name..)?;
        let len = bytes.iter().take(512).position(|&b| b == 0)?;
        let address = text + u64::from(entry);
        if len > 0 && image.is_code(address) {
            out.push((address, String::from_utf8_lossy(&bytes[..len]).into_owned()));
        }
    }
    Some(out)
}
