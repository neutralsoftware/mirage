//! Debugs `count.c` on the boards of QEMU, for every machine whose emulator is installed.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mirage_core::AnalysisEngine;
use mirage_debug::{Event, ProgramCode, Reason, Session, Snapshot, Start};
use mirage_ghidra::GhidraEngine;

struct Board {
    child: Child,
    port: u16,
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Starts a board that waits for a debugger, unless its emulator is missing.
fn board(emulator: &str, options: &[&str], program: &Path) -> Option<Board> {
    let port = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = port.local_addr().unwrap().port();
    let child = Command::new(emulator)
        .args(options)
        .args(["-display", "none", "-monitor", "none", "-serial", "none"])
        .args(["-S", "-gdb", &format!("tcp:127.0.0.1:{port}")])
        .arg("-kernel")
        .arg(program)
        .stdin(Stdio::null())
        .spawn();
    match child {
        Ok(child) => Some(Board { child, port }),
        Err(_) => {
            eprintln!("{emulator} is not installed");
            None
        }
    }
}

fn stopped(session: &Session) -> Arc<Snapshot> {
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

fn debug(emulator: &str, options: &[&str], file: &str) {
    let path = fixture(file);
    let Some(board) = board(emulator, options, &path) else {
        return;
    };

    let mut engine = GhidraEngine::new();
    engine.load_binary(&path).unwrap();
    let info = engine.binary_info().unwrap().clone();
    let functions = engine.functions().unwrap();
    let at = |name: &str| functions.iter().find(|f| f.name == name).unwrap().address;
    let (run, count, factorial) = (at("run"), at("count"), at("factorial"));
    let around = |address: u64| {
        let of = functions.iter().filter(|f| f.address <= address);
        of.max_by_key(|f| f.address).map_or("", |f| f.name.as_str())
    };
    let engine = Arc::new(engine);
    let decoder = engine.clone();
    let code = ProgramCode::new(
        &info,
        &functions,
        Box::new(move |address, count| decoder.disassemble(address, count).unwrap_or_default()),
    );
    let connect = Start::Connect {
        address: board.port.to_string(),
    };
    let session = Session::start(&info, connect, Vec::new(), None, Box::new(code));
    let first = stopped(&session);
    assert_eq!(first.reason, Reason::Attached);
    assert_eq!(first.slide, 0);
    assert!(first.registers.len() > 10);

    // A breakpoint, several times in a row.
    session.set_breakpoints(vec![count]);
    session.go();
    for _ in 0..3 {
        let stop = stopped(&session);
        assert_eq!((stop.pc, &stop.reason), (count, &Reason::Breakpoint));
        assert_eq!(around(stop.frames[1].pc - 1), "run", "{:x?}", stop.frames);
        session.go();
    }

    // Down to the innermost call: the whole recursion is on the stack.
    stopped(&session);
    session.set_breakpoints(vec![factorial]);
    let mut deepest = Vec::new();
    for _ in 0..12 {
        session.go();
        let stop = stopped(&session);
        assert_eq!(stop.pc, factorial);
        let names: Vec<_> = stop
            .frames
            .iter()
            .enumerate()
            .map(|(n, f)| around(f.pc - u64::from(n > 0)))
            .collect();
        assert!(
            names.ends_with(&["count", "run"]) || names.ends_with(&["count", "run", "_start"]),
            "{names:?}"
        );
        if names.len() > deepest.len() {
            deepest = names.iter().map(|n| n.to_string()).collect();
        }
    }
    assert!(deepest.len() >= 6, "{deepest:?}");

    // Out of it, back to where it was called from.
    let inside = {
        session.go();
        stopped(&session)
    };
    session.set_breakpoints(Vec::new());
    session.step_out();
    let outside = stopped(&session);
    assert_eq!(outside.pc, inside.frames[1].pc);
    assert_eq!(outside.reason, Reason::Step);

    // Steps over calls stay in the function, steps into them do not.
    session.run_to(count);
    assert_eq!(stopped(&session).pc, count);
    let mut seen = Vec::new();
    for _ in 0..40 {
        session.step_over();
        let stop = stopped(&session);
        if around(stop.pc) != "count" {
            break;
        }
        seen.push(stop.pc);
    }
    assert!(seen.len() >= 4, "{seen:x?}");
    session.run_to(count);
    stopped(&session);
    let mut went_in = false;
    for _ in 0..40 {
        session.step_into();
        went_in |= stopped(&session).pc == factorial;
    }
    assert!(went_in);

    // Memory, and a running program that is paused.
    session.go();
    std::thread::sleep(Duration::from_millis(60));
    session.pause();
    let paused = stopped(&session);
    assert_eq!(paused.reason, Reason::Paused);
    let counter = engine.data_symbols().unwrap();
    let counter = counter
        .iter()
        .find(|d| d.name == "counter")
        .unwrap()
        .address;
    let bytes = session.reader().read(counter, 8).unwrap();
    assert!(bytes[4..].iter().any(|b| *b != 0), "{bytes:?}");
    session.reader().write(counter, vec![0; 8]).unwrap();
    assert_eq!(session.reader().read(counter, 8).unwrap(), [0; 8]);
    let _ = run;
    session.finish(true);
}

#[test]
fn arm64() {
    debug(
        "qemu-system-aarch64",
        &["-M", "virt", "-cpu", "cortex-a57"],
        "count-arm64.elf",
    );
}

#[test]
fn arm() {
    debug(
        "qemu-system-arm",
        &["-M", "virt", "-cpu", "cortex-a15"],
        "count-arm.elf",
    );
}

#[test]
fn cortex_m() {
    debug("qemu-system-arm", &["-M", "mps2-an385"], "count-cortex.elf");
}

#[test]
fn riscv64() {
    debug(
        "qemu-system-riscv64",
        &["-M", "virt", "-bios", "none"],
        "count-riscv64.elf",
    );
}

#[test]
fn mips() {
    debug("qemu-system-mips", &["-M", "malta"], "count-mips.elf");
}
