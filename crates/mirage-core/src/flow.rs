//! Control flow recovered from disassembly text, shared by the listing, the graph and the engine.

use serde::{Deserialize, Serialize};

use crate::types::{Address, Instruction};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Flow {
    /// Continues with the next instruction.
    Next,
    Call(Option<Address>),
    Jump(Option<Address>),
    Branch(Option<Address>),
    /// Returns or traps.
    Stop,
}

impl Instruction {
    pub fn flow(&self) -> Flow {
        if let Some(flow) = self.known_flow {
            return flow;
        }
        let mnemonic = self.mnemonic.trim().to_ascii_lowercase();
        let target = || direct_target(&self.operands);
        match mnemonic.as_str() {
            "ret" | "retn" | "retq" | "retf" | "retaa" | "retab" | "iret" | "iretq" | "eret"
            | "eretaa" | "eretab" | "hlt" | "ud2" | "udf" | "blr.ret" => Flow::Stop,
            "jmp" | "jmpq" | "b" | "br" | "braa" | "brab" | "braaz" | "brabz" | "j" | "jr" => {
                Flow::Jump(target())
            }
            "bl" | "blr" | "blraa" | "blrab" | "blraaz" | "blrabz" | "jal" | "jalr" => {
                Flow::Call(target())
            }
            "cbz" | "cbnz" | "tbz" | "tbnz" | "loop" | "loope" | "loopne" | "beq" | "bne"
            | "blt" | "bge" | "bltu" | "bgeu" => Flow::Branch(target()),
            m if m.starts_with("call") => Flow::Call(target()),
            m if m.starts_with("b.") || m.starts_with('j') => Flow::Branch(target()),
            _ => Flow::Next,
        }
    }
}

/// The last immediate of the operands, unless the operand is a memory reference or register.
fn direct_target(operands: &str) -> Option<Address> {
    let last = operands.rsplit(',').next()?.trim();
    if last.contains('[') || last.contains('(') {
        return None;
    }
    let last = last.trim_start_matches('#');
    let hex = last
        .strip_prefix("0x")
        .or_else(|| last.strip_prefix("0X"))?;
    u64::from_str_radix(hex, 16).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeKind {
    Always,
    Taken,
    NotTaken,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub start: Address,
    /// Range into the instruction slice the graph was built from.
    pub instructions: std::ops::Range<usize>,
    /// Index of the successor block and how it is reached.
    pub successors: Vec<(usize, EdgeKind)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowGraph {
    pub blocks: Vec<Block>,
}

impl FlowGraph {
    pub fn build(instructions: &[Instruction]) -> Self {
        let index_of = |address: Address| {
            instructions
                .binary_search_by_key(&address, |i| i.address)
                .ok()
        };
        let mut leaders = std::collections::BTreeSet::new();
        if !instructions.is_empty() {
            leaders.insert(0);
        }
        for (at, instruction) in instructions.iter().enumerate() {
            match instruction.flow() {
                Flow::Jump(target) | Flow::Branch(target) => {
                    leaders.extend(target.and_then(index_of));
                    leaders.insert(at + 1);
                }
                Flow::Stop => {
                    leaders.insert(at + 1);
                }
                Flow::Next | Flow::Call(_) => {}
            }
        }
        leaders.remove(&instructions.len());

        let starts: Vec<usize> = leaders.into_iter().collect();
        let block_at = |instruction: usize| starts.binary_search(&instruction).ok();
        let mut blocks = Vec::with_capacity(starts.len());
        for (n, &start) in starts.iter().enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(instructions.len());
            let mut successors = Vec::new();
            let mut link = |to: Option<usize>, kind| {
                if let Some(to) = to {
                    successors.push((to, kind));
                }
            };
            match instructions[end - 1].flow() {
                Flow::Jump(target) => {
                    link(
                        target.and_then(index_of).and_then(block_at),
                        EdgeKind::Always,
                    );
                }
                Flow::Branch(target) => {
                    link(
                        target.and_then(index_of).and_then(block_at),
                        EdgeKind::Taken,
                    );
                    link(block_at(end), EdgeKind::NotTaken);
                }
                Flow::Next | Flow::Call(_) => link(block_at(end), EdgeKind::Always),
                Flow::Stop => {}
            }
            blocks.push(Block {
                start: instructions[start].address,
                instructions: start..end,
                successors,
            });
        }
        Self { blocks }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(rows: &[(u64, &str, &str)]) -> Vec<Instruction> {
        rows.iter()
            .map(|&(address, mnemonic, operands)| Instruction {
                address,
                bytes: vec![0],
                mnemonic: mnemonic.into(),
                operands: operands.into(),
                known_flow: None,
            })
            .collect()
    }

    #[test]
    fn classifies_both_architectures() {
        let flow = |m: &str, o: &str| listing(&[(0, m, o)])[0].flow();
        assert_eq!(flow("CALL", "0x401000"), Flow::Call(Some(0x401000)));
        assert_eq!(flow("CALL", "qword ptr [0x404000]"), Flow::Call(None));
        assert_eq!(flow("JNZ", "0x10"), Flow::Branch(Some(0x10)));
        assert_eq!(flow("JMP", "RAX"), Flow::Jump(None));
        assert_eq!(flow("tbz", "w8,#0x0,0x1000"), Flow::Branch(Some(0x1000)));
        assert_eq!(flow("b.eq", "0x1000"), Flow::Branch(Some(0x1000)));
        assert_eq!(flow("bl", "0x1000"), Flow::Call(Some(0x1000)));
        assert_eq!(flow("bic", "x0,x1,x2"), Flow::Next);
        assert_eq!(flow("ret", ""), Flow::Stop);
    }

    #[test]
    fn builds_a_diamond() {
        let code = listing(&[
            (0, "test", "eax,eax"),
            (1, "jz", "0x4"),
            (2, "mov", "eax,0x1"),
            (3, "jmp", "0x5"),
            (4, "mov", "eax,0x2"),
            (5, "ret", ""),
        ]);
        let graph = FlowGraph::build(&code);
        assert_eq!(graph.blocks.len(), 4);
        assert_eq!(
            graph.blocks[0].successors,
            vec![(2, EdgeKind::Taken), (1, EdgeKind::NotTaken)]
        );
        assert_eq!(graph.blocks[1].successors, vec![(3, EdgeKind::Always)]);
        assert_eq!(graph.blocks[2].successors, vec![(3, EdgeKind::Always)]);
        assert!(graph.blocks[3].successors.is_empty());
        assert!(FlowGraph::build(&[]).blocks.is_empty());
    }
}
