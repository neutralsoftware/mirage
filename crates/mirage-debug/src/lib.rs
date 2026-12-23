//! Runs a program under control: breakpoints, steps, registers and memory.
//!
//! `Session` is what a user interface talks to. Below it is a `Backend`, either a debug server
//! that speaks GDB's remote protocol (gdbserver, lldb-server, Apple's debugserver, QEMU, OpenOCD)
//! or, on Windows, the system itself.

mod code;
mod gdb;
mod launch;
mod machine;
mod packet;
#[cfg(not(all(windows, target_arch = "x86_64")))]
mod server;
mod session;
mod unwind;
#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

pub use code::ProgramCode;
pub use launch::{Start, attachable, can_run, split_arguments};
pub use session::{Code, Event, Reader, Session};

pub type Result<T, E = String> = std::result::Result<T, E>;

pub type ThreadId = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Register {
    pub name: String,
    pub bits: u16,
    pub value: u128,
    pub group: Group,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    General,
    /// Status and control registers.
    System,
    /// Floating point and vectors.
    Vector,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: ThreadId,
    pub name: Option<String>,
}

/// A file mapped into the process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub path: String,
    pub base: u64,
    /// Unknown on some systems.
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub pc: u64,
    pub sp: u64,
    /// Found by looking through the stack, so it may be left over from an earlier call.
    pub is_guess: bool,
}

/// Why the program is not running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It has just been started, or attached to.
    Attached,
    Breakpoint,
    Step,
    /// The user asked for it.
    Paused,
    /// Such as `SIGSEGV`, with what is known about it.
    Signal(String),
}

/// Everything about a program that stands still.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub reason: Reason,
    pub thread: ThreadId,
    pub threads: Vec<Thread>,
    pub pc: u64,
    pub sp: u64,
    pub registers: Vec<Register>,
    pub frames: Vec<Frame>,
    pub modules: Vec<Module>,
    /// What to add to an address of the file to get the one in memory.
    pub slide: u64,
}

/// What a backend saw while the program was running.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    Stopped { thread: ThreadId, cause: Cause },
    Output(String),
    Exited(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    /// A breakpoint or a finished step.
    Trap,
    /// The answer to `interrupt`.
    Interrupt,
    Signal(String),
}

/// A way to control a program. All addresses are those in memory.
pub trait Backend {
    fn threads(&mut self) -> Result<Vec<Thread>>;
    fn registers(&mut self, thread: ThreadId) -> Result<Vec<Register>>;
    fn set_register(&mut self, thread: ThreadId, name: &str, value: u128) -> Result<()>;
    /// Reads as much as there is, which may be less than `len`.
    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>>;
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()>;
    /// `kind` is what GDB calls it: the size of the instruction, with exceptions on ARM.
    fn insert(&mut self, address: u64, kind: usize) -> Result<()>;
    fn remove(&mut self, address: u64, kind: usize) -> Result<()>;
    /// Lets all threads run, or one of them execute one instruction.
    fn resume(&mut self, step: Option<ThreadId>) -> Result<()>;
    fn interrupt(&mut self) -> Result<()>;
    /// What happened, or `None` when nothing did for a moment.
    fn wait(&mut self) -> Result<Option<Seen>>;
    /// What a program that has ended wrote just before.
    fn last_output(&mut self) -> Vec<String>;
    fn modules(&mut self) -> Vec<Module> {
        Vec::new()
    }
    /// How far the program is from where its file says it should be.
    fn slide(&mut self, program: &launch::Program) -> u64;
    /// Ends the program, or lets it go on without a debugger.
    fn finish(&mut self, kill: bool);
}

/// Pipes may lag a little behind the end of a program.
fn drain(output: &std::sync::mpsc::Receiver<String>) -> Vec<String> {
    let patience = std::time::Duration::from_millis(300);
    std::iter::from_fn(|| output.recv_timeout(patience).ok()).collect()
}
