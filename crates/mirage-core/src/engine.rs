use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::ctypes::{DataModel, TypeLibrary};
use crate::db::ProjectAnnotations;
use crate::error::{CoreError, CoreResult};
use crate::pattern::Pattern;
use crate::program::{
    DataSymbol, Decompilation, ExportInfo, ImportInfo, LoadOptions, ProcessorInfo, Progress,
    SourceLocation, StringInfo, XrefTable,
};
use crate::types::{BinaryInfo, CallGraph, FunctionInfo, Instruction};

/// Backend-agnostic static-analysis interface consumed by `mirage-mcp` and `mirage-app`.
///
/// Implementations must be safe to move and share across worker threads so UI event loops
/// never block on binary parsing, decoding, decompilation, or CFG extraction.
///
/// Methods with a default body are optional capabilities.
pub trait AnalysisEngine: Send + Sync {
    fn load_binary(&mut self, path: &Path) -> CoreResult<()>;
    /// Loads a file that needs to be told what it is, such as firmware.
    fn load_with(&mut self, path: &Path, _options: &LoadOptions) -> CoreResult<()> {
        self.load_binary(path)
    }
    /// Processors that `LoadOptions` can name.
    fn processors(&self) -> &[ProcessorInfo] {
        &[]
    }
    /// Uses the library signatures in this folder from the next program on.
    fn use_signatures(&mut self, _folder: &Path) {}
    /// Signatures of the open library, as the text to keep in such a folder, and their number.
    fn make_signatures(&self) -> CoreResult<(String, usize)> {
        Err(CoreError::LoadFailed(
            "this engine cannot make library signatures".into(),
        ))
    }
    fn binary_info(&self) -> Option<&BinaryInfo>;
    fn functions(&self) -> CoreResult<Vec<FunctionInfo>>;
    fn disassemble(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>>;
    fn disassemble_unbounded(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        self.disassemble(addr, count)
    }
    fn decompile(&self, addr: u64) -> CoreResult<String>;
    fn call_graph(&self) -> CoreResult<CallGraph>;

    /// Decompiled code with tokens, addresses and variables.
    fn decompile_function(&self, addr: u64) -> CoreResult<Decompilation> {
        Ok(Decompilation::from_text(addr, &self.decompile(addr)?))
    }

    /// Makes the engine reflect exactly these edits. Edits applied earlier and absent now are
    /// undone, so this is also how undo reaches the engine. Problems with single edits, such as a
    /// signature that does not parse, are returned as messages rather than failing the rest.
    fn apply_annotations(&self, _annotations: &ProjectAnnotations) -> CoreResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// Continues with the part of the analysis that looks at the program as a whole, and stops
    /// when the time is up. Functions decompiled before it is done can improve later.
    fn settle(&self, _time: Duration) -> CoreResult<Progress> {
        Ok(Progress::default())
    }

    fn xrefs(&self) -> CoreResult<Arc<XrefTable>> {
        Ok(Arc::default())
    }
    fn strings(&self) -> CoreResult<Arc<Vec<StringInfo>>> {
        Ok(Arc::default())
    }
    fn imports(&self) -> CoreResult<Vec<ImportInfo>> {
        Ok(Vec::new())
    }
    fn exports(&self) -> CoreResult<Vec<ExportInfo>> {
        Ok(Vec::new())
    }
    fn data_symbols(&self) -> CoreResult<Vec<DataSymbol>> {
        Ok(Vec::new())
    }

    /// Types from debug information and imported headers.
    fn types(&self) -> CoreResult<TypeLibrary> {
        Ok(TypeLibrary::default())
    }
    fn data_model(&self) -> DataModel {
        DataModel::LP64
    }

    /// Up to `len` bytes of the image; shorter at the end of a section, empty when unmapped.
    fn read_bytes(&self, _addr: u64, _len: usize) -> CoreResult<Vec<u8>> {
        Ok(Vec::new())
    }
    /// Addresses where a pattern is found, at most `limit`.
    fn find_bytes(&self, pattern: &Pattern, limit: usize) -> CoreResult<Vec<u64>> {
        let mut out = Vec::new();
        for section in self.binary_info().iter().flat_map(|info| &info.sections) {
            let bytes = self.read_bytes(section.address, section.size as usize)?;
            let found = pattern.find_in(&bytes).take(limit - out.len());
            out.extend(found.map(|at| section.address + at as u64));
        }
        Ok(out)
    }

    /// The whole file with the patches of the annotations in place.
    fn patched_file(&self) -> CoreResult<Vec<u8>> {
        Err(CoreError::LoadFailed(
            "this engine cannot write patched files".into(),
        ))
    }
    fn source_location(&self, _addr: u64) -> Option<SourceLocation> {
        None
    }

    /// Reads symbols from a separate file (PDB, dSYM, `.debug`) and returns a summary.
    fn load_debug_info(&mut self, _path: &Path) -> CoreResult<String> {
        Err(CoreError::LoadFailed(
            "this engine cannot read separate debug files".into(),
        ))
    }
}
