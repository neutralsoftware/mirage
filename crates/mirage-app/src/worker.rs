use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use mirage_core::{
    AnalysisEngine, BinaryInfo, CallGraph, EditEntry, EditKind, EditSource, FunctionInfo,
    HeuristicReport, Instruction, NewEdit, ProjectAnnotations, ProjectDb,
    analyze_function_heuristics,
};

#[derive(Clone, Debug)]
pub struct LoadedProjectSnapshot {
    pub info: BinaryInfo,
    pub db_path: PathBuf,
    pub functions: Vec<FunctionInfo>,
    pub call_graph: CallGraph,
    pub annotations: ProjectAnnotations,
    pub pending_proposals: Vec<EditEntry>,
    pub edit_log_count: usize,
}

#[derive(Clone, Debug)]
pub struct FunctionAnalysisSnapshot {
    pub addr: u64,
    pub instructions: Vec<Instruction>,
    pub raw_c: String,
    pub heuristics: HeuristicReport,
    pub unbounded: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DbStateSnapshot {
    pub annotations: ProjectAnnotations,
    pub pending_proposals: Vec<EditEntry>,
    pub edit_log_count: usize,
}

#[derive(Clone, Debug)]
pub struct ProposalMutationSnapshot {
    pub db_state: DbStateSnapshot,
    pub functions: Vec<FunctionInfo>,
    pub refreshed_analysis: Option<FunctionAnalysisSnapshot>,
    pub status_message: String,
}

enum WorkerRequest {
    LoadBinary {
        path: PathBuf,
        db_path: Option<PathBuf>,
        reply: Sender<Result<LoadedProjectSnapshot, String>>,
    },
    InspectFunction {
        addr: u64,
        disasm_limit: usize,
        unbounded: bool,
        reply: Sender<Result<FunctionAnalysisSnapshot, String>>,
    },
    ReDecompile {
        addr: u64,
        reply: Sender<Result<FunctionAnalysisSnapshot, String>>,
    },
    AcceptProposal {
        edit_id: i64,
        active_addr: Option<u64>,
        reply: Sender<Result<ProposalMutationSnapshot, String>>,
    },
    RejectProposal {
        edit_id: i64,
        reply: Sender<Result<DbStateSnapshot, String>>,
    },
    Undo {
        active_addr: Option<u64>,
        reply: Sender<Result<ProposalMutationSnapshot, String>>,
    },
    Redo {
        active_addr: Option<u64>,
        reply: Sender<Result<ProposalMutationSnapshot, String>>,
    },
    HumanEdit {
        addr: u64,
        kind: EditKind,
        new_name: String,
        reply: Sender<Result<ProposalMutationSnapshot, String>>,
    },
    RefreshDb {
        reply: Sender<Result<DbStateSnapshot, String>>,
    },
    Shutdown,
}

/// Cloneable handle to the off-UI-thread analysis & SQLite worker.
///
/// Methods block the caller thread awaiting the worker response and MUST be invoked
/// on GPUI's `background_executor()`, never directly on the UI event loop.
#[derive(Clone)]
pub struct WorkerHandle {
    tx: Sender<WorkerRequest>,
}

impl WorkerHandle {
    pub fn spawn(engine: Box<dyn AnalysisEngine>) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("mirage-worker".to_string())
            .spawn(move || run_worker(engine, rx))
            .expect("failed to spawn mirage-worker thread");
        Self { tx }
    }

    pub fn load_binary(
        &self,
        path: PathBuf,
        db_path: Option<PathBuf>,
    ) -> Result<LoadedProjectSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::LoadBinary {
                path,
                db_path,
                reply,
            })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn inspect_function(
        &self,
        addr: u64,
        disasm_limit: usize,
        unbounded: bool,
    ) -> Result<FunctionAnalysisSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::InspectFunction {
                addr,
                disasm_limit,
                unbounded,
                reply,
            })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn re_decompile(&self, addr: u64) -> Result<FunctionAnalysisSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::ReDecompile { addr, reply })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn accept_proposal(
        &self,
        edit_id: i64,
        active_addr: Option<u64>,
    ) -> Result<ProposalMutationSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::AcceptProposal {
                edit_id,
                active_addr,
                reply,
            })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn reject_proposal(&self, edit_id: i64) -> Result<DbStateSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::RejectProposal { edit_id, reply })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn undo(&self, active_addr: Option<u64>) -> Result<ProposalMutationSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::Undo { active_addr, reply })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn redo(&self, active_addr: Option<u64>) -> Result<ProposalMutationSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::Redo { active_addr, reply })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn human_edit(
        &self,
        addr: u64,
        kind: EditKind,
        new_name: String,
    ) -> Result<ProposalMutationSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::HumanEdit {
                addr,
                kind,
                new_name,
                reply,
            })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn refresh_db(&self) -> Result<DbStateSnapshot, String> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(WorkerRequest::RefreshDb { reply })
            .map_err(|_| "worker thread stopped".to_string())?;
        rx.recv().map_err(|_| "worker dropped reply".to_string())?
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(WorkerRequest::Shutdown);
    }
}

struct WorkerState {
    engine: Box<dyn AnalysisEngine>,
    db: Option<ProjectDb>,
    db_path: Option<PathBuf>,
    binary_hash: Option<String>,
    original_names: BTreeMap<u64, String>,
    last_disasm_limit: usize,
    last_unbounded: bool,
}

impl WorkerState {
    fn read_db_state(&self) -> Result<DbStateSnapshot, String> {
        let db = self
            .db
            .as_ref()
            .ok_or_else(|| "no project database open".to_string())?;
        let hash = self
            .binary_hash
            .as_deref()
            .ok_or_else(|| "no binary loaded".to_string())?;
        let annotations = db.annotations(hash).map_err(|e| e.to_string())?;
        let pending_proposals = db.pending_proposals(hash).map_err(|e| e.to_string())?;
        let edit_log_count = db.edit_log(hash).map_err(|e| e.to_string())?.len();
        Ok(DbStateSnapshot {
            annotations,
            pending_proposals,
            edit_log_count,
        })
    }

    fn inspect(
        &self,
        addr: u64,
        disasm_limit: usize,
        unbounded: bool,
    ) -> Result<FunctionAnalysisSnapshot, String> {
        let info = self
            .engine
            .binary_info()
            .ok_or_else(|| "no binary loaded".to_string())?;
        let instructions = if unbounded {
            self.engine.disassemble_unbounded(addr, disasm_limit)
        } else {
            self.engine.disassemble(addr, disasm_limit)
        }
        .map_err(|e| e.to_string())?;
        let raw_c = self
            .engine
            .decompile(addr)
            .unwrap_or_else(|err| format!("// Decompilation unavailable at {addr:#x}: {err}\n"));
        let heuristics = analyze_function_heuristics(info, addr, &instructions, Some(&raw_c));
        Ok(FunctionAnalysisSnapshot {
            addr,
            instructions,
            raw_c,
            heuristics,
            unbounded,
        })
    }

    fn sync_engine_rename(&self, entry: &EditEntry, restored_value: Option<&str>) {
        if entry.kind != EditKind::Rename {
            return;
        }
        let target_name =
            restored_value.or_else(|| self.original_names.get(&entry.address).map(String::as_str));
        if let Some(name) = target_name {
            let _ = self.engine.rename_symbol(entry.address, name);
        }
    }

    fn handle_load(
        &mut self,
        path: PathBuf,
        explicit_db: Option<PathBuf>,
    ) -> Result<LoadedProjectSnapshot, String> {
        self.engine.load_binary(&path).map_err(|e| e.to_string())?;
        let info = self
            .engine
            .binary_info()
            .cloned()
            .ok_or_else(|| "engine returned no binary info".to_string())?;

        let mut db_path = explicit_db
            .clone()
            .unwrap_or_else(|| default_db_path(&path));
        let db = match ProjectDb::open(&db_path) {
            Ok(db) => db,
            Err(_) if explicit_db.is_none() && !db_path.exists() => {
                let root = PathBuf::from(std::env::var_os("HOME").ok_or("Missing home directory")?)
                    .join("Library/Application Support/Mirage/Projects");
                std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
                db_path = root.join(format!("{}.sqlite", info.binary_hash));
                ProjectDb::open(&db_path).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        };
        let functions = self.engine.functions().map_err(|e| e.to_string())?;
        let call_graph = self.engine.call_graph().unwrap_or_default();

        self.original_names = functions
            .iter()
            .map(|f| (f.address, f.name.clone()))
            .collect();
        self.binary_hash = Some(info.binary_hash.clone());
        self.db_path = Some(db_path.clone());
        self.db = Some(db);

        let db_state = self.read_db_state()?;
        // Sync any previously accepted renames back into the fresh engine instance.
        for (&addr, name) in &db_state.annotations.renames {
            let _ = self.engine.rename_symbol(addr, name);
        }

        Ok(LoadedProjectSnapshot {
            info,
            db_path,
            functions,
            call_graph,
            annotations: db_state.annotations,
            pending_proposals: db_state.pending_proposals,
            edit_log_count: db_state.edit_log_count,
        })
    }

    fn build_mutation_snapshot(
        &self,
        entry: &EditEntry,
        active_addr: Option<u64>,
        status_message: String,
    ) -> Result<ProposalMutationSnapshot, String> {
        let db_state = self.read_db_state()?;
        let functions = self.engine.functions().map_err(|e| e.to_string())?;
        let refreshed_analysis = match active_addr {
            Some(addr) if entry.kind == EditKind::Rename || entry.address == addr => self
                .inspect(addr, self.last_disasm_limit, self.last_unbounded)
                .ok(),
            _ => None,
        };
        Ok(ProposalMutationSnapshot {
            db_state,
            functions,
            refreshed_analysis,
            status_message,
        })
    }
}

fn default_db_path(binary_path: &Path) -> PathBuf {
    let mut path = binary_path.as_os_str().to_os_string();
    path.push(".mirage.sqlite");
    PathBuf::from(path)
}

fn run_worker(engine: Box<dyn AnalysisEngine>, rx: Receiver<WorkerRequest>) {
    let mut state = WorkerState {
        engine,
        db: None,
        db_path: None,
        binary_hash: None,
        original_names: BTreeMap::new(),
        last_disasm_limit: 256,
        last_unbounded: false,
    };

    while let Ok(req) = rx.recv() {
        match req {
            WorkerRequest::LoadBinary {
                path,
                db_path,
                reply,
            } => {
                let _ = reply.send(state.handle_load(path, db_path));
            }
            WorkerRequest::InspectFunction {
                addr,
                disasm_limit,
                unbounded,
                reply,
            } => {
                state.last_disasm_limit = disasm_limit;
                state.last_unbounded = unbounded;
                let _ = reply.send(state.inspect(addr, disasm_limit, unbounded));
            }
            WorkerRequest::ReDecompile { addr, reply } => {
                let _ =
                    reply.send(state.inspect(addr, state.last_disasm_limit, state.last_unbounded));
            }
            WorkerRequest::AcceptProposal {
                edit_id,
                active_addr,
                reply,
            } => {
                let result = (|| {
                    let entry = state
                        .db
                        .as_mut()
                        .ok_or_else(|| "no project database open".to_string())?
                        .accept_edit(edit_id)
                        .map_err(|e| e.to_string())?;
                    state.sync_engine_rename(&entry, Some(&entry.new_value));
                    let msg = format!(
                        "Accepted {:?} @ {:#x} → {}",
                        entry.kind, entry.address, entry.new_value
                    );
                    state.build_mutation_snapshot(&entry, active_addr, msg)
                })();
                let _ = reply.send(result);
            }
            WorkerRequest::RejectProposal { edit_id, reply } => {
                let result = (|| {
                    let db = state
                        .db
                        .as_mut()
                        .ok_or_else(|| "no project database open".to_string())?;
                    db.reject_edit(edit_id).map_err(|e| e.to_string())?;
                    state.read_db_state()
                })();
                let _ = reply.send(result);
            }
            WorkerRequest::Undo { active_addr, reply } => {
                let result = (|| {
                    let hash = state
                        .binary_hash
                        .clone()
                        .ok_or_else(|| "no binary loaded".to_string())?;
                    let undone = state
                        .db
                        .as_mut()
                        .ok_or_else(|| "no project database open".to_string())?
                        .undo(&hash)
                        .map_err(|e| e.to_string())?;
                    match undone {
                        Some(entry) => {
                            state.sync_engine_rename(&entry, entry.previous_value.as_deref());
                            let msg = format!("Undid {:?} @ {:#x}", entry.kind, entry.address);
                            state.build_mutation_snapshot(&entry, active_addr, msg)
                        }
                        None => Ok(ProposalMutationSnapshot {
                            db_state: state.read_db_state()?,
                            functions: state.engine.functions().map_err(|e| e.to_string())?,
                            refreshed_analysis: None,
                            status_message: "Nothing to undo".to_string(),
                        }),
                    }
                })();
                let _ = reply.send(result);
            }
            WorkerRequest::Redo { active_addr, reply } => {
                let result = (|| {
                    let hash = state
                        .binary_hash
                        .clone()
                        .ok_or_else(|| "no binary loaded".to_string())?;
                    let redone = state
                        .db
                        .as_mut()
                        .ok_or_else(|| "no project database open".to_string())?
                        .redo(&hash)
                        .map_err(|e| e.to_string())?;
                    match redone {
                        Some(entry) => {
                            state.sync_engine_rename(&entry, Some(&entry.new_value));
                            let msg = format!("Redid {:?} @ {:#x}", entry.kind, entry.address);
                            state.build_mutation_snapshot(&entry, active_addr, msg)
                        }
                        None => Ok(ProposalMutationSnapshot {
                            db_state: state.read_db_state()?,
                            functions: state.engine.functions().map_err(|e| e.to_string())?,
                            refreshed_analysis: None,
                            status_message: "Nothing to redo".to_string(),
                        }),
                    }
                })();
                let _ = reply.send(result);
            }
            WorkerRequest::HumanEdit {
                addr,
                kind,
                new_name,
                reply,
            } => {
                let result = (|| {
                    let hash = state
                        .binary_hash
                        .clone()
                        .ok_or_else(|| "no binary loaded".to_string())?;
                    let entry = state
                        .db
                        .as_mut()
                        .ok_or_else(|| "no project database open".to_string())?
                        .apply_human_edit(NewEdit {
                            binary_hash: hash,
                            address: addr,
                            kind,
                            slot: String::new(),
                            source: EditSource::Human,
                            new_value: new_name,
                            rationale: None,
                            confidence: None,
                        })
                        .map_err(|e| e.to_string())?;
                    state.sync_engine_rename(&entry, Some(&entry.new_value));
                    let msg = format!("Saved {:?} @ {:#x}", kind, entry.address);
                    state.build_mutation_snapshot(
                        &entry,
                        (kind == EditKind::Rename).then_some(addr),
                        msg,
                    )
                })();
                let _ = reply.send(result);
            }
            WorkerRequest::RefreshDb { reply } => {
                let _ = reply.send(state.read_db_state());
            }
            WorkerRequest::Shutdown => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirage_core::{ArchKind, BinaryFormat, CoreResult, FunctionOrigin};
    use std::sync::{Arc, Mutex};

    struct MockWorkerEngine {
        info: Option<BinaryInfo>,
        names: Arc<Mutex<BTreeMap<u64, String>>>,
    }

    impl MockWorkerEngine {
        fn new() -> Self {
            let mut map = BTreeMap::new();
            map.insert(0x1000, "FUN_1000".to_string());
            Self {
                info: None,
                names: Arc::new(Mutex::new(map)),
            }
        }
    }

    impl AnalysisEngine for MockWorkerEngine {
        fn load_binary(&mut self, path: &Path) -> CoreResult<()> {
            self.info = Some(BinaryInfo {
                path: path.to_string_lossy().into_owned(),
                binary_hash: "mockhash".to_string(),
                format: BinaryFormat::Pe64,
                arch: ArchKind::X86_64,
                language_id: "x86:LE:64:default:windows".to_string(),
                image_base: 0x1000,
                entry_point: Some(0x1000),
                is_stripped: true,
                sections: vec![],
            });
            Ok(())
        }

        fn binary_info(&self) -> Option<&BinaryInfo> {
            self.info.as_ref()
        }

        fn functions(&self) -> CoreResult<Vec<FunctionInfo>> {
            let guard = self.names.lock().unwrap();
            Ok(guard
                .iter()
                .map(|(&addr, name)| FunctionInfo {
                    address: addr,
                    name: name.clone(),
                    raw_symbol: None,
                    size_hint: Some(16),
                    origin: FunctionOrigin::Discovered,
                })
                .collect())
        }

        fn disassemble(&self, addr: u64, _count: usize) -> CoreResult<Vec<Instruction>> {
            Ok(vec![Instruction {
                address: addr,
                bytes: vec![0xc3],
                mnemonic: "RET".to_string(),
                operands: String::new(),
            }])
        }

        fn decompile(&self, addr: u64) -> CoreResult<String> {
            let name = self
                .names
                .lock()
                .unwrap()
                .get(&addr)
                .cloned()
                .unwrap_or_else(|| "unknown".to_string());
            Ok(format!("void {name}(void) {{ return; }}"))
        }

        fn call_graph(&self) -> CoreResult<CallGraph> {
            Ok(CallGraph::default())
        }

        fn rename_symbol(&self, addr: u64, new_name: &str) -> CoreResult<()> {
            self.names
                .lock()
                .unwrap()
                .insert(addr, new_name.to_string());
            Ok(())
        }
    }

    #[test]
    fn worker_handles_load_inspect_accept_reject_undo_redo_and_refresh() {
        let db_path =
            std::env::temp_dir().join(format!("mirage_worker_test_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db_path);

        let handle = WorkerHandle::spawn(Box::new(MockWorkerEngine::new()));
        let loaded = handle
            .load_binary(PathBuf::from("mock.exe"), Some(db_path.clone()))
            .unwrap();
        assert_eq!(loaded.functions.len(), 1);

        let analysis = handle.inspect_function(0x1000, 64, false).unwrap();
        assert!(analysis.raw_c.contains("FUN_1000"));

        // Stage two proposals externally (simulating mirage-mcp).
        let (p1, p2) = {
            let mut db = ProjectDb::open(&db_path).unwrap();
            let p1 = db
                .propose_edit(NewEdit {
                    binary_hash: "mockhash".to_string(),
                    address: 0x1000,
                    kind: EditKind::Rename,
                    slot: String::new(),
                    source: EditSource::Agent,
                    new_value: "parse_hdr".to_string(),
                    rationale: Some("looks like header parser".to_string()),
                    confidence: Some(0.9),
                })
                .unwrap();
            let p2 = db
                .propose_edit(NewEdit {
                    binary_hash: "mockhash".to_string(),
                    address: 0x1000,
                    kind: EditKind::Comment,
                    slot: String::new(),
                    source: EditSource::Agent,
                    new_value: "noop".to_string(),
                    rationale: None,
                    confidence: None,
                })
                .unwrap();
            (p1, p2)
        };

        let refreshed = handle.refresh_db().unwrap();
        assert_eq!(refreshed.pending_proposals.len(), 2);

        let accepted = handle.accept_proposal(p1.id, Some(0x1000)).unwrap();
        assert!(
            accepted
                .refreshed_analysis
                .unwrap()
                .raw_c
                .contains("parse_hdr")
        );

        let after_reject = handle.reject_proposal(p2.id).unwrap();
        assert!(after_reject.pending_proposals.is_empty());

        let undone = handle.undo(Some(0x1000)).unwrap();
        assert!(
            undone
                .refreshed_analysis
                .unwrap()
                .raw_c
                .contains("FUN_1000")
        );

        let redone = handle.redo(Some(0x1000)).unwrap();
        assert!(
            redone
                .refreshed_analysis
                .unwrap()
                .raw_c
                .contains("parse_hdr")
        );

        let edited = handle
            .human_edit(0x1000, EditKind::Rename, "handler".into())
            .unwrap();
        assert_eq!(edited.db_state.annotations.renames[&0x1000], "handler");
        let edited = handle
            .human_edit(0x1004, EditKind::Comment, "branch".into())
            .unwrap();
        assert_eq!(edited.db_state.annotations.comments[&0x1004], "branch");
        let edited = handle
            .human_edit(
                0x1000,
                EditKind::FunctionSignature,
                "void handler(void)".into(),
            )
            .unwrap();
        assert_eq!(
            edited.db_state.annotations.signatures[&0x1000],
            "void handler(void)"
        );
        handle.shutdown();
        let _ = std::fs::remove_file(&db_path);
    }
}
