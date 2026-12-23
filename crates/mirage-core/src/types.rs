use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type Address = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinaryFormat {
    Elf32,
    Elf64,
    Pe32,
    Pe64,
    MachO32,
    MachO64,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArchKind {
    X86,
    X86_64,
    Arm,
    Aarch64,
    Mips,
    PowerPc,
    Riscv32,
    Riscv64,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallingConventionHint {
    Win64,
    SysVAmd64,
    Aapcs64,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionInfo {
    pub name: String,
    pub address: Address,
    pub size: u64,
    pub is_executable: bool,
    pub is_readable: bool,
    pub is_writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryInfo {
    pub path: String,
    pub binary_hash: String,
    pub format: BinaryFormat,
    pub arch: ArchKind,
    pub language_id: String,
    pub image_base: Address,
    pub entry_point: Option<Address>,
    pub is_stripped: bool,
    pub sections: Vec<SectionInfo>,
    /// Where names, types and lines came from, such as `DWARF, 214 functions`.
    #[serde(default)]
    pub debug_info: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FunctionOrigin {
    DebugInfo,
    SymbolTable,
    DynamicSymbol,
    ImportStub,
    ExportTable,
    Discovered,
    EntryFallback,
    Requested,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionInfo {
    pub address: Address,
    pub name: String,
    pub raw_symbol: Option<String>,
    pub size_hint: Option<u64>,
    pub origin: FunctionOrigin,
    /// Prototype known from debug information, a library header or the user.
    #[serde(default)]
    pub signature: Option<String>,
    /// Library an imported function comes from.
    #[serde(default)]
    pub library: Option<String>,
    /// A clue about an unnamed function, such as a string it uses.
    #[serde(default)]
    pub hint: Option<String>,
}

impl FunctionInfo {
    pub fn new(address: Address, name: impl Into<String>, origin: FunctionOrigin) -> Self {
        Self {
            address,
            name: name.into(),
            raw_symbol: None,
            size_hint: None,
            origin,
            signature: None,
            library: None,
            hint: None,
        }
    }

    /// Whether the name was made up from the address.
    pub fn is_auto_named(&self) -> bool {
        is_auto_name(&self.name)
    }
}

pub fn is_auto_name(name: &str) -> bool {
    ["sub_", "FUN_", "func_0x", "entry_"].iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instruction {
    pub address: Address,
    pub bytes: Vec<u8>,
    pub mnemonic: String,
    pub operands: String,
}

impl Instruction {
    pub fn hex_bytes(&self) -> String {
        let mut out = String::with_capacity(self.bytes.len().saturating_mul(3));
        for (i, byte) in self.bytes.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let _ = write!(out, "{byte:02x}");
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CallEdge {
    pub caller: Address,
    pub callee: Address,
    pub call_site: Address,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallGraph {
    pub edges: Vec<CallEdge>,
}

impl CallGraph {
    pub fn new(mut edges: Vec<CallEdge>) -> Self {
        edges.sort();
        edges.dedup();
        Self { edges }
    }

    pub fn callees_of(&self, caller: Address) -> Vec<Address> {
        let start = self.edges.partition_point(|edge| edge.caller < caller);
        let mut callees: Vec<Address> = self.edges[start..]
            .iter()
            .take_while(|edge| edge.caller == caller)
            .map(|edge| edge.callee)
            .collect();
        callees.sort_unstable();
        callees.dedup();
        callees
    }

    pub fn callers_of(&self, callee: Address) -> Vec<Address> {
        let mut callers: Vec<Address> = self
            .edges
            .iter()
            .filter(|edge| edge.callee == callee)
            .map(|edge| edge.caller)
            .collect();
        callers.sort_unstable();
        callers.dedup();
        callers
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
