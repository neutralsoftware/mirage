//! The disassembly as it is shown: operands with names, notes and the arrows of jumps.

use std::collections::HashMap;

use mirage_core::{Address, Flow, Instruction};

use crate::project::{NameKind, Project};
use crate::worker::Function;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Plain,
    Register,
    Number,
    Name(NameKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub tint: Tint,
    pub target: Option<Address>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Control,
    Stack,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub address: Address,
    pub size: u64,
    pub bytes: String,
    pub mnemonic: String,
    pub kind: Kind,
    pub operands: Vec<Piece>,
    pub arrows: String,
    /// What an operand refers to, such as the text of a string.
    pub note: Option<String>,
    /// The first instruction of a basic block that is jumped to.
    pub is_label: bool,
}

pub fn rows(function: &Function, project: &Project) -> Vec<Row> {
    let arrows = arrows(&function.instructions);
    let labels: std::collections::HashSet<Address> = function
        .flow
        .blocks
        .iter()
        .flat_map(|block| &block.successors)
        .filter_map(|&(to, _)| function.flow.blocks.get(to))
        .map(|block| block.start)
        .collect();
    function
        .instructions
        .iter()
        .zip(arrows)
        .map(|(instruction, arrows)| {
            let operands = pieces(&instruction.operands, |address| project.name(address));
            Row {
                address: instruction.address,
                size: instruction.bytes.len() as u64,
                bytes: instruction.hex_bytes(),
                mnemonic: instruction.mnemonic.to_ascii_lowercase(),
                kind: kind(instruction),
                note: note(instruction.address, &operands, project),
                operands,
                arrows,
                is_label: labels.contains(&instruction.address),
            }
        })
        .collect()
}

fn kind(instruction: &Instruction) -> Kind {
    match instruction.flow() {
        Flow::Next => match instruction.mnemonic.to_ascii_lowercase().as_str() {
            "push" | "pop" | "stp" | "ldp" | "leave" | "enter" => Kind::Stack,
            _ => Kind::Plain,
        },
        _ => Kind::Control,
    }
}

/// References the operands do not show, because an address is built up over several instructions.
fn note(from: Address, operands: &[Piece], project: &Project) -> Option<String> {
    project
        .program
        .xrefs
        .from_range(from, from + 1)
        .iter()
        .filter(|x| {
            !operands
                .iter()
                .any(|p| p.target == Some(x.to) && p.tint != Tint::Number)
        })
        .find_map(|x| project.name(x.to).map(|(name, _)| name))
}

/// Splits operands into words, replacing addresses by what they are called.
fn pieces(operands: &str, name: impl Fn(Address) -> Option<(String, NameKind)>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut rest = operands;
    while let Some(first) = rest.chars().next() {
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
        let len = if is_word(first) {
            rest.find(|c| !is_word(c)).unwrap_or(rest.len())
        } else {
            rest.find(is_word).unwrap_or(rest.len())
        };
        let (word, mut tail) = rest.split_at(len);
        let spaced;
        let word = if is_word(first) {
            word
        } else {
            // `],` and `+ -0x2c` as people write them.
            let commas = word.replace(", ", ",").replace(',', ", ");
            tail = if word.ends_with(',') {
                tail.trim_start()
            } else {
                tail
            };
            spaced = match commas.strip_suffix("+ -") {
                Some(before) => format!("{before}- "),
                None => commas,
            };
            &spaced
        };
        rest = tail;
        let number = word
            .strip_prefix("0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .or_else(|| word.parse().ok());
        out.push(match number {
            Some(value) if value >= 0x1000 => match name(value) {
                Some((text, kind)) => Piece {
                    text,
                    tint: Tint::Name(kind),
                    target: Some(value),
                },
                None => Piece {
                    text: word.into(),
                    tint: Tint::Number,
                    target: Some(value),
                },
            },
            Some(_) => Piece {
                text: word.into(),
                tint: Tint::Number,
                target: None,
            },
            None => Piece {
                text: word.to_ascii_lowercase(),
                tint: if is_word(first) && !is_size(word) {
                    Tint::Register
                } else {
                    Tint::Plain
                },
                target: None,
            },
        });
    }
    out
}

fn is_size(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "byte"
            | "word"
            | "dword"
            | "qword"
            | "xmmword"
            | "ymmword"
            | "ptr"
            | "lsl"
            | "lsr"
            | "asr"
            | "uxtw"
            | "sxtw"
            | "sxtx"
            | "uxtx"
    )
}

/// Draws jumps inside the function next to the code:
///
/// ```text
/// ╭──  jz    0x4
/// │    mov   eax, 1
/// ╰─▶  ret
/// ```
pub fn arrows(instructions: &[Instruction]) -> Vec<String> {
    const LANES: usize = 5;
    let at: HashMap<Address, usize> = instructions
        .iter()
        .enumerate()
        .map(|(n, i)| (i.address, n))
        .collect();
    let mut jumps: Vec<(usize, usize)> = instructions
        .iter()
        .enumerate()
        .filter_map(|(from, i)| match i.flow() {
            Flow::Jump(Some(to)) | Flow::Branch(Some(to)) => Some((from, *at.get(&to)?)),
            _ => None,
        })
        .filter(|(from, to)| from != to)
        .collect();
    // Short jumps stay close to the code. Those that find no lane are left out.
    jumps.sort_by_key(|(from, to)| from.abs_diff(*to));
    let mut busy: Vec<Vec<(usize, usize)>> = vec![Vec::new(); LANES];
    let mut placed = Vec::new();
    for (from, to) in jumps {
        let (low, high) = (from.min(to), from.max(to));
        let lane = (0..LANES).find(|&lane| busy[lane].iter().all(|&(a, b)| high < a || low > b));
        if let Some(lane) = lane {
            busy[lane].push((low, high));
            placed.push((lane, from, to));
        }
    }
    let used = placed.iter().map(|(lane, ..)| lane + 1).max().unwrap_or(0);
    if used == 0 {
        return vec![String::new(); instructions.len()];
    }
    let width = used + 2;
    let mut grid = vec![vec![' '; width]; instructions.len()];
    for &(lane, from, to) in &placed {
        let column = used - 1 - lane;
        for row in &mut grid[from.min(to) + 1..from.max(to)] {
            if row[column] == ' ' || row[column] == '─' {
                row[column] = '│';
            }
        }
    }
    for &(lane, from, to) in &placed {
        let column = used - 1 - lane;
        for (row, is_target) in [(from, false), (to, true)] {
            let is_top = row == from.min(to);
            let cells = &mut grid[row];
            cells[column] = match cells[column] {
                ' ' | '─' if is_top => '╭',
                ' ' | '─' => '╰',
                _ => '├',
            };
            for cell in &mut cells[column + 1..width] {
                if *cell == ' ' {
                    *cell = '─';
                }
            }
            if is_target {
                cells[width - 1] = '▶';
            }
        }
    }
    grid.into_iter()
        .map(|row| row.into_iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(rows: &[(&str, &str)]) -> Vec<Instruction> {
        rows.iter()
            .enumerate()
            .map(|(n, (mnemonic, operands))| Instruction {
                address: n as u64,
                bytes: vec![0],
                mnemonic: mnemonic.to_string(),
                operands: operands.to_string(),
                known_flow: None,
            })
            .collect()
    }

    #[test]
    fn draws_nested_jumps() {
        let rows = arrows(&code(&[
            ("jz", "0x5"),
            ("mov", "eax, 1"),
            ("jz", "0x4"),
            ("inc", "eax"),
            ("dec", "eax"),
            ("jmp", "0x1"),
            ("ret", ""),
        ]));
        let picture = rows.join("\n");
        // A lane is reused as soon as it is free again.
        assert_eq!(rows.len(), 7);
        assert!(rows[2].ends_with("╭──"), "\n{picture}");
        assert!(rows[4].ends_with("╰─▶"), "\n{picture}");
        assert!(rows[3].contains('│'), "\n{picture}");
        assert_eq!(rows[6].trim(), "", "\n{picture}");
        assert!(arrows(&code(&[("ret", "")]))[0].is_empty());
    }

    #[test]
    fn names_replace_addresses() {
        let name =
            |address| (address == 0x140001000).then(|| ("main".to_string(), NameKind::Function));
        let out = pieces("qword ptr [RIP+0x140001000], 0x10", name);
        let text: String = out.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(text, "qword ptr [rip+main], 0x10");
        let main = out.iter().find(|p| p.text == "main").unwrap();
        assert_eq!(main.target, Some(0x140001000));
        assert_eq!(out.last().unwrap().target, None);
        let text = |operands| {
            pieces(operands, |_| None)
                .iter()
                .map(|p| p.text.clone())
                .collect::<String>()
        };
        assert_eq!(text("RDX,[RBP + -0x2c]"), "rdx, [rbp - 0x2c]");
        assert_eq!(text("x0, x1,#0x10"), "x0, x1, #0x10");
        assert_eq!(text("R8,[RSP + 0x20],0x0"), "r8, [rsp + 0x20], 0x0");
    }
}
