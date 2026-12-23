use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use ghidra_decompiler::program::{FunctionSource, Program};
use mirage_core::{
    AnalysisEngine, BinaryInfo, CallEdge, CallGraph, CoreError, CoreResult, FunctionInfo,
    FunctionOrigin, Instruction,
};

use crate::disasm;
use crate::metadata;

struct LoadedState {
    program: Mutex<Program>,
    info: BinaryInfo,
    code_ranges: Vec<Range<u64>>,
    export_functions: Vec<(u64, String)>,
    object_symbols: std::collections::BTreeMap<u64, String>,
}

/// Pure-Rust `ghidra-decompiler` backend isolated behind `mirage_core::AnalysisEngine`.
pub struct GhidraEngine {
    state: Option<LoadedState>,
}

// Compile-time guarantee that GhidraEngine can be owned/shared across worker threads.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<GhidraEngine>();
};

impl GhidraEngine {
    pub fn new() -> Self {
        Self { state: None }
    }

    fn require_state(&self) -> CoreResult<&LoadedState> {
        self.state.as_ref().ok_or(CoreError::NoBinaryLoaded)
    }

    fn lock_program(state: &LoadedState) -> std::sync::MutexGuard<'_, Program> {
        state
            .program
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn collect_known_fn_starts(
        state: &LoadedState,
        program: &Program,
    ) -> CoreResult<BTreeSet<u64>> {
        let mut starts = BTreeSet::new();
        if let Ok(entries) = program.functions() {
            for entry in entries {
                starts.insert(entry.address);
            }
        }
        for (addr, _) in &state.export_functions {
            if state.code_ranges.is_empty()
                || state.code_ranges.iter().any(|r| r.contains(addr))
            {
                starts.insert(*addr);
            }
        }
        if let Some(ep) = state.info.entry_point {
            starts.insert(ep);
        }
        Ok(starts)
    }
}

impl Default for GhidraEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AnalysisEngine for GhidraEngine {
    fn load_binary(&mut self, path: &Path) -> CoreResult<()> {
        let parsed = metadata::parse_binary(path)?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        let mut program =
            Program::from_image(&file_name, parsed.image_bytes, None).map_err(|err| {
                CoreError::LoadFailed(format!(
                    "ghidra-decompiler failed to load '{}': {}",
                    path.display(),
                    err.explain()
                ))
            })?;

        let initial_functions = program.functions().unwrap_or_default();
        let has_real_symbols = initial_functions.iter().any(|f| {
            matches!(
                f.source,
                FunctionSource::SymbolTable | FunctionSource::DynamicSymbol
            )
        });
        if initial_functions.is_empty() || !has_real_symbols {
            if let Err(err) = program.discover_functions() {
                // Keep going so entry-point fallback can still serve disassembly.
                let _ = err;
            }
        }

        // Best-effort enrichment of unnamed/discovered functions using object symbols & exports.
        if let Ok(entries) = program.functions() {
            for entry in entries {
                let is_generic = matches!(
                    entry.source,
                    FunctionSource::Discovered | FunctionSource::Requested
                ) || entry.name.starts_with("FUN_")
                    || entry.name == "entry";
                if !is_generic {
                    continue;
                }
                if let Some(name) = parsed.object_symbols.get(&entry.address)
                    && name != &entry.name
                {
                    let _ = program.set_function_name(entry.address, name);
                }
            }
        }

        let mut info = parsed.info;
        info.language_id = program.language_id().to_string();

        self.state = Some(LoadedState {
            program: Mutex::new(program),
            info,
            code_ranges: parsed.code_ranges,
            export_functions: parsed.export_functions,
            object_symbols: parsed.object_symbols,
        });
        Ok(())
    }

    fn binary_info(&self) -> Option<&BinaryInfo> {
        self.state.as_ref().map(|s| &s.info)
    }

    fn functions(&self) -> CoreResult<Vec<FunctionInfo>> {
        let state = self.require_state()?;
        let program = Self::lock_program(state);
        let entries = program.functions().map_err(|err| CoreError::AnalysisFailed {
            addr: 0,
            message: format!("failed to list functions: {}", err.explain()),
        })?;

        let mut out: Vec<FunctionInfo> = entries
            .into_iter()
            .map(|entry| {
                let origin = map_origin(entry.source);
                let mut name = entry.name;
                if name.starts_with("FUN_")
                    && let Some(sym_name) = state.object_symbols.get(&entry.address)
                {
                    name = sym_name.clone();
                }
                FunctionInfo {
                    address: entry.address,
                    name,
                    raw_symbol: entry.symbol,
                    size_hint: None,
                    origin,
                }
            })
            .collect();

        if out.is_empty() {
            if let Some(ep) = state.info.entry_point {
                let name = state
                    .object_symbols
                    .get(&ep)
                    .cloned()
                    .unwrap_or_else(|| format!("entry_{ep:x}"));
                out.push(FunctionInfo {
                    address: ep,
                    name,
                    raw_symbol: None,
                    size_hint: None,
                    origin: FunctionOrigin::EntryFallback,
                });
            }
            for (addr, name) in &state.export_functions {
                if !out.iter().any(|f| f.address == *addr)
                    && (state.code_ranges.is_empty()
                        || state.code_ranges.iter().any(|r| r.contains(addr)))
                {
                    out.push(FunctionInfo {
                        address: *addr,
                        name: name.clone(),
                        raw_symbol: Some(name.clone()),
                        size_hint: None,
                        origin: FunctionOrigin::ExportTable,
                    });
                }
            }
            out.sort_by_key(|f| f.address);
        }

        Ok(out)
    }

    fn disassemble(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let state = self.require_state()?;
        let program = Self::lock_program(state);
        let known_fn_starts = Self::collect_known_fn_starts(state, &program)?;
        disasm::disassemble_bounded(
            &program,
            addr,
            count,
            &known_fn_starts,
            &state.code_ranges,
        )
    }

    fn disassemble_unbounded(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let state = self.require_state()?;
        let program = Self::lock_program(state);
        disasm::disassemble_unbounded(&program, addr, count, &state.code_ranges)
    }

    fn decompile(&self, addr: u64) -> CoreResult<String> {
        let state = self.require_state()?;
        let mut program = Self::lock_program(state);
        program
            .decompile(addr)
            .map_err(|err| CoreError::AnalysisFailed {
                addr,
                message: err.explain().to_string(),
            })
    }

    fn call_graph(&self) -> CoreResult<CallGraph> {
        let state = self.require_state()?;
        let mut program = Self::lock_program(state);
        let edges = program
            .call_graph()
            .map_err(|err| CoreError::AnalysisFailed {
                addr: 0,
                message: format!("call graph failed: {}", err.explain()),
            })?
            .into_iter()
            .map(|edge| CallEdge {
                caller: edge.caller,
                callee: edge.callee,
                call_site: edge.call_site,
            })
            .collect();
        Ok(CallGraph::new(edges))
    }

    fn rename_symbol(&self, addr: u64, new_name: &str) -> CoreResult<()> {
        let state = self.require_state()?;
        let mut program = Self::lock_program(state);
        program
            .set_function_name(addr, new_name)
            .map_err(|err| CoreError::AnalysisFailed {
                addr,
                message: format!("failed to rename symbol: {}", err.explain()),
            })
    }
}

fn map_origin(source: FunctionSource) -> FunctionOrigin {
    match source {
        FunctionSource::SymbolTable => FunctionOrigin::SymbolTable,
        FunctionSource::DynamicSymbol => FunctionOrigin::DynamicSymbol,
        FunctionSource::ImportStub => FunctionOrigin::ImportStub,
        FunctionSource::Discovered => FunctionOrigin::Discovered,
        FunctionSource::Requested => FunctionOrigin::Requested,
    }
}
