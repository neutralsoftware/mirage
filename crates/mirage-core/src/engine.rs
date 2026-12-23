use std::path::Path;

use crate::error::CoreResult;
use crate::types::{BinaryInfo, CallGraph, FunctionInfo, Instruction};

/// Backend-agnostic static-analysis interface consumed by `mirage-mcp` and `mirage-app`.
///
/// Implementations must be safe to move and share across worker threads so UI event loops
/// never block on binary parsing, decoding, decompilation, or CFG extraction.
pub trait AnalysisEngine: Send + Sync {
    fn load_binary(&mut self, path: &Path) -> CoreResult<()>;
    fn binary_info(&self) -> Option<&BinaryInfo>;
    fn functions(&self) -> CoreResult<Vec<FunctionInfo>>;
    fn disassemble(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>>;
    fn disassemble_unbounded(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        self.disassemble(addr, count)
    }
    fn decompile(&self, addr: u64) -> CoreResult<String>;
    fn call_graph(&self) -> CoreResult<CallGraph>;
    fn rename_symbol(&self, _addr: u64, _new_name: &str) -> CoreResult<()> {
        Ok(())
    }
}
