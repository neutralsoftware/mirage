//! The thread that owns the engine and the project database.
//!
//! `WorkerHandle` methods block until the worker answers, so they belong on the background
//! executor and never on the UI thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Serialize, de::DeserializeOwned};

use mirage_core::search::{Found, Index, Searcher};
use mirage_core::{
    Address, AnalysisEngine, BinaryInfo, CallGraph, CoreError, DataModel, DataSymbol,
    Decompilation, EditEntry, EditKind, EditSource, ExportInfo, FlowGraph, FunctionInfo,
    HeuristicReport, ImportInfo, Instruction, LoadOptions, NewEdit, Pattern, ProcessorInfo,
    Progress, ProjectAnnotations, ProjectDb, SourceLocation, StringInfo, TypeLibrary, XrefTable,
    analyze_function_heuristics,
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

#[derive(Clone, Debug, PartialEq)]
pub enum LoadError {
    /// Nothing says what the file is, so the user has to choose a processor.
    Unknown {
        has_addresses: bool,
    },
    Failed(String),
}

impl From<String> for LoadError {
    fn from(text: String) -> Self {
        Self::Failed(text)
    }
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;

#[derive(Clone)]
pub struct WorkerHandle {
    jobs: Sender<Job>,
    settling: Arc<Mutex<Settling>>,
}

/// How far the analysis of the whole program is. It goes on whenever nothing else is to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settling {
    pub progress: Progress,
    /// How often it was finished. Each time, functions and types may have changed.
    pub rounds: usize,
}

/// Jobs should not have to wait much longer than this.
const SLICE: Duration = Duration::from_millis(25);

impl WorkerHandle {
    pub fn spawn(engine: Box<dyn AnalysisEngine>) -> Self {
        let (jobs, queue) = mpsc::channel::<Job>();
        let settling = Arc::new(Mutex::new(Settling::default()));
        let shared = settling.clone();
        thread::Builder::new()
            .name("mirage-worker".into())
            // The decompiler recurses deeply on large functions.
            .stack_size(64 << 20)
            .spawn(move || {
                let mut worker = Worker {
                    engine,
                    db: None,
                    problems: Vec::new(),
                    settling: shared,
                    index: None,
                };
                while let Some(job) = worker.next_job(&queue) {
                    job(&mut worker);
                }
            })
            .expect("failed to start the analysis thread");
        Self { jobs, settling }
    }

    fn run<R: Send + 'static, E: From<String> + Send + 'static>(
        &self,
        job: impl FnOnce(&mut Worker) -> Result<R, E> + Send + 'static,
    ) -> Result<R, E> {
        let (reply, answer) = mpsc::channel();
        let job: Job = Box::new(move |worker| {
            let _ = reply.send(job(worker));
        });
        self.jobs
            .send(job)
            .map_err(|_| "The analysis thread has stopped".to_string())?;
        answer
            .recv()
            .map_err(|_| "The analysis stopped unexpectedly".to_string())?
    }

    pub fn settling(&self) -> Settling {
        *lock(&self.settling)
    }

    /// Functions and types as they are known now.
    pub fn findings(&self) -> Result<(Arc<Vec<FunctionInfo>>, Arc<TypeLibrary>), String> {
        self.run(|worker| {
            Ok((
                Arc::new(worker.engine.functions().map_err(text)?),
                Arc::new(worker.engine.types().map_err(text)?),
            ))
        })
    }

    /// Opens a program. Without options it is read the way it was last time.
    pub fn load(
        &self,
        path: PathBuf,
        db_path: Option<PathBuf>,
        options: Option<LoadOptions>,
    ) -> Result<Program, LoadError> {
        self.run(move |worker| worker.load(&path, db_path, options))
    }

    /// Everything raw bytes can be read as.
    pub fn processors(&self) -> Vec<ProcessorInfo> {
        self.run(|worker| Ok::<_, String>(worker.engine.processors().to_vec()))
            .unwrap_or_default()
    }

    /// Saves what the functions of the open library look like, to know them in other programs.
    pub fn save_signatures(&self) -> Result<usize, String> {
        self.run(|worker| {
            let (signatures, count) = worker.engine.make_signatures().map_err(text)?;
            let info = worker.engine.binary_info().ok_or("No program is open")?;
            let folder = crate::paths::signatures();
            std::fs::create_dir_all(&folder).map_err(text)?;
            let stem = Path::new(&info.path).file_stem().unwrap_or_default();
            let arch = crate::project::arch_name(info).replace(['/', ' '], "-");
            let name = format!("{}-{arch}.sig", stem.to_string_lossy());
            std::fs::write(folder.join(name), signatures).map_err(text)?;
            Ok(count)
        })
    }

    /// Reads debug information from another file and starts the analysis over with it.
    pub fn load_debug_info(&self, path: PathBuf) -> Result<(String, Program), String> {
        self.run(move |worker| {
            let summary = worker.engine.load_debug_info(&path).map_err(text)?;
            let project = worker.project()?;
            let stored = project.db.set_setting(&project.hash, "symbols", &path);
            stored.map_err(text)?;
            worker.sync()?;
            Ok((summary, worker.program()?))
        })
    }

    /// Something remembered with the project that is not an edit.
    pub fn setting<T: DeserializeOwned + Send + 'static>(
        &self,
        key: &'static str,
    ) -> Result<Option<T>, String> {
        self.run(move |worker| {
            let project = worker.project()?;
            project.db.setting(&project.hash, key).map_err(text)
        })
    }

    pub fn set_setting<T: Serialize + Send + 'static>(
        &self,
        key: &'static str,
        value: T,
    ) -> Result<(), String> {
        self.run(move |worker| {
            let project = worker.project()?;
            let stored = project.db.set_setting(&project.hash, key, &value);
            stored.map_err(text)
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

    pub fn find_bytes(&self, pattern: Pattern, limit: usize) -> Result<Vec<Address>, String> {
        self.run(move |worker| worker.engine.find_bytes(&pattern, limit).map_err(text))
    }

    /// Looks everywhere except in the code. Returns the functions that are left to look at.
    pub fn search(&self, searcher: Arc<Searcher>) -> Result<(Found, Vec<Address>), String> {
        self.run(move |worker| {
            let annotations = worker.edits()?.annotations;
            let engine = worker.engine.as_ref();
            let index = match worker.index.take() {
                Some(index) => index,
                None => Index::new(engine, &annotations).map_err(text)?,
            };
            let found = searcher.program(engine, &annotations, &index).map_err(text);
            let functions = match searcher.is_slow() {
                true => index.functions().collect(),
                false => Vec::new(),
            };
            worker.index = Some(index);
            Ok((found?, functions))
        })
    }

    /// Looks at some of the functions from `next` on. Returns the first one that is left.
    pub fn search_functions(
        &self,
        searcher: Arc<Searcher>,
        functions: Arc<Vec<Address>>,
        next: usize,
    ) -> Result<(Found, usize), String> {
        self.run(move |worker| {
            let engine = worker.engine.as_ref();
            let mut index = match worker.index.take() {
                Some(index) => index,
                // Something was renamed in the meantime.
                None => {
                    let annotations = worker.edits()?.annotations;
                    Index::new(engine, &annotations).map_err(text)?
                }
            };
            let (start, mut next) = (Instant::now(), next);
            let mut found = Found::default();
            while next < functions.len() && start.elapsed() < 2 * SLICE {
                found.extend(searcher.function(engine, &mut index, functions[next]));
                next += 1;
            }
            worker.index = Some(index);
            Ok((found, next))
        })
    }

    /// Writes a copy of the program with all changed bytes.
    pub fn save_patched(&self, to: PathBuf) -> Result<(), String> {
        self.run(move |worker| {
            let original = PathBuf::from(
                &worker
                    .engine
                    .binary_info()
                    .ok_or("No program is open")?
                    .path,
            );
            let bytes = worker.engine.patched_file().map_err(text)?;
            let is_same = original.canonicalize().ok().zip(to.canonicalize().ok());
            if is_same.is_some_and(|(a, b)| a == b) {
                return Err("Choose another name, so that the original stays as it is".into());
            }
            std::fs::write(&to, bytes).map_err(text)?;
            // Programs stay programs.
            if let Ok(metadata) = std::fs::metadata(&original) {
                let _ = std::fs::set_permissions(&to, metadata.permissions());
            }
            Ok(())
        })
    }

    /// The instructions from an address on, as far as they can be decoded.
    pub fn decode(&self, address: Address, count: usize) -> Vec<Instruction> {
        let decoded: Result<_, String> =
            self.run(move |worker| worker.engine.disassemble(address, count).map_err(text));
        decoded.unwrap_or_default()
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
    settling: Arc<Mutex<Settling>>,
    /// What searches have read. It is dropped when names or types change.
    index: Option<Index>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Worker {
    /// Waits for something to do, and studies the program until then.
    fn next_job(&mut self, queue: &Receiver<Job>) -> Option<Job> {
        loop {
            let progress = lock(&self.settling).progress;
            if progress.is_done() {
                return queue.recv().ok();
            }
            match queue.try_recv() {
                Ok(job) => return Some(job),
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => self.settle(SLICE),
            }
        }
    }

    fn settle(&mut self, time: Duration) {
        // An analysis that fails does not get better by trying again.
        let progress = self.engine.settle(time).unwrap_or_default();
        let mut settling = lock(&self.settling);
        if progress.is_done() && !settling.progress.is_done() {
            settling.rounds += 1;
            self.index = None;
        }
        settling.progress = progress;
    }

    /// The engine may have something to study again.
    fn unsettle(&self) {
        lock(&self.settling).progress = Progress { done: 0, total: 1 };
    }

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

    fn load(
        &mut self,
        path: &Path,
        explicit: Option<PathBuf>,
        options: Option<LoadOptions>,
    ) -> Result<Program, LoadError> {
        let chosen = options.is_some();
        // Reading the file twice is cheap next to analyzing it as the wrong thing.
        let options = match options {
            Some(options) => options,
            None => saved_options(path, explicit.as_deref()).unwrap_or_default(),
        };
        self.engine
            .load_with(path, &options)
            .map_err(|err| match err {
                CoreError::UnknownFormat { has_addresses, .. } => {
                    LoadError::Unknown { has_addresses }
                }
                err => LoadError::Failed(text(err)),
            })?;
        let info = self
            .engine
            .binary_info()
            .ok_or("The file could not be read".to_string())?;
        let hash = info.binary_hash.clone();
        let (db, db_path) = open_db(path, explicit, &hash)?;
        if chosen {
            db.set_load_options(&hash, &options).map_err(text)?;
        }
        let symbols: Option<PathBuf> = db.setting(&hash, "symbols").map_err(text)?;
        if let Some(symbols) = symbols.filter(|path| path.exists()) {
            // Without them the program is still worth a look.
            let _ = self.engine.load_debug_info(&symbols);
        }
        self.db = Some(Project { db, db_path, hash });
        self.sync()?;
        Ok(self.program()?)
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
        self.index = None;
        self.problems = self.engine.apply_annotations(&annotations).map_err(text)?;
        self.unsettle();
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

fn beside(binary: &Path) -> PathBuf {
    let mut path = binary.as_os_str().to_os_string();
    path.push(".mirage.sqlite");
    path.into()
}

fn in_projects(hash: &str) -> PathBuf {
    crate::paths::data_dir()
        .join("Projects")
        .join(format!("{hash}.sqlite"))
}

/// How a program that was open before was read, if it has a project.
fn saved_options(binary: &Path, explicit: Option<&Path>) -> Option<LoadOptions> {
    let hash = || Some(mirage_core::sha256_hex(&std::fs::read(binary).ok()?));
    let known = match explicit {
        Some(path) => path.to_path_buf(),
        None => beside(binary),
    };
    let (path, hash) = match known.exists() {
        true => (known, hash()?),
        // Only programs in read-only folders have a project here.
        false => {
            let hash = hash()?;
            (in_projects(&hash), hash)
        }
    };
    let db = path.exists().then(|| ProjectDb::open(&path))?;
    db.ok()?.load_options(&hash).ok()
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
    let beside = beside(binary);
    match ProjectDb::open(&beside) {
        Ok(db) => Ok((db, beside)),
        Err(_) if !beside.exists() => {
            let path = in_projects(hash);
            std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(text)?;
            Ok((ProjectDb::open(&path).map_err(text)?, path))
        }
        Err(err) => Err(text(err)),
    }
}

#[cfg(test)]
pub mod tests {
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
        let program = worker
            .load("fake.exe".into(), Some(db.clone()), None)
            .unwrap();
        assert_eq!(program.functions.len(), 1);
        (worker, db)
    }

    /// A program with one function, for tests of other modules.
    pub fn program() -> Program {
        // Tests run at the same time and must not share a file.
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("mirage-one-{}-{n}.sqlite", std::process::id());
        let db = std::env::temp_dir().join(name);
        let worker = WorkerHandle::spawn(Box::new(FakeEngine::default()));
        let program = worker.load("fake.exe".into(), Some(db.clone()), None);
        let _ = std::fs::remove_file(db);
        program.unwrap()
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
