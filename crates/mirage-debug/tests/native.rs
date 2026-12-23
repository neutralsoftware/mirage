//! Debugs a program of this system. Linux needs gdbserver for it, Windows needs nothing. macOS asks
//! for a password unless its developer mode is on, so it is left out.
#![cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]

mod common;

use std::time::{Duration, Instant};

use common::{Program, fixture, stopped};
use mirage_debug::{Event, Reason, Session, Start, attachable};

const FILE: &str = if cfg!(windows) {
    "native.exe"
} else {
    "native"
};

fn is_missing() -> bool {
    let missing = !cfg!(windows)
        && !std::process::Command::new("gdbserver")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success());
    if missing {
        eprintln!("gdbserver is not installed");
    }
    missing
}

fn launch(program: &Program, arguments: &[&str], first_stop: Option<&str>) -> Session {
    let arguments = arguments.iter().map(|a| a.to_string()).collect();
    Session::start(
        &program.info,
        Start::Launch { arguments },
        Vec::new(),
        first_stop.map(|name| program.at(name)),
        program.code(),
    )
}

/// Everything the program writes, and how it ends.
fn rest(session: &Session) -> (String, String) {
    let mut out = String::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        match session.next() {
            Some(Event::Output(text)) => out += &text,
            Some(Event::Ended(how)) => return (out, how),
            Some(Event::Refused(problem)) => panic!("{problem}"),
            Some(Event::Stopped(stop)) => panic!("{stop:x?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("the program does not end");
}

/// A program that does not outlive its test.
struct Ended(std::process::Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn walk(file: &str) {
    if is_missing() {
        return;
    }
    let program = Program::open(&fixture(file));
    let session = launch(&program, &["two words"], Some("main"));
    let first = stopped(&session);
    let place = |address: u64| address.wrapping_sub(first.slide);
    assert_eq!(place(first.pc), program.at("main"));
    // Windows may leave a program where it wants to be.
    assert!(cfg!(windows) || first.slide != 0);
    if cfg!(windows) {
        assert!(first.modules.len() > 1, "{:?}", first.modules);
    }

    let factorial = program.at("factorial");
    session.set_breakpoints(vec![factorial]);
    for depth in 1..=4 {
        session.go();
        let stop = stopped(&session);
        assert_eq!(
            (place(stop.pc), &stop.reason),
            (factorial, &Reason::Breakpoint)
        );
        let names: Vec<_> = stop
            .frames
            .iter()
            .enumerate()
            .map(|(n, f)| program.around(place(f.pc) - u64::from(n > 0)))
            .collect();
        assert!(
            names[..depth].iter().all(|n| *n == "factorial"),
            "{names:?}"
        );
        assert_eq!(names[depth], "main", "{names:?}");
    }
    session.set_breakpoints(Vec::new());
    session.step_out();
    let outside = stopped(&session);
    assert_eq!(program.around(place(outside.pc)), "factorial");

    // Nobody sees the marks of breakpoints, and memory can be changed.
    session.set_breakpoints(vec![program.at("main")]);
    let code = session.reader().read(program.at("main"), 16).unwrap();
    assert!(!code.contains(&0xcc), "{code:x?}");
    session
        .reader()
        .write(program.at("status"), vec![7, 0, 0, 0])
        .unwrap();
    session.set_breakpoints(Vec::new());
    session.go();
    let (output, how) = rest(&session);
    assert!(output.contains("two words: 24"), "{output:?}");
    assert!(how.contains('7'), "{how}");
}

#[test]
fn follows_a_program_to_its_end() {
    walk(FILE);
}

/// A 32-bit program under a 64-bit system.
#[test]
#[cfg(windows)]
fn follows_a_narrow_program_to_its_end() {
    walk("native32.exe");
}

#[test]
fn steps_through_main() {
    if is_missing() {
        return;
    }
    let program = Program::open(&fixture(FILE));
    let session = launch(&program, &["steps"], Some("main"));
    let mut stop = stopped(&session);
    let mut over = Vec::new();
    // Steps over calls never show the inside of another function.
    loop {
        over.push(stop.pc);
        session.step_over();
        stop = stopped(&session);
        if program.around(stop.pc.wrapping_sub(stop.slide)) != "main" || over.len() > 300 {
            break;
        }
    }
    assert!((15..300).contains(&over.len()), "{}", over.len());
    session.finish(true);
}

#[test]
fn reports_a_crash() {
    if is_missing() {
        return;
    }
    let program = Program::open(&fixture(FILE));
    let session = launch(&program, &["crash"], None);
    let stop = stopped(&session);
    let Reason::Signal(name) = &stop.reason else {
        panic!("{:?}", stop.reason)
    };
    assert!(name.contains("SEGV") || name.contains("ACCESS"), "{name}");
    assert_eq!(program.around(stop.pc.wrapping_sub(stop.slide)), "main");
}

#[test]
fn attaches_and_lets_go() {
    if is_missing() {
        return;
    }
    let path = fixture(FILE);
    let program = Program::open(&path);
    let child = std::process::Command::new(&path)
        .arg("wait")
        .stdout(std::process::Stdio::null())
        .spawn();
    let mut child = Ended(child.unwrap());
    std::thread::sleep(Duration::from_millis(300));
    assert!(attachable(&path).contains(&child.0.id()));
    let process = child.0.id();
    let start = Start::Attach { process };
    let session = Session::start(&program.info, start, Vec::new(), None, program.code());
    assert_eq!(stopped(&session).reason, Reason::Attached);

    session.go();
    std::thread::sleep(Duration::from_millis(200));
    session.pause();
    assert_eq!(stopped(&session).reason, Reason::Paused);
    // A breakpoint that is set while the program runs.
    session.go();
    std::thread::sleep(Duration::from_millis(100));
    session.set_breakpoints(vec![program.at("factorial")]);
    let stop = stopped(&session);
    assert_eq!(stop.reason, Reason::Breakpoint);
    session.set_breakpoints(Vec::new());
    session.finish(false);
    let how = rest(&session).1;
    assert!(how.contains("goes on"), "{how}");
    std::thread::sleep(Duration::from_millis(200));
    assert!(child.0.try_wait().unwrap().is_none(), "it should still run");
}
