//! Keeps a program under control on a thread of its own, so that nothing else has to wait for it.
//!
//! Addresses of the open file are used on the outside. The session moves them to where the system
//! has put the program, and back.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use mirage_core::BinaryInfo;

use crate::launch::{self, Program, Start};
use crate::machine::{self, Roles};
use crate::unwind::Unwinder;
use crate::{Backend, Cause, Reason, Result, Seen, Snapshot, ThreadId};

/// What the session has to know about the code. Addresses are those of the file.
pub trait Code: Send {
    fn contains(&self, address: u64) -> bool;
    /// Where the function around an address begins.
    fn function_start(&self, address: u64) -> Option<u64>;
    /// Whether the instruction before this one is a call.
    fn is_return(&self, address: u64) -> bool;
    /// Where execution goes on after the call at this address, or `None` if it is not a call.
    fn after_call(&self, address: u64) -> Option<u64>;
    /// What GDB calls the kind of a breakpoint here: mostly the size of the instruction.
    fn breakpoint_kind(&self, address: u64) -> usize;
}

#[derive(Clone, Debug)]
pub enum Event {
    Running,
    Stopped(Arc<Snapshot>),
    Output(String),
    /// A command that could not be carried out. The program is where it was.
    Refused(String),
    /// The session is over.
    Ended(String),
}

enum Order {
    Continue,
    Pause,
    Into,
    Over,
    Out,
    RunTo(u64),
    Breakpoints(Vec<u64>),
    Thread(ThreadId),
    Register(String, u128),
    Read(u64, usize, Sender<Result<Vec<u8>>>),
    Write(u64, Vec<u8>, Sender<Result<()>>),
    Finish { kill: bool },
}

/// A program that is being debugged. Dropping this ends the program if the session started it.
pub struct Session {
    orders: Sender<Order>,
    events: Receiver<Event>,
    cancelled: Arc<AtomicBool>,
    is_ours: bool,
}

impl Session {
    /// A program that is started here first stops at `first_stop`, or else at a breakpoint.
    pub fn start(
        info: &BinaryInfo,
        start: Start,
        breakpoints: Vec<u64>,
        first_stop: Option<u64>,
        code: Box<dyn Code>,
    ) -> Self {
        let (orders, inbox) = mpsc::channel();
        let (outbox, events) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let program = Program::from(info);
        let is_ours = matches!(start, Start::Launch { .. });
        std::thread::spawn(move || {
            let is_cancelled = || stop.load(Ordering::Relaxed);
            let how = launch::open(&program, &start, &is_cancelled).and_then(|backend| {
                let mut worker = Worker::new(backend, &program, code, inbox, outbox.clone());
                worker.breakpoints(breakpoints);
                worker.run(matches!(start, Start::Launch { .. }), first_stop)
            });
            let _ = outbox.send(Event::Ended(how.unwrap_or_else(|problem| problem)));
        });
        Self {
            orders,
            events,
            cancelled,
            is_ours,
        }
    }

    /// Whether the session has started the program, and so ends it.
    pub fn is_ours(&self) -> bool {
        self.is_ours
    }

    /// Ends the program, or leaves it alone if it was running before.
    pub fn stop(&self) {
        self.finish(self.is_ours);
    }

    pub fn next(&self) -> Option<Event> {
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Event::Ended("The debugger has stopped".into()))
            }
        }
    }

    fn order(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    pub fn go(&self) {
        self.order(Order::Continue);
    }

    pub fn pause(&self) {
        self.order(Order::Pause);
    }

    /// Executes one instruction. Calls into other libraries are executed whole.
    pub fn step_into(&self) {
        self.order(Order::Into);
    }

    pub fn step_over(&self) {
        self.order(Order::Over);
    }

    /// Runs until the function returns.
    pub fn step_out(&self) {
        self.order(Order::Out);
    }

    pub fn run_to(&self, address: u64) {
        self.order(Order::RunTo(address));
    }

    /// Replaces all breakpoints.
    pub fn set_breakpoints(&self, addresses: Vec<u64>) {
        self.order(Order::Breakpoints(addresses));
    }

    pub fn select_thread(&self, thread: ThreadId) {
        self.order(Order::Thread(thread));
    }

    pub fn set_register(&self, name: String, value: u128) {
        self.order(Order::Register(name, value));
    }

    /// Reads memory while the program stands still. Do not call this on a thread that draws.
    pub fn reader(&self) -> Reader {
        Reader(self.orders.clone())
    }

    /// Ends the program, or lets it go on without a debugger.
    pub fn finish(&self, kill: bool) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.order(Order::Finish { kill });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
pub struct Reader(Sender<Order>);

impl Reader {
    fn answer<T>(&self, order: impl FnOnce(Sender<Result<T>>) -> Order) -> Result<T> {
        const GONE: &str = "The program is not being debugged any more";
        let (sender, receiver) = mpsc::channel();
        self.0.send(order(sender)).map_err(|_| GONE.to_string())?;
        let answer = receiver.recv_timeout(Duration::from_secs(10));
        answer.map_err(|_| GONE.to_string())?
    }

    pub fn read(&self, address: u64, len: usize) -> Result<Vec<u8>> {
        self.answer(|sender| Order::Read(address, len, sender))
    }

    pub fn write(&self, address: u64, bytes: Vec<u8>) -> Result<()> {
        self.answer(|sender| Order::Write(address, bytes, sender))
    }
}

/// Where a program should stop next, besides at breakpoints. Addresses are those in memory.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal {
    /// Wherever something happens.
    Any,
    /// After one instruction.
    Step,
    /// At this address, once the stack is no deeper than it was.
    Until {
        address: u64,
        sp: u64,
        thread: Option<ThreadId>,
    },
}

struct Worker {
    backend: Box<dyn Backend>,
    code: Box<dyn Code>,
    unwinder: Unwinder,
    roles: Roles,
    slide: u64,
    inbox: Receiver<Order>,
    outbox: Sender<Event>,
    /// In memory, with the kind of each.
    breakpoints: BTreeMap<u64, usize>,
    /// Those that the backend has been told about.
    inserted: BTreeMap<u64, usize>,
    thread: ThreadId,
    pc: u64,
    sp: u64,
    is_running: bool,
    goal: Goal,
}

impl Worker {
    fn new(
        mut backend: Box<dyn Backend>,
        program: &Program,
        code: Box<dyn Code>,
        inbox: Receiver<Order>,
        outbox: Sender<Event>,
    ) -> Self {
        let slide = backend.slide(program);
        let pointer = program.pointer_size;
        Self {
            slide,
            backend,
            code,
            unwinder: Unwinder::new(&program.path, program.arch, program.big_endian, pointer),
            roles: machine::roles(program.arch),
            inbox,
            outbox,
            breakpoints: BTreeMap::new(),
            inserted: BTreeMap::new(),
            thread: 0,
            pc: 0,
            sp: 0,
            is_running: false,
            goal: Goal::Any,
        }
    }

    fn say(&self, event: Event) {
        let _ = self.outbox.send(event);
    }

    fn place(&self, address: u64) -> u64 {
        address.wrapping_sub(self.slide)
    }

    /// An address of the file is one of the program. All others are already in memory.
    fn memory(&self, address: u64) -> u64 {
        match self.code.contains(address) {
            true => address.wrapping_add(self.slide),
            false => address,
        }
    }

    fn breakpoints(&mut self, addresses: Vec<u64>) {
        self.breakpoints = addresses
            .into_iter()
            .map(|address| {
                let kind = self.code.breakpoint_kind(address);
                (address.wrapping_add(self.slide), kind)
            })
            .collect();
    }

    /// Runs until the session is over and returns how it ended.
    fn run(&mut self, is_new: bool, first_stop: Option<u64>) -> Result<String> {
        let first = self.backend.threads()?.first().map(|thread| thread.id);
        self.look(first.unwrap_or(1))?;
        // The system starts programs in its own code. Nobody asked to see that.
        if is_new {
            if let Some(address) = first_stop {
                self.goal = Goal::Until {
                    address: address.wrapping_add(self.slide),
                    sp: 0,
                    thread: None,
                };
            }
            self.start()?;
        } else {
            self.report(Reason::Attached)?;
        }
        loop {
            // While it runs, `wait` below is what takes the time.
            let order = match self.is_running {
                true => match self.inbox.try_recv() {
                    Ok(order) => Some(order),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Order::Finish { kill: is_new }),
                },
                false => Some(self.inbox.recv().unwrap_or(Order::Finish { kill: is_new })),
            };
            if let Some(Order::Finish { kill }) = order {
                self.finish(kill);
                return Ok(match kill {
                    true => "The program was ended".into(),
                    false => "The program goes on without the debugger".into(),
                });
            }
            if let Some(order) = order {
                let was_running = self.is_running;
                if let Err(problem) = self.obey(order) {
                    self.say(Event::Refused(problem));
                    // It may have been announced as running already.
                    if !was_running && !self.is_running {
                        self.report(Reason::Paused)?;
                    }
                }
            }
            if self.is_running
                && let Some(seen) = self.backend.wait()?
                && let Some(end) = self.see(seen)?
            {
                self.backend.finish(true);
                return Ok(end);
            }
        }
    }

    fn finish(&mut self, kill: bool) {
        if self.is_running && !kill {
            // Only a program that stands still can be let go.
            let _ = self.backend.interrupt();
            for _ in 0..100 {
                if matches!(self.backend.wait(), Ok(Some(Seen::Stopped { .. })) | Err(_)) {
                    break;
                }
            }
        }
        if !kill {
            self.remove_breakpoints();
        }
        self.backend.finish(kill);
    }

    fn obey(&mut self, order: Order) -> Result<()> {
        const RUNS: &str = "Pause the program first";
        match order {
            Order::Pause => {
                if self.is_running {
                    self.backend.interrupt()?;
                }
                return Ok(());
            }
            Order::Read(_, _, sender) if self.is_running => {
                let _ = sender.send(Err(RUNS.into()));
                return Ok(());
            }
            Order::Write(_, _, sender) if self.is_running => {
                let _ = sender.send(Err(RUNS.into()));
                return Ok(());
            }
            Order::Read(address, len, sender) => {
                let address = self.memory(address);
                let _ = sender.send(self.backend.read(address, len));
                return Ok(());
            }
            Order::Write(address, bytes, sender) => {
                let address = self.memory(address);
                let _ = sender.send(self.backend.write(address, &bytes));
                return Ok(());
            }
            Order::Breakpoints(addresses) if self.is_running => {
                // Memory can only be changed while the program stands still, so it stops for a
                // moment that nobody sees.
                let goal = self.goal;
                self.backend.interrupt()?;
                for _ in 0..200 {
                    match self.backend.wait()? {
                        Some(Seen::Stopped {
                            thread,
                            cause: Cause::Interrupt,
                        }) => {
                            self.is_running = false;
                            self.look(thread)?;
                            self.breakpoints(addresses);
                            self.goal = goal;
                            return self.start();
                        }
                        Some(Seen::Output(text)) => self.say(Event::Output(text)),
                        Some(seen) => {
                            self.breakpoints(addresses);
                            if let Some(end) = self.see(seen)? {
                                return Err(end);
                            }
                            return Ok(());
                        }
                        None => {}
                    }
                }
                return Err("The program does not stop to take the breakpoint".into());
            }
            _ if self.is_running => return Err(RUNS.into()),
            _ => {}
        }
        match order {
            Order::Continue => self.goal = Goal::Any,
            Order::Into => self.goal = Goal::Step,
            Order::Over => {
                let next = self.code.after_call(self.place(self.pc));
                self.goal = match next {
                    Some(next) => Goal::Until {
                        address: next.wrapping_add(self.slide),
                        sp: self.sp,
                        thread: Some(self.thread),
                    },
                    None => Goal::Step,
                };
            }
            Order::Out => {
                let frames = self.frames()?;
                let caller = frames
                    .get(1)
                    .ok_or("Mirage cannot tell where this returns to")?;
                self.goal = Goal::Until {
                    address: caller.pc,
                    sp: caller.sp,
                    thread: Some(self.thread),
                };
            }
            Order::RunTo(address) => {
                self.goal = Goal::Until {
                    address: self.memory(address),
                    sp: 0,
                    thread: None,
                };
            }
            Order::Breakpoints(addresses) => {
                self.breakpoints(addresses);
                return Ok(());
            }
            Order::Thread(thread) => {
                self.look(thread)?;
                return self.report(Reason::Paused);
            }
            Order::Register(name, value) => {
                self.backend.set_register(self.thread, &name, value)?;
                self.look(self.thread)?;
                return self.report(Reason::Paused);
            }
            _ => return Ok(()),
        }
        self.start()?;
        Ok(())
    }

    /// Lets the program go on towards the goal.
    fn start(&mut self) -> Result<()> {
        self.say(Event::Running);
        if self.goal == Goal::Step {
            // The breakpoint of this very instruction must not be in the way.
            self.remove_breakpoints();
            self.backend.resume(Some(self.thread))?;
            self.is_running = true;
            return Ok(());
        }
        let is_on_breakpoint = self.breakpoints.contains_key(&self.pc)
            || matches!(self.goal, Goal::Until { address, .. } if address == self.pc);
        if is_on_breakpoint {
            self.remove_breakpoints();
            self.backend.resume(Some(self.thread))?;
            self.is_running = true;
            // Threads that wait for each other may keep it from finishing.
            for _ in 0..50 {
                match self.backend.wait()? {
                    Some(Seen::Stopped {
                        thread,
                        cause: Cause::Trap,
                    }) => {
                        self.is_running = false;
                        self.look(thread)?;
                        break;
                    }
                    Some(Seen::Output(text)) => self.say(Event::Output(text)),
                    Some(seen) => {
                        return match self.see(seen)? {
                            Some(end) => Err(end),
                            None => Ok(()),
                        };
                    }
                    None => {}
                }
            }
            if self.is_running {
                return Ok(());
            }
            // One instruction may have been all it took.
            if let Goal::Until { address, sp, .. } = self.goal
                && self.pc == address
                && self.sp >= sp
            {
                return self.report(Reason::Step);
            }
            if self.breakpoints.contains_key(&self.pc) {
                return self.report(Reason::Breakpoint);
            }
        }
        self.insert_breakpoints()?;
        self.backend.resume(None)?;
        self.is_running = true;
        Ok(())
    }

    fn insert_breakpoints(&mut self) -> Result<()> {
        let mut wanted = self.breakpoints.clone();
        if let Goal::Until { address, .. } = self.goal {
            let kind = self.code.breakpoint_kind(self.place(address));
            wanted.entry(address).or_insert(kind);
        }
        let extra: Vec<(u64, usize)> = self
            .inserted
            .iter()
            .filter(|(address, _)| !wanted.contains_key(address))
            .map(|(&address, &kind)| (address, kind))
            .collect();
        for (address, kind) in extra {
            self.backend.remove(address, kind)?;
            self.inserted.remove(&address);
        }
        for (address, kind) in wanted {
            if !self.inserted.contains_key(&address) {
                self.backend
                    .insert(address, kind)
                    .map_err(|err| format!("{:#x}: {err}", self.place(address)))?;
                self.inserted.insert(address, kind);
            }
        }
        Ok(())
    }

    fn remove_breakpoints(&mut self) {
        for (address, kind) in std::mem::take(&mut self.inserted) {
            let _ = self.backend.remove(address, kind);
        }
    }

    /// Handles what happened. Returns a text when the program is gone.
    fn see(&mut self, seen: Seen) -> Result<Option<String>> {
        let (thread, cause) = match seen {
            Seen::Output(text) => {
                self.say(Event::Output(text));
                return Ok(None);
            }
            Seen::Exited(how) => {
                for text in self.backend.last_output() {
                    self.say(Event::Output(text));
                }
                return Ok(Some(how));
            }
            Seen::Stopped { thread, cause } => (thread, cause),
        };
        self.is_running = false;
        self.look(thread)?;
        match cause {
            Cause::Interrupt => self.report(Reason::Paused)?,
            Cause::Signal(name) => self.report(Reason::Signal(name))?,
            Cause::Trap => {
                let is_breakpoint = self.breakpoints.contains_key(&self.pc);
                match self.goal {
                    Goal::Step => {
                        // Code of other libraries is left by running until it returns.
                        let was_inside = self.code.contains(self.place(self.pc));
                        if !was_inside && let Some(caller) = self.caller_inside()? {
                            self.goal = caller;
                            self.start()?;
                        } else {
                            self.report(Reason::Step)?;
                        }
                    }
                    Goal::Until {
                        address,
                        sp,
                        thread: wanted,
                    } if self.pc == address => {
                        let is_there =
                            self.sp >= sp && wanted.is_none_or(|wanted| wanted == thread);
                        if is_there {
                            self.report(Reason::Step)?;
                        } else if is_breakpoint {
                            self.report(Reason::Breakpoint)?;
                        } else {
                            // The same place, deeper in a recursion or in another thread.
                            self.start()?;
                        }
                    }
                    _ if is_breakpoint => self.report(Reason::Breakpoint)?,
                    _ => self.report(Reason::Signal("a trap in the program".into()))?,
                }
            }
        }
        Ok(None)
    }

    /// Where the program comes back from code that is not its own.
    fn caller_inside(&mut self) -> Result<Option<Goal>> {
        let frames = self.frames()?;
        let caller = frames
            .iter()
            .skip(1)
            .find(|frame| self.code.contains(self.place(frame.pc)));
        Ok(caller.map(|frame| Goal::Until {
            address: frame.pc,
            sp: frame.sp,
            thread: Some(self.thread),
        }))
    }

    /// Finds out where a thread stands.
    fn look(&mut self, thread: ThreadId) -> Result<Vec<crate::Register>> {
        let registers = self.backend.registers(thread)?;
        let mask = match self.unwinder.is_arm() {
            true => !1,
            false => !0,
        };
        self.thread = thread;
        self.pc = machine::value(&registers, self.roles.pc).unwrap_or(0) & mask;
        self.sp = machine::value(&registers, self.roles.sp).unwrap_or(0);
        Ok(registers)
    }

    fn frames(&mut self) -> Result<Vec<crate::Frame>> {
        let registers = self.backend.registers(self.thread)?;
        let backend = &mut self.backend;
        let mut read = |address, len| backend.read(address, len).unwrap_or_default();
        Ok(self
            .unwinder
            .frames(&registers, self.slide, self.code.as_ref(), &mut read))
    }

    fn report(&mut self, reason: Reason) -> Result<()> {
        self.is_running = false;
        self.goal = Goal::Any;
        // Nobody should find our marks in the memory of a program that stands still.
        self.remove_breakpoints();
        let registers = self.look(self.thread)?;
        let snapshot = Snapshot {
            reason,
            thread: self.thread,
            threads: self.backend.threads()?,
            pc: self.pc,
            sp: self.sp,
            frames: self.frames()?,
            modules: self.backend.modules(),
            registers,
            slide: self.slide,
        };
        self.say(Event::Stopped(Arc::new(snapshot)));
        Ok(())
    }
}
