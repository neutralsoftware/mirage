use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mirage_core::{AnalysisEngine, BinaryInfo};
use mirage_debug::{Code, Event, ProgramCode, Session, Snapshot};
use mirage_ghidra::GhidraEngine;

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The next stop. Fails when the program ends instead, or goes on for too long.
pub fn stopped(session: &Session) -> Arc<Snapshot> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        match session.next() {
            Some(Event::Stopped(snapshot)) => return snapshot,
            Some(Event::Refused(problem) | Event::Ended(problem)) => panic!("{problem}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("the program does not stop");
}

/// An analyzed program.
pub struct Program {
    engine: Arc<GhidraEngine>,
    pub info: BinaryInfo,
    names: Vec<(u64, String)>,
}

impl Program {
    pub fn open(path: &Path) -> Self {
        let mut engine = GhidraEngine::new();
        engine.load_binary(path).unwrap();
        let functions = engine.functions().unwrap();
        Self {
            info: engine.binary_info().unwrap().clone(),
            names: functions.into_iter().map(|f| (f.address, f.name)).collect(),
            engine: Arc::new(engine),
        }
    }

    pub fn code(&self) -> Box<dyn Code> {
        let decoder = self.engine.clone();
        Box::new(ProgramCode::new(
            &self.info,
            &self.engine.functions().unwrap(),
            Box::new(move |address, count| decoder.disassemble(address, count).unwrap_or_default()),
        ))
    }

    /// The address of a function or a variable.
    pub fn at(&self, name: &str) -> u64 {
        let function = self.names.iter().find(|(_, known)| known == name);
        function.map(|(address, _)| *address).unwrap_or_else(|| {
            let data = self.engine.data_symbols().unwrap();
            data.iter().find(|d| d.name == name).unwrap().address
        })
    }

    /// The function around an address.
    pub fn around(&self, address: u64) -> &str {
        let before = self.names.iter().filter(|(start, _)| *start <= address);
        before
            .max_by_key(|(start, _)| start)
            .map_or("", |(_, name)| name)
    }
}
