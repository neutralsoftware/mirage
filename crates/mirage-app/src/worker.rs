//! The thread that owns the engine and the project database.
//!
//! `WorkerHandle` methods block until the worker answers, so they belong on the background
//! executor and never on the UI thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread;

use mirage_core::{
    Address, AnalysisEngine, BinaryInfo, CallGraph, DataModel, DataSymbol, Decompilation,
    EditEntry, EditKind, EditSource, ExportInfo, FlowGraph, FunctionInfo, HeuristicReport,
    ImportInfo, Instruction, NewEdit, ProjectAnnotations, ProjectDb, SourceLocation, StringInfo,
    TypeLibrary, XrefTable, analyze_function_heuristics,
};

/// Everything known about a program that does not depend on the selected function.
#[derive(Clone, Debug)]
pub struct Program {
    pub info: BinaryInfo,
    pub db_path: PathBuf,
    pub functions: Arc<Vec<FunctionInfo>>,
    pub call_graph: Arc<CallGraph>,
    pub xrefs: Arc<XrefTable>,
    pub strings: Arc<Vec<StringInfo>>,
    pub imports: Arc<Vec<ImportInfo>>,
    pub exports: Arc<Vec<ExportInfo>>,
    pub data: Arc<Vec<DataSymbol>>,
    pub types: Arc<TypeLibrary>,
    pub data_model: DataModel,
    pub edits: Edits,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    pub annotations: ProjectAnnotations,
    pub proposals: Vec<EditEntry>,
    pub log_len: usize,
}

/// One analyzed function.
#[derive(Clone, Debug)]
pub struct Function {
    pub address: Address,
    pub instructions: Vec<Instruction>,
    pub code: Decompilation,
    pub flow: FlowGraph,
    pub heuristics: HeuristicReport,
    pub source: Option<SourceLocation>,
}

/// The state after an edit.
#[derive(Clone, Debug)]
pub struct Change {
    pub edits: Edits,
    pub types: Arc<TypeLibrary>,
    /// Edit that was applied or reverted, if there was one.
    pub entry: Option<EditEntry>,
    /// Accepted edits the engine could not use.
    pub problems: Vec<String>,
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;

#[derive(Clone)]
pub struct WorkerHandle {
    jobs: Sender<Job>,
}

impl WorkerHandle {
    pub fn spawn(engine: Box<dyn AnalysisEngine>) -> Self {
        let (jobs, queue) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("mirage-worker".into())
            // The decompiler recurses deeply on large functions.
            .stack_size(64 << 20)
            .spawn(move || {
                let mut worker = Worker {
                    engine,
                    db: None,
                    problems: Vec::new(),
                };
                while let Ok(job) = queue.recv() {
                    job(&mut worker);
                }
            })
            .expect("failed to start the analysis thread");
        Self { jobs }
    }

    fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Worker) -> Result<R, String> + Send + 'static,
    ) -> Result<R, String> {
        let (reply, answer) = mpsc::channel();
        let job: Job = Box::new(move |worker| {
            let _ = reply.send(job(worker));
        });
        self.jobs
            .send(job)
            .map_err(|_| "The analysis thread has stopped")?;
        answer
            .recv()
            .map_err(|_| "The analysis stopped unexpectedly")?
    }

    pub fn load(&self, path: PathBuf, db_path: Option<PathBuf>) -> Result<Program, String> {
        self.run(move |worker| worker.load(&path, db_path))
    }

    /// Reads debug information from another file and starts the analysis over with it.
    pub fn load_debug_info(&self, path: PathBuf) -> Result<(String, Program), String> {
        self.run(move |worker| {
            let summary = worker.engine.load_debug_info(&path).map_err(text)?;
            worker.sync()?;
            Ok((summary, worker.program()?))
        })
    }

    pub fn function(&self, address: Address) -> Result<Function, String> {
        self.run(move |worker| worker.function(address))
    }

    pub fn decompile(&self, address: Address) -> Result<String, String> {
        self.run(move |worker| {
            worker
                .engine
                .decompile_function(address)
                .map(|code| code.text())
                .map_err(text)
        })
    }

    pub fn read_bytes(&self, address: Address, len: usize) -> Result<Vec<u8>, String> {
        self.run(move |worker| worker.engine.read_bytes(address, len).map_err(text))
    }

    /// Saves an edit made by the user. An empty value removes what was there.
    pub fn edit(
        &self,
        address: Address,
        kind: EditKind,
        slot: String,
        value: String,
    ) -> Result<Change, String> {
        self.run(move |worker| {
            let hash = worker.hash()?;
            let entry = worker
                .db()?
                .apply_human_edit(NewEdit {
                    binary_hash: hash.clone(),
                    address,
                    kind,
                    slot,
                    source: EditSource::Human,
                    new_value: value,
                    rationale: None,
                    confidence: None,
                })
                .map_err(text)?;
            let before = worker.problems.clone();
            let problems = worker.sync()?;
            if let Some(problem) = problems.iter().find(|p| !before.contains(p)) {
                let problem = problem.clone();
                worker.db()?.undo(&hash).map_err(text)?;
                worker.sync()?;
                return Err(problem);
            }
            worker.change(Some(entry))
        })
    }

    pub fn accept(&self, id: i64) -> Result<Change, String> {
        self.run(move |worker| {
            let entry = worker.db()?.accept_edit(id).map_err(text)?;
            worker.sync()?;
            worker.change(Some(entry))
        })
    }

    pub fn reject(&self, id: i64) -> Result<Change, String> {
        self.run(move |worker| {
            let entry = worker.db()?.reject_edit(id).map_err(text)?;
            worker.change(Some(entry))
        })
    }

    pub fn undo(&self) -> Result<Change, String> {
        self.run(|worker| {
            let hash = worker.hash()?;
            let entry = worker.db()?.undo(&hash).map_err(text)?;
            worker.sync()?;
            worker.change(entry)
        })
    }

    pub fn redo(&self) -> Result<Change, String> {
        self.run(|worker| {
            let hash = worker.hash()?;
            let entry = worker.db()?.redo(&hash).map_err(text)?;
            worker.sync()?;
            worker.change(entry)
        })
    }

    /// Picks up what other programs, such as `mirage-mcp`, wrote to the database.
    pub fn edits(&self) -> Result<Edits, String> {
        self.run(|worker| worker.edits())
    }
}

struct Project {
    db: ProjectDb,
    db_path: PathBuf,
    hash: String,
}

struct Worker {
    engine: Box<dyn AnalysisEngine>,
    db: Option<Project>,
    /// Edits the engine reported as unusable last time.
    problems: Vec<String>,
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Worker {
    fn project(&self) -> Result<&Project, String> {
        self.db.as_ref().ok_or_else(|| "No program is open".into())
    }

    fn db(&mut self) -> Result<&mut ProjectDb, String> {
        self.db
            .as_mut()
            .map(|p| &mut p.db)
            .ok_or_else(|| "No program is open".into())
    }

    fn hash(&self) -> Result<String, String> {
        self.project().map(|p| p.hash.clone())
    }

    fn load(&mut self, path: &Path, explicit: Option<PathBuf>) -> Result<Program, String> {
        self.engine.load_binary(path).map_err(text)?;
        let info = self
            .engine
            .binary_info()
            .ok_or("The file could not be read")?;
        let hash = info.binary_hash.clone();
        let (db, db_path) = open_db(path, explicit, &hash)?;
        self.db = Some(Project { db, db_path, hash });
        self.sync()?;
        self.program()
    }

    fn program(&self) -> Result<Program, String> {
        let engine = &self.engine;
        Ok(Program {
            info: engine.binary_info().cloned().ok_or("No program is open")?,
            db_path: self.project()?.db_path.clone(),
            functions: Arc::new(engine.functions().map_err(text)?),
            call_graph: Arc::new(engine.call_graph().map_err(text)?),
            xrefs: engine.xrefs().map_err(text)?,
            strings: engine.strings().map_err(text)?,
            imports: Arc::new(engine.imports().map_err(text)?),
            exports: Arc::new(engine.exports().map_err(text)?),
            data: Arc::new(engine.data_symbols().map_err(text)?),
            types: Arc::new(engine.types().map_err(text)?),
            data_model: engine.data_model(),
            edits: self.edits()?,
        })
    }

    fn function(&self, address: Address) -> Result<Function, String> {
        let info = self.engine.binary_info().ok_or("No program is open")?;
        let instructions = self.engine.disassemble(address, 20_000).map_err(text)?;
        let code = self
            .engine
            .decompile_function(address)
            .unwrap_or_else(|err| {
                Decompilation::from_text(address, &format!("// This function has no C code: {err}"))
            });
        let heuristics =
            analyze_function_heuristics(info, address, &instructions, Some(&code.text()));
        Ok(Function {
            address,
            flow: FlowGraph::build(&instructions),
            instructions,
            code,
            heuristics,
            source: self.engine.source_location(address),
        })
    }

    fn edits(&self) -> Result<Edits, String> {
        let Project { db, hash, .. } = self.project()?;
        Ok(Edits {
            annotations: db.annotations(hash).map_err(text)?,
            proposals: db.pending_proposals(hash).map_err(text)?,
            log_len: db.edit_log(hash).map_err(text)?.len(),
        })
    }

    /// Makes the engine reflect the accepted edits. Returns those it cannot use.
    fn sync(&mut self) -> Result<Vec<String>, String> {
        let annotations = self.edits()?.annotations;
        self.problems = self.engine.apply_annotations(&annotations).map_err(text)?;
        Ok(self.problems.clone())
    }

    fn change(&self, entry: Option<EditEntry>) -> Result<Change, String> {
        Ok(Change {
            edits: self.edits()?,
            types: Arc::new(self.engine.types().map_err(text)?),
            entry,
            problems: self.problems.clone(),
        })
    }
}

/// The database sits next to the program, or in the user's data folder when that is read-only.
fn open_db(
    binary: &Path,
    explicit: Option<PathBuf>,
    hash: &str,
) -> Result<(ProjectDb, PathBuf), String> {
    if let Some(path) = explicit {
        return Ok((ProjectDb::open(&path).map_err(text)?, path));
    }
    let mut beside = binary.as_os_str().to_os_string();
    beside.push(".mirage.sqlite");
    let beside = PathBuf::from(beside);
    match ProjectDb::open(&beside) {
        Ok(db) => Ok((db, beside)),
        Err(_) if !beside.exists() => {
            let root = crate::paths::data_dir().join("Projects");
            std::fs::create_dir_all(&root).map_err(text)?;
            let path = root.join(format!("{hash}.sqlite"));
            Ok((ProjectDb::open(&path).map_err(text)?, path))
        }
        Err(err) => Err(text(err)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mirage_core::{ArchKind, BinaryFormat, CoreResult, FunctionOrigin};

    use super::*;

    #[derive(Default)]
    struct FakeEngine {
        info: Option<BinaryInfo>,
        applied: Mutex<ProjectAnnotations>,
    }

    impl AnalysisEngine for FakeEngine {
        fn load_binary(&mut self, path: &Path) -> CoreResult<()> {
            self.info = Some(BinaryInfo {
                path: path.to_string_lossy().into_owned(),
                binary_hash: "hash".into(),
                format: BinaryFormat::Pe64,
                arch: ArchKind::X86_64,
                language_id: "x86:LE:64:default:windows".into(),
                pointer_size: 8,
                big_endian: false,
                image_base: 0x1000,
                entry_point: Some(0x1000),
                is_stripped: true,
                sections: vec![],
                debug_info: None,
                slices: vec![],
            });
            Ok(())
        }

        fn binary_info(&self) -> Option<&BinaryInfo> {
            self.info.as_ref()
        }

        fn functions(&self) -> CoreResult<Vec<FunctionInfo>> {
            Ok(vec![FunctionInfo::new(
                0x1000,
                "sub_1000",
                FunctionOrigin::Discovered,
            )])
        }

        fn disassemble(&self, addr: u64, _count: usize) -> CoreResult<Vec<Instruction>> {
            Ok(vec![Instruction {
                address: addr,
                bytes: vec![0xc3],
                mnemonic: "ret".into(),
                operands: String::new(),
                known_flow: None,
            }])
        }

        fn decompile(&self, addr: u64) -> CoreResult<String> {
            let applied = self.applied.lock().unwrap();
            let name = applied
                .renames
                .get(&addr)
                .map_or("sub_1000", String::as_str);
            Ok(format!("void {name}(void)\n{{\n}}"))
        }

        fn call_graph(&self) -> CoreResult<CallGraph> {
            Ok(CallGraph::default())
        }

        fn apply_annotations(&self, annotations: &ProjectAnnotations) -> CoreResult<Vec<String>> {
            self.applied.lock().unwrap().clone_from(annotations);
            let bad = annotations
                .signatures
                .values()
                .filter(|text| !text.contains('('));
            Ok(bad.map(|text| format!("cannot read `{text}`")).collect())
        }
    }

    fn open(name: &str) -> (WorkerHandle, PathBuf) {
        let db = std::env::temp_dir().join(format!("mirage-{name}-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let worker = WorkerHandle::spawn(Box::new(FakeEngine::default()));
        let program = worker.load("fake.exe".into(), Some(db.clone())).unwrap();
        assert_eq!(program.functions.len(), 1);
        (worker, db)
    }

    fn code(worker: &WorkerHandle) -> String {
        worker.function(0x1000).unwrap().code.text()
    }

    #[test]
    fn edits_reach_the_engine_and_can_be_undone() {
        let (worker, db) = open("edits");
        assert!(code(&worker).contains("sub_1000"));
        let edit = |kind, value: &str| worker.edit(0x1000, kind, String::new(), value.into());
        let change = edit(EditKind::Rename, "handler").unwrap();
        assert_eq!(change.edits.annotations.renames[&0x1000], "handler");
        assert!(code(&worker).contains("handler"));
        assert!(worker.undo().unwrap().entry.is_some());
        assert!(code(&worker).contains("sub_1000"));
        worker.redo().unwrap();
        assert!(code(&worker).contains("handler"));
        // An empty name brings the original back.
        edit(EditKind::Rename, "").unwrap();
        assert!(code(&worker).contains("sub_1000"));
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn unusable_edits_are_refused() {
        let (worker, db) = open("refused");
        let edit = |value: &str| {
            worker.edit(
                0x1000,
                EditKind::FunctionSignature,
                String::new(),
                value.into(),
            )
        };
        assert_eq!(edit("nonsense").unwrap_err(), "cannot read `nonsense`");
        assert!(worker.edits().unwrap().annotations.signatures.is_empty());
        edit("void f(int a)").unwrap();
        assert_eq!(edit("nonsense").unwrap_err(), "cannot read `nonsense`");
        assert_eq!(
            worker.edits().unwrap().annotations.signatures[&0x1000],
            "void f(int a)"
        );
        let _ = std::fs::remove_file(db);
    }

    #[test]
    fn proposals_wait_for_a_decision() {
        let (worker, path) = open("proposals");
        let propose = |kind, value: &str| {
            let mut db = ProjectDb::open(&path).unwrap();
            db.propose_edit(NewEdit {
                binary_hash: "hash".into(),
                address: 0x1000,
                kind,
                slot: String::new(),
                source: EditSource::Agent,
                new_value: value.into(),
                rationale: Some("reads a header".into()),
                confidence: Some(0.9),
            })
            .unwrap()
            .id
        };
        let rename = propose(EditKind::Rename, "parse_header");
        let comment = propose(EditKind::Comment, "noise");
        assert_eq!(worker.edits().unwrap().proposals.len(), 2);
        assert!(code(&worker).contains("sub_1000"));
        worker.accept(rename).unwrap();
        assert!(code(&worker).contains("parse_header"));
        assert!(worker.reject(comment).unwrap().edits.proposals.is_empty());
        let _ = std::fs::remove_file(path);
    }
}
