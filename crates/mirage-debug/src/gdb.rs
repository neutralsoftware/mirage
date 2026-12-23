//! A client of GDB's remote protocol, for every debug server that speaks it.

use std::collections::HashMap;
use std::io::Read;
use std::net::TcpStream;
use std::process::Child;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use mirage_core::ArchKind;
use serde_json::Value;

use crate::launch::Program;
use crate::machine::{self, Slot};
use crate::packet::{Wire, from_hex, to_hex};
use crate::{Backend, Cause, Module, Register, Result, Seen, Thread, ThreadId};

/// Largest piece of memory to ask for at once.
const PIECE: usize = 1024;

/// How often to look whether the user wants something while the program runs.
const MOMENT: Duration = Duration::from_millis(20);

pub struct Client {
    wire: Wire,
    slots: Vec<Slot>,
    big_endian: bool,
    pointer: u8,
    has_actions: bool,
    is_apple: bool,
    server: Option<Child>,
    /// A process of this computer that was running already.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    attached: Option<u32>,
    /// What the program and the server print.
    output: Receiver<String>,
    /// Raised when the program stopped, and passed on when it continues.
    signal: Option<u8>,
    current: ThreadId,
    names: HashMap<ThreadId, String>,
    interrupted: bool,
}

fn forward(pipe: Option<impl Read + Send + 'static>, sender: &Sender<String>) {
    let (Some(mut pipe), sender) = (pipe, sender.clone()) else {
        return;
    };
    std::thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(len @ 1..) = pipe.read(&mut bytes) {
            let text = without_chatter(&String::from_utf8_lossy(&bytes[..len]));
            if sender.send(text).is_err() {
                return;
            }
        }
    });
}

/// Removes what debug servers say about themselves.
fn without_chatter(text: &str) -> String {
    const CHATTER: [&str; 11] = [
        "Process /",
        "Listening on port",
        "Remote debugging from host",
        "Child exited with status",
        "Child terminated with signal",
        "Killing process",
        "Detaching from process",
        "debugserver-@(#)",
        "Listening to port",
        "Got a connection",
        "Attached; pid =",
    ];
    text.split_inclusive('\n')
        .filter(|line| {
            let is_chatter = CHATTER.iter().any(|start| line.starts_with(start));
            !is_chatter || (line.starts_with("Process /") && !line.contains(" created; pid = "))
        })
        .collect()
}

/// Names of the signals that end programs, as GDB numbers them.
fn signal_name(signal: u8) -> String {
    let name = match signal {
        1 => "SIGHUP: the terminal is gone",
        3 => "SIGQUIT",
        4 => "SIGILL: not an instruction",
        6 => "SIGABRT: the program gave up",
        7 => "SIGEMT",
        8 => "SIGFPE: impossible arithmetic",
        9 => "SIGKILL",
        10 => "SIGBUS: misplaced memory access",
        11 => "SIGSEGV: no access to this memory",
        12 => "SIGSYS: no such system call",
        13 => "SIGPIPE: nobody reads the output",
        14 => "SIGALRM",
        15 => "SIGTERM",
        20 => "SIGCHLD: a child process changed",
        28 => "SIGWINCH",
        30 => "SIGUSR1",
        31 => "SIGUSR2",
        // Mach exceptions of Apple's server.
        0x91 => "EXC_BAD_ACCESS: no access to this memory",
        0x92 => "EXC_BAD_INSTRUCTION: not an instruction",
        0x93 => "EXC_ARITHMETIC: impossible arithmetic",
        0x94 => "EXC_EMULATION",
        0x95 => "EXC_SOFTWARE",
        0x96 => "EXC_BREAKPOINT",
        _ => return format!("signal {signal}"),
    };
    name.into()
}

const INTERRUPT: u8 = 2;
const TRAP: u8 = 5;
const STOP: u8 = 17;

impl Client {
    pub fn new(
        stream: TcpStream,
        mut server: Option<Child>,
        attached: Option<u32>,
        program: &Program,
    ) -> Result<Self> {
        let (sender, output) = mpsc::channel();
        if let Some(server) = &mut server {
            forward(server.stdout.take(), &sender);
            forward(server.stderr.take(), &sender);
        }
        let mut client = Self {
            wire: Wire::new(stream),
            slots: Vec::new(),
            big_endian: program.big_endian,
            pointer: program.pointer_size,
            has_actions: false,
            is_apple: false,
            server,
            attached,
            output,
            signal: None,
            current: 0,
            names: HashMap::new(),
            interrupted: false,
        };
        client.greet(program.arch)?;
        Ok(client)
    }

    fn greet(&mut self, arch: ArchKind) -> Result<()> {
        let question = "qSupported:swbreak+;hwbreak+;vContSupported+;xmlRegisters=i386,arm,mips";
        let features = self.wire.ask_text(question)?;
        if features.contains("QStartNoAckMode+") && self.wire.ask("QStartNoAckMode")? == b"OK" {
            self.wire.acknowledges = false;
        }
        let actions = self.wire.ask_text("vCont?")?;
        self.has_actions = actions.contains(";c") && actions.contains(";s");
        let host = self.wire.ask_text("qHostInfo")?;
        self.is_apple = host.contains("vendor:apple") || host.contains("ostype:macosx");

        // Where the program stands. Some servers only know their threads after this question.
        let state = self.wire.ask("?")?;
        if let Some(Seen::Exited(how)) = self.stop(&state) {
            return Err(format!("There is no program to debug. {how}"));
        }
        if self.current == 0 {
            self.current = self.first_thread().unwrap_or(1);
        }
        self.signal = None;

        if features.contains("qXfer:features:read+") {
            let wire = &mut self.wire;
            let mut fetch = |name: &str| {
                let document = wire.transfer("features", name).ok()??;
                Some(String::from_utf8_lossy(&document).into_owned())
            };
            if let Some(main) = fetch("target.xml") {
                self.slots = machine::described_slots(&main, &mut fetch);
            }
        }
        if self.slots.is_empty() {
            self.slots = machine::usual_slots(arch, self.pointer);
        }
        Ok(())
    }

    fn first_thread(&mut self) -> Option<ThreadId> {
        let current = self.wire.ask_text("qC").ok()?;
        match current.strip_prefix("QC") {
            Some(id) => parse_thread(id),
            None => self.threads().ok()?.first().map(|t| t.id),
        }
    }

    /// Reads a report about why the program is not running any more.
    fn stop(&mut self, packet: &[u8]) -> Option<Seen> {
        let text = String::from_utf8_lossy(packet).into_owned();
        let code = |text: &str| u8::from_str_radix(text.get(1..3)?, 16).ok();
        match packet.first()? {
            b'S' | b'T' => {
                let mut signal = code(&text)?;
                let (mut mach, mut mach_data) = (None, None);
                for pair in text.get(3..).unwrap_or_default().split(';') {
                    let Some((key, value)) = pair.split_once(':') else {
                        continue;
                    };
                    match key {
                        "thread" => self.current = parse_thread(value)?,
                        "name" => {
                            self.names.insert(self.current, value.into());
                        }
                        "hexname" => {
                            let name = String::from_utf8_lossy(&from_hex(value)).into_owned();
                            self.names.insert(self.current, name);
                        }
                        "metype" => mach = u8::from_str_radix(value, 16).ok(),
                        "medata" => {
                            let last = u64::from_str_radix(value.trim_start_matches("0x"), 16);
                            mach_data = last.ok();
                        }
                        _ => {}
                    }
                }
                // Apple's server reports breakpoints as exceptions.
                match mach {
                    Some(kind @ 1..=5) => signal = 0x90 + kind,
                    Some(6) => signal = TRAP,
                    _ => {}
                }
                let cause = match signal {
                    0 | TRAP => Cause::Trap,
                    INTERRUPT | STOP if self.interrupted => Cause::Interrupt,
                    _ if self.interrupted && signal == 0x95 => Cause::Interrupt,
                    _ => Cause::Signal(match mach_data.filter(|_| signal == 0x91) {
                        Some(address) => format!("{} ({address:#x})", signal_name(signal)),
                        None => signal_name(signal),
                    }),
                };
                self.signal = matches!(cause, Cause::Signal(_)).then_some(signal);
                self.interrupted = false;
                Some(Seen::Stopped {
                    thread: self.current,
                    cause,
                })
            }
            b'W' => Some(Seen::Exited(match code(&text)? {
                0 => "The program has ended".into(),
                code => format!("The program has ended with code {code}"),
            })),
            b'X' => Some(Seen::Exited(format!(
                "The program was ended by {}",
                signal_name(code(&text)?)
            ))),
            b'O' if packet != b"OK" => {
                let text = from_hex(&text[1..]);
                Some(Seen::Output(String::from_utf8_lossy(&text).into_owned()))
            }
            _ => None,
        }
    }

    /// Asks a question whose answer is `OK`.
    fn command(&mut self, question: &str, what: &str) -> Result<()> {
        match self.wire.ask(question)?.as_slice() {
            b"OK" => Ok(()),
            b"" => Err(format!("This debug server cannot {what}")),
            _ => Err(format!("The debug server could not {what}")),
        }
    }

    fn select(&mut self, thread: ThreadId) -> Result<()> {
        // Boards and emulators may have one thread and no such packet.
        self.wire.ask(&format!("Hg{thread:x}")).map(|_| ())
    }

    fn number(&self, bytes: &[u8]) -> u128 {
        let add = |sum: u128, byte: &u8| sum << 8 | u128::from(*byte);
        match self.big_endian {
            true => bytes.iter().take(16).fold(0, add),
            false => bytes.iter().take(16).rev().fold(0, add),
        }
    }

    fn word(&mut self, address: u64) -> Option<u64> {
        let size = usize::from(self.pointer);
        let bytes = self.read(address, size).ok()?;
        (bytes.len() == size).then(|| self.number(&bytes) as u64)
    }

    /// Whether this is where an Apple program begins, rather than one of its libraries.
    fn is_main_image(&mut self, address: u64) -> bool {
        const EXECUTE: u32 = 2;
        let Ok(header) = self.read(address, 16) else {
            return false;
        };
        let field = |at: usize| Some(u32::from_le_bytes(*header.get(at..)?.first_chunk()?));
        matches!(field(0), Some(0xfeed_facf | 0xfeed_face)) && field(12) == Some(EXECUTE)
    }

    fn apple_images(&mut self) -> Vec<Module> {
        let question = r#"jGetLoadedDynamicLibrariesInfos:{"fetch_all_solibs":true}"#;
        let answer = self.wire.ask(question).unwrap_or_default();
        let Ok(answer) = serde_json::from_slice::<Value>(&answer) else {
            return Vec::new();
        };
        let images = answer["images"].as_array().into_iter().flatten();
        images
            .filter_map(|image| {
                let segments = image["segments"].as_array().into_iter().flatten();
                let text = segments.into_iter().find(|s| s["name"] == "__TEXT");
                Some(Module {
                    path: image["pathname"].as_str()?.to_string(),
                    base: image["load_address"].as_u64()?,
                    size: text.and_then(|s| s["vmsize"].as_u64()),
                })
            })
            .collect()
    }

    fn apple_base(&mut self) -> Option<u64> {
        // The system passes the program to the dynamic linker at the top of the stack.
        let registers = self.registers(self.current).ok()?;
        let sp = machine::value(&registers, &["sp", "rsp"])?;
        if let Some(base) = self.word(sp).filter(|&base| base % 0x1000 == 0)
            && self.is_main_image(base)
        {
            return Some(base);
        }
        let images = self.apple_images();
        images
            .iter()
            .map(|image| image.base)
            .find(|&base| self.is_main_image(base))
    }

    /// The entry point in memory, from what Linux tells every program.
    fn linux_entry(&mut self) -> Option<u64> {
        const ENTRY: u64 = 9;
        let table = self.wire.transfer("auxv", "").ok()??;
        let size = usize::from(self.pointer);
        table.chunks_exact(size * 2).find_map(|pair| {
            let (key, value) = pair.split_at(size);
            (self.number(key) as u64 == ENTRY).then(|| self.number(value) as u64)
        })
    }
}

fn parse_thread(text: &str) -> Option<ThreadId> {
    // `p1.2` names the process too.
    let text = text.rsplit('.').next()?;
    u64::from_str_radix(text.trim_start_matches('p'), 16).ok()
}

impl Backend for Client {
    fn threads(&mut self) -> Result<Vec<Thread>> {
        let mut ids = Vec::new();
        let mut answer = self.wire.ask_text("qfThreadInfo")?;
        while let Some(list) = answer.strip_prefix('m') {
            ids.extend(list.split(',').filter_map(parse_thread));
            answer = self.wire.ask_text("qsThreadInfo")?;
        }
        if ids.is_empty() {
            ids.push(self.current.max(1));
        }
        let mut threads = Vec::new();
        for id in ids {
            let mut name = self.names.get(&id).cloned();
            if name.is_none() && !self.is_apple && threads.len() < 64 {
                let extra = self.wire.ask_text(&format!("qThreadExtraInfo,{id:x}"))?;
                let extra = String::from_utf8_lossy(&from_hex(&extra)).into_owned();
                name = Some(extra).filter(|name| !name.is_empty());
            }
            threads.push(Thread { id, name });
        }
        Ok(threads)
    }

    fn registers(&mut self, thread: ThreadId) -> Result<Vec<Register>> {
        self.select(thread)?;
        let answer = self.wire.ask_text("g")?;
        if answer.starts_with('E') && answer.len() == 3 || answer.is_empty() {
            return Err("The debug server does not give the registers".into());
        }
        let mut out = Vec::with_capacity(self.slots.len());
        for slot in self.slots.clone() {
            let (at, len) = (slot.offset.unwrap_or(0) * 2, usize::from(slot.bits) / 4);
            let text = match answer.get(at..at + len) {
                Some(text) => text.to_string(),
                // Not every register fits in the packet.
                None => self.wire.ask_text(&format!("p{:x}", slot.number))?,
            };
            // Registers that a machine does not have are sent as `xx`.
            if text.len() < len || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            out.push(Register {
                value: self.number(&from_hex(&text)),
                name: slot.name,
                bits: slot.bits,
                group: slot.group,
            });
        }
        Ok(out)
    }

    fn set_register(&mut self, thread: ThreadId, name: &str, value: u128) -> Result<()> {
        self.select(thread)?;
        let slot = self.slots.iter().find(|slot| slot.name == name);
        let slot = slot.ok_or("There is no such register")?.clone();
        let len = usize::from(slot.bits) / 8;
        let mut bytes = value.to_le_bytes().to_vec();
        bytes.resize(len, 0);
        if self.big_endian {
            bytes.reverse();
        }
        let question = format!("P{:x}={}", slot.number, to_hex(&bytes));
        if self.wire.ask(&question)? == b"OK" {
            return Ok(());
        }
        // Then all of them have to be written.
        let mut all = from_hex(&self.wire.ask_text("g")?);
        let at = slot.offset.unwrap_or(usize::MAX - len);
        let place = all.get_mut(at..at.saturating_add(len));
        place
            .ok_or("This register cannot be changed")?
            .copy_from_slice(&bytes);
        self.command(&format!("G{}", to_hex(&all)), "change registers")
    }

    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let at = address.wrapping_add(out.len() as u64);
            // Pages end where others may be missing.
            let page = 0x1000 - (at & 0xfff) as usize;
            let piece = (len - out.len()).min(PIECE).min(page);
            let answer = self.wire.ask_text(&format!("m{at:x},{piece:x}"))?;
            let bytes = match answer.len() == 3 && answer.starts_with('E') {
                true => Vec::new(),
                false => from_hex(&answer),
            };
            let is_short = bytes.len() < piece;
            out.extend(bytes);
            if is_short {
                break;
            }
        }
        Ok(out)
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
        for (n, piece) in bytes.chunks(PIECE).enumerate() {
            let at = address + (n * PIECE) as u64;
            let question = format!("M{at:x},{:x}:{}", piece.len(), to_hex(piece));
            self.command(&question, "write to this address")?;
        }
        Ok(())
    }

    fn insert(&mut self, address: u64, kind: usize) -> Result<()> {
        let software = self.wire.ask(&format!("Z0,{address:x},{kind:x}"))?;
        if software == b"OK" {
            return Ok(());
        }
        // Code in read-only memory needs a breakpoint of the hardware.
        self.command(
            &format!("Z1,{address:x},{kind:x}"),
            "set a breakpoint there",
        )
    }

    fn remove(&mut self, address: u64, kind: usize) -> Result<()> {
        // Whichever it was. Removing one that is not there does no harm.
        let software = self.wire.ask(&format!("z0,{address:x},{kind:x}"))?;
        match software.as_slice() {
            b"OK" => Ok(()),
            _ => self
                .wire
                .ask(&format!("z1,{address:x},{kind:x}"))
                .map(|_| ()),
        }
    }

    fn resume(&mut self, step: Option<ThreadId>) -> Result<()> {
        // A program that crashed crashes again unless it gets its signal, as it would without us.
        let signal = self.signal.take().filter(|&signal| signal < 0x90);
        let action = match (step.is_some(), signal) {
            (false, None) => "c".to_string(),
            (false, Some(signal)) => format!("C{signal:02x}"),
            (true, _) => "s".to_string(),
        };
        let packet = match (self.has_actions, step) {
            (true, Some(thread)) => format!("vCont;{action}:{thread:x}"),
            (true, None) => format!("vCont;{action}"),
            (false, thread) => {
                if let Some(thread) = thread {
                    self.wire.ask(&format!("Hc{thread:x}"))?;
                }
                action
            }
        };
        self.wire.send(packet.as_bytes())
    }

    fn interrupt(&mut self) -> Result<()> {
        self.interrupted = true;
        // gdbserver interrupts the group of a process, which is the wrong one when another program
        // has started it.
        #[cfg(target_os = "linux")]
        if let Some(process) = self.attached {
            let kill = std::process::Command::new("kill")
                .args(["-INT", &process.to_string()])
                .status();
            if kill.is_ok_and(|status| status.success()) {
                return Ok(());
            }
        }
        self.wire.interrupt()
    }

    fn wait(&mut self) -> Result<Option<Seen>> {
        if let Ok(text) = self.output.try_recv() {
            return Ok(Some(Seen::Output(text)));
        }
        match self.wire.receive(MOMENT)? {
            Some(packet) => Ok(self.stop(&packet)),
            None => Ok(None),
        }
    }

    fn last_output(&mut self) -> Vec<String> {
        crate::drain(&self.output)
    }

    fn modules(&mut self) -> Vec<Module> {
        if self.is_apple {
            return self.apple_images();
        }
        let list = self.wire.transfer("libraries-svr4", "").ok().flatten();
        let list = list.unwrap_or_default();
        let list = String::from_utf8_lossy(&list);
        machine::elements(&list, "library")
            .filter_map(|library| {
                let found = machine::attributes(library, &["name", "l_addr"])?;
                let digits = found[1].trim_start_matches("0x");
                Some(Module {
                    path: found[0].to_string(),
                    base: u64::from_str_radix(digits, 16).ok()?,
                    size: None,
                })
            })
            .filter(|module| !module.path.is_empty())
            .collect()
    }

    fn slide(&mut self, program: &Program) -> u64 {
        let (loaded, expected) = match self.is_apple {
            true => (self.apple_base(), Some(program.image_base)),
            false => (self.linux_entry(), program.entry_point),
        };
        match (loaded, expected) {
            (Some(loaded), Some(expected)) => loaded.wrapping_sub(expected),
            _ => 0,
        }
    }

    fn finish(&mut self, kill: bool) {
        let _ = match kill {
            // There is no answer to this one.
            true => self.wire.send(b"k"),
            false => self.wire.ask("D").map(|_| ()),
        };
        if let Some(mut server) = self.server.take() {
            for _ in 0..40 {
                if !matches!(server.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(MOMENT);
            }
            let _ = server.kill();
            let _ = server.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_what_servers_say() {
        let text = "Process /tmp/a created; pid = 12\nListening on port 1\nProcess /x is fine\nhi";
        assert_eq!(without_chatter(text), "Process /x is fine\nhi");
        assert_eq!(parse_thread("p1f.a2"), Some(0xa2));
    }
}
