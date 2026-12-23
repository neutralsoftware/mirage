//! Debugs programs with the functions Windows has for it. No debug server is needed.
//!
//! Windows only reports to the thread that started or attached to a program, so a `Process` stays
//! on the thread that opened it.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

use windows_sys::Win32::Foundation::{
    CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, ERROR_SEM_TIMEOUT, GetLastError, HANDLE,
    HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, CONTEXT_FULL_X86, ContinueDebugEvent, DEBUG_EVENT,
    DebugActiveProcess, DebugActiveProcessStop, DebugBreakProcess, DebugSetProcessKillOnExit,
    EXCEPTION_DEBUG_INFO, FlushInstructionCache, GetThreadContext, ReadProcessMemory,
    SetThreadContext, WOW64_CONTEXT, WaitForDebugEvent, Wow64GetThreadContext,
    Wow64SetThreadContext, WriteProcessMemory,
};
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtectEx};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, DEBUG_ONLY_THIS_PROCESS, IsWow64Process, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, SuspendThread, TerminateProcess,
};

use crate::launch::{Program, Start};
use crate::{Backend, Cause, Group, Module, Register, Result, Seen, Thread, ThreadId};

const INT3: u8 = 0xcc;
const TRAP_FLAG: u32 = 0x100;

// The kinds of a DEBUG_EVENT.
const EXCEPTION: u32 = 1;
const CREATE_THREAD: u32 = 2;
const CREATE_PROCESS: u32 = 3;
const EXIT_THREAD: u32 = 4;
const EXIT_PROCESS: u32 = 5;
const LOAD_DLL: u32 = 6;
const UNLOAD_DLL: u32 = 7;
const DEBUG_STRING: u32 = 8;

pub struct Process {
    id: u32,
    handle: HANDLE,
    threads: BTreeMap<u32, HANDLE>,
    modules: Vec<Module>,
    base: u64,
    is_32_bit: bool,
    /// Bytes that breakpoints replaced.
    replaced: HashMap<u64, u8>,
    /// The event that keeps the program standing still.
    held: Option<(u32, i32)>,
    /// Threads that wait while another one takes a step.
    frozen: Vec<HANDLE>,
    stepping: Option<u32>,
    interrupted: bool,
    /// Windows stops every program once, when its libraries are loaded.
    has_started: bool,
    output: Receiver<String>,
}

fn problem(what: &str) -> String {
    // SAFETY: only reads a number that belongs to this thread.
    let code = unsafe { GetLastError() };
    let text = std::io::Error::from_raw_os_error(code as i32);
    format!("{what}: {text}")
}

/// Puts one argument on a command line so that programs read it back unchanged.
fn quoted(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// A pipe whose far end the program writes to.
fn pipe(sender: Sender<String>) -> Result<HANDLE> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let (mut near, mut far): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both handles are written before they are used, and the near end is owned by exactly
    // one file from here on.
    let mut near = unsafe {
        if CreatePipe(&mut near, &mut far, &attributes, 0) == 0 {
            return Err(problem("There is no pipe for the output"));
        }
        SetHandleInformation(near, HANDLE_FLAG_INHERIT, 0);
        std::fs::File::from(OwnedHandle::from_raw_handle(near))
    };
    std::thread::spawn(move || {
        let mut bytes = [0; 4096];
        while let Ok(len @ 1..) = near.read(&mut bytes) {
            let text = String::from_utf8_lossy(&bytes[..len]).into_owned();
            if sender.send(text).is_err() {
                return;
            }
        }
    });
    Ok(far)
}

fn exception_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0xC000_0005 => "ACCESS_VIOLATION: no access to this memory",
        0xC000_0006 => "IN_PAGE_ERROR: this memory could not be loaded",
        0xC000_001D => "ILLEGAL_INSTRUCTION: not an instruction",
        0xC000_0025 => "NONCONTINUABLE_EXCEPTION",
        0xC000_008C => "ARRAY_BOUNDS_EXCEEDED",
        0xC000_008E => "FLT_DIVIDE_BY_ZERO",
        0xC000_0094 => "INT_DIVIDE_BY_ZERO: impossible arithmetic",
        0xC000_0095 => "INT_OVERFLOW",
        0xC000_0096 => "PRIV_INSTRUCTION: only the system may do this",
        0xC000_00FD => "STACK_OVERFLOW",
        0xC000_0135 => "DLL_NOT_FOUND",
        0xC000_0374 => "HEAP_CORRUPTION",
        0xC000_0409 => "STACK_BUFFER_OVERRUN",
        0x8000_0001 => "GUARD_PAGE",
        0x8000_0002 => "DATATYPE_MISALIGNMENT",
        _ => return None,
    })
}

const BREAKPOINT_CODES: [u32; 2] = [0x8000_0003, 0x4000_001F];
const STEP_CODES: [u32; 2] = [0x8000_0004, 0x4000_001E];

/// `CONTEXT` has to be aligned more strictly than its declaration says.
#[repr(align(16))]
struct Aligned(CONTEXT);

enum Context {
    Wide(Box<Aligned>),
    Narrow(Box<WOW64_CONTEXT>),
}

impl Process {
    pub fn open(program: &Program, start: &Start) -> Result<Self> {
        let (sender, output) = mpsc::channel();
        let mut this = Self {
            id: 0,
            handle: std::ptr::null_mut(),
            threads: BTreeMap::new(),
            modules: Vec::new(),
            base: 0,
            is_32_bit: false,
            replaced: HashMap::new(),
            held: None,
            frozen: Vec::new(),
            stepping: None,
            interrupted: false,
            has_started: false,
            output,
        };
        match start {
            Start::Launch { arguments } => this.launch(&program.path, arguments, sender)?,
            Start::Attach { process } => {
                // SAFETY: takes a plain number and touches no memory of ours.
                if unsafe { DebugActiveProcess(*process) } == 0 {
                    return Err(problem("Windows does not allow to attach to this program"));
                }
                // SAFETY: only changes a setting of this thread. A program that ran before should
                // outlive Mirage.
                unsafe { DebugSetProcessKillOnExit(0) };
                this.id = *process;
            }
            Start::Connect { .. } => return Err("This needs a debug server".into()),
        }
        // Everything is known once Windows has reported what is loaded.
        for _ in 0..1000 {
            match this.wait_for(30)? {
                Some(Seen::Stopped { .. }) => {
                    this.has_started = true;
                    return Ok(this);
                }
                Some(Seen::Exited(how)) => return Err(how),
                _ => {}
            }
        }
        Err("The program does not start".into())
    }

    fn launch(&mut self, path: &Path, arguments: &[String], sender: Sender<String>) -> Result<()> {
        let mut line = quoted(&path.to_string_lossy());
        for argument in arguments {
            line.push(' ');
            line.push_str(&quoted(argument));
        }
        let mut line = wide(OsStr::new(&line));
        let file = wide(path.as_os_str());
        let folder = path.parent().filter(|f| !f.as_os_str().is_empty());
        let folder = folder.map(|folder| wide(folder.as_os_str()));
        let far = pipe(sender)?;
        // SAFETY: all strings end with a zero and outlive the call, and the structures are plain
        // data for which zeros mean "not given".
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = size_of::<STARTUPINFOW>() as u32;
            startup.dwFlags = STARTF_USESTDHANDLES;
            startup.hStdOutput = far;
            startup.hStdError = far;
            let mut process: PROCESS_INFORMATION = std::mem::zeroed();
            let done = CreateProcessW(
                file.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                DEBUG_ONLY_THIS_PROCESS | CREATE_NO_WINDOW,
                std::ptr::null(),
                folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
                &startup,
                &mut process,
            );
            let error = problem("Windows could not start the program");
            CloseHandle(far);
            if done == 0 {
                return Err(error);
            }
            // The first event brings handles of its own.
            CloseHandle(process.hThread);
            CloseHandle(process.hProcess);
            self.id = process.dwProcessId;
        }
        Ok(())
    }

    /// The file behind a handle that came with an event. The handle is closed.
    fn file_name(file: HANDLE) -> Option<String> {
        if file.is_null() {
            return None;
        }
        let mut name = [0u16; 1024];
        // SAFETY: the length of the buffer is given, and the handle is ours to close.
        let len = unsafe {
            let len = GetFinalPathNameByHandleW(file, name.as_mut_ptr(), name.len() as u32, 0);
            CloseHandle(file);
            len as usize
        };
        let name = String::from_utf16_lossy(name.get(..len).filter(|n| !n.is_empty())?);
        Some(name.trim_start_matches(r"\\?\").to_string())
    }

    fn size_of_image(&mut self, base: u64) -> Option<u64> {
        let header = self.read(base, 0x1000).ok()?;
        let field = |at: usize| Some(u32::from_le_bytes(*header.get(at..)?.first_chunk()?));
        let start = field(0x3c)? as usize;
        // The same place in 32-bit and 64-bit files.
        field(start + 24 + 56).map(u64::from)
    }

    fn add_module(&mut self, path: Option<String>, base: u64) {
        let size = self.size_of_image(base);
        self.modules.push(Module {
            path: path.unwrap_or_else(|| "a library".into()),
            base,
            size,
        });
    }

    /// Lets the program go on after an event.
    fn release(&mut self) -> Result<()> {
        let Some((thread, how)) = self.held.take() else {
            return Ok(());
        };
        // SAFETY: only passes numbers that came with the last event.
        match unsafe { ContinueDebugEvent(self.id, thread, how) } {
            0 => Err(problem("The program does not go on")),
            _ => Ok(()),
        }
    }

    fn thaw(&mut self) {
        for handle in self.frozen.drain(..) {
            // SAFETY: threads stay in `frozen` only while their handles are open.
            unsafe { ResumeThread(handle) };
        }
    }

    fn wait_for(&mut self, milliseconds: u32) -> Result<Option<Seen>> {
        if let Ok(text) = self.output.try_recv() {
            return Ok(Some(Seen::Output(text)));
        }
        // SAFETY: Windows fills the event in, and which part of the union is valid follows from
        // its code. Handles in it belong to us from then on.
        unsafe {
            let mut event: DEBUG_EVENT = std::mem::zeroed();
            if WaitForDebugEvent(&mut event, milliseconds) == 0 {
                return match GetLastError() {
                    ERROR_SEM_TIMEOUT => Ok(None),
                    _ => Err(problem("Windows has lost the program")),
                };
            }
            let thread = event.dwThreadId;
            self.held = Some((thread, DBG_CONTINUE));
            let mut seen = None;
            match event.dwDebugEventCode {
                CREATE_PROCESS => {
                    let info = event.u.CreateProcessInfo;
                    self.handle = info.hProcess;
                    self.base = info.lpBaseOfImage as u64;
                    self.threads.insert(thread, info.hThread);
                    let mut narrow = 0;
                    IsWow64Process(self.handle, &mut narrow);
                    self.is_32_bit = narrow != 0;
                    self.add_module(Self::file_name(info.hFile), self.base);
                }
                CREATE_THREAD => {
                    self.threads.insert(thread, event.u.CreateThread.hThread);
                }
                EXIT_THREAD => {
                    self.threads.remove(&thread);
                    if self.stepping == Some(thread) {
                        self.stepping = None;
                        self.thaw();
                    }
                }
                EXIT_PROCESS => {
                    let code = event.u.ExitProcess.dwExitCode;
                    let _ = self.release();
                    self.handle = std::ptr::null_mut();
                    seen = Some(Seen::Exited(match code {
                        0 => "The program has ended".into(),
                        code => format!("The program has ended with code {code:#x}"),
                    }));
                }
                LOAD_DLL => {
                    let info = event.u.LoadDll;
                    self.add_module(Self::file_name(info.hFile), info.lpBaseOfDll as u64);
                }
                UNLOAD_DLL => {
                    let base = event.u.UnloadDll.lpBaseOfDll as u64;
                    self.modules.retain(|module| module.base != base);
                }
                DEBUG_STRING => {
                    let info = event.u.DebugString;
                    let len = usize::from(info.nDebugStringLength);
                    let bytes = self.read(info.lpDebugStringData as u64, len)?;
                    let text = match info.fUnicode {
                        0 => String::from_utf8_lossy(&bytes).into_owned(),
                        _ => {
                            let units = bytes.chunks_exact(2);
                            let units = units.map(|b| u16::from_le_bytes([b[0], b[1]]));
                            String::from_utf16_lossy(&units.collect::<Vec<_>>())
                        }
                    };
                    seen = Some(Seen::Output(text.trim_end_matches('\0').to_string()));
                }
                EXCEPTION => seen = self.exception(thread, &event.u.Exception),
                _ => {}
            }
            // Only a stop keeps the program from going on.
            if !matches!(seen, Some(Seen::Stopped { .. })) {
                self.release()?;
            }
            Ok(seen)
        }
    }

    fn exception(&mut self, thread: u32, info: &EXCEPTION_DEBUG_INFO) -> Option<Seen> {
        let record = &info.ExceptionRecord;
        let code = record.ExceptionCode as u32;
        let address = record.ExceptionAddress as u64;
        let stop = |cause| {
            Some(Seen::Stopped {
                thread: u64::from(thread),
                cause,
            })
        };
        if STEP_CODES.contains(&code) {
            self.stepping = None;
            self.thaw();
            return stop(Cause::Trap);
        }
        if BREAKPOINT_CODES.contains(&code) {
            self.stepping = None;
            self.thaw();
            if self.replaced.contains_key(&address) {
                // The processor is already behind the instruction that we put there.
                let _ = self.set_pc(thread, address);
                return stop(Cause::Trap);
            }
            if std::mem::take(&mut self.interrupted) {
                return stop(Cause::Interrupt);
            }
            // The second one comes from the 32-bit part of the system.
            if !self.has_started || self.is_loader(address) {
                return match self.has_started {
                    false => stop(Cause::Trap),
                    true => None,
                };
            }
            return stop(Cause::Trap);
        }
        // Programs may expect an exception and handle it. Only when they do not, it is a problem.
        self.held = Some((thread, DBG_EXCEPTION_NOT_HANDLED));
        let name = exception_name(code);
        if info.dwFirstChance != 0 && name.is_none() {
            return None;
        }
        let name = name.map_or_else(|| format!("exception {code:#x}"), String::from);
        let detail = match (code, record.NumberParameters) {
            (0xC000_0005, 2..) => {
                let how = match record.ExceptionInformation[0] {
                    0 => "reading",
                    1 => "writing",
                    _ => "running",
                };
                format!(" ({how} {:#x})", record.ExceptionInformation[1])
            }
            _ => String::new(),
        };
        stop(Cause::Signal(name + &detail))
    }

    fn is_loader(&self, address: u64) -> bool {
        self.modules.iter().any(|module| {
            let end = module.base + module.size.unwrap_or(0);
            let file = module.path.rsplit('\\').next().unwrap_or_default();
            (module.base..end).contains(&address) && file.eq_ignore_ascii_case("ntdll.dll")
        })
    }

    fn thread(&self, thread: u32) -> Result<HANDLE> {
        let handle = self.threads.get(&thread).copied();
        handle.ok_or_else(|| "This thread has ended".into())
    }

    fn context(&self, thread: u32) -> Result<Context> {
        let handle = self.thread(thread)?;
        // SAFETY: the structures are plain data. Their flags say which parts to fill in.
        unsafe {
            let (context, done) = if self.is_32_bit {
                let mut context: Box<WOW64_CONTEXT> = Box::new(std::mem::zeroed());
                context.ContextFlags = CONTEXT_FULL_X86;
                let done = Wow64GetThreadContext(handle, &mut *context);
                (Context::Narrow(context), done)
            } else {
                let mut context: Box<Aligned> = Box::new(std::mem::zeroed());
                context.0.ContextFlags = CONTEXT_FULL_AMD64;
                let done = GetThreadContext(handle, &mut context.0);
                (Context::Wide(context), done)
            };
            match done {
                0 => Err(problem("The registers cannot be read")),
                _ => Ok(context),
            }
        }
    }

    fn set_context(&self, thread: u32, context: &Context) -> Result<()> {
        let handle = self.thread(thread)?;
        // SAFETY: the context was filled in by Windows and only changed in its registers.
        let done = unsafe {
            match context {
                Context::Wide(context) => SetThreadContext(handle, &context.0),
                Context::Narrow(context) => Wow64SetThreadContext(handle, &**context),
            }
        };
        match done {
            0 => Err(problem("The registers cannot be changed")),
            _ => Ok(()),
        }
    }

    fn set_pc(&self, thread: u32, address: u64) -> Result<()> {
        let mut context = self.context(thread)?;
        match &mut context {
            Context::Wide(context) => context.0.Rip = address,
            Context::Narrow(context) => context.Eip = address as u32,
        }
        self.set_context(thread, &context)
    }

    fn poke(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
        // SAFETY: Windows checks the address in the other process, and the length is that of our
        // own buffer.
        unsafe {
            let at = address as *const core::ffi::c_void;
            let mut before = 0;
            let opened = VirtualProtectEx(
                self.handle,
                at,
                bytes.len(),
                PAGE_EXECUTE_READWRITE,
                &mut before,
            );
            let done = WriteProcessMemory(
                self.handle,
                at,
                bytes.as_ptr().cast(),
                bytes.len(),
                std::ptr::null_mut(),
            );
            let error = problem("This memory cannot be changed");
            if opened != 0 {
                VirtualProtectEx(self.handle, at, bytes.len(), before, &mut before);
            }
            FlushInstructionCache(self.handle, at, bytes.len());
            match done {
                0 => Err(error),
                _ => Ok(()),
            }
        }
    }
}

/// The registers of 64-bit programs, with their names in order.
fn wide_registers(context: &mut CONTEXT) -> [(&'static str, &mut u64); 17] {
    [
        ("rax", &mut context.Rax),
        ("rbx", &mut context.Rbx),
        ("rcx", &mut context.Rcx),
        ("rdx", &mut context.Rdx),
        ("rsi", &mut context.Rsi),
        ("rdi", &mut context.Rdi),
        ("rbp", &mut context.Rbp),
        ("rsp", &mut context.Rsp),
        ("r8", &mut context.R8),
        ("r9", &mut context.R9),
        ("r10", &mut context.R10),
        ("r11", &mut context.R11),
        ("r12", &mut context.R12),
        ("r13", &mut context.R13),
        ("r14", &mut context.R14),
        ("r15", &mut context.R15),
        ("rip", &mut context.Rip),
    ]
}

fn narrow_registers(context: &mut WOW64_CONTEXT) -> [(&'static str, &mut u32); 10] {
    [
        ("eax", &mut context.Eax),
        ("ebx", &mut context.Ebx),
        ("ecx", &mut context.Ecx),
        ("edx", &mut context.Edx),
        ("esi", &mut context.Esi),
        ("edi", &mut context.Edi),
        ("ebp", &mut context.Ebp),
        ("esp", &mut context.Esp),
        ("eip", &mut context.Eip),
        ("eflags", &mut context.EFlags),
    ]
}

impl Backend for Process {
    fn threads(&mut self) -> Result<Vec<Thread>> {
        // The one that stopped comes first.
        let current = self.held.map(|(thread, _)| thread);
        let mut ids: Vec<u32> = self.threads.keys().copied().collect();
        ids.sort_by_key(|id| Some(*id) != current);
        Ok(ids
            .into_iter()
            .map(|id| Thread {
                id: u64::from(id),
                name: None,
            })
            .collect())
    }

    fn registers(&mut self, thread: ThreadId) -> Result<Vec<Register>> {
        let register = |name: &str, bits, value, group| Register {
            name: name.to_string(),
            bits,
            value,
            group,
        };
        let system = |name: &str| match name {
            "eflags" => Group::System,
            _ => Group::General,
        };
        Ok(match self.context(thread as u32)? {
            Context::Wide(mut context) => {
                let mut out: Vec<Register> = wide_registers(&mut context.0)
                    .into_iter()
                    .map(|(name, value)| register(name, 64, u128::from(*value), Group::General))
                    .collect();
                let flags = u128::from(context.0.EFlags);
                out.push(register("eflags", 32, flags, Group::System));
                // SAFETY: both views of this union are plain numbers.
                let vectors = unsafe { context.0.Anonymous.FltSave.XmmRegisters };
                for (n, vector) in vectors.iter().enumerate() {
                    let value = u128::from(vector.Low) | u128::from(vector.High as u64) << 64;
                    out.push(register(&format!("xmm{n}"), 128, value, Group::Vector));
                }
                out
            }
            Context::Narrow(mut context) => narrow_registers(&mut context)
                .into_iter()
                .map(|(name, value)| register(name, 32, u128::from(*value), system(name)))
                .collect(),
        })
    }

    fn set_register(&mut self, thread: ThreadId, name: &str, value: u128) -> Result<()> {
        let mut context = self.context(thread as u32)?;
        let found = match &mut context {
            Context::Wide(context) if name == "eflags" => {
                context.0.EFlags = value as u32;
                true
            }
            Context::Wide(context) => wide_registers(&mut context.0)
                .into_iter()
                .find(|(known, _)| *known == name)
                .map(|(_, slot)| *slot = value as u64)
                .is_some(),
            Context::Narrow(context) => narrow_registers(context)
                .into_iter()
                .find(|(known, _)| *known == name)
                .map(|(_, slot)| *slot = value as u32)
                .is_some(),
        };
        match found {
            true => self.set_context(thread as u32, &context),
            false => Err("This register cannot be changed".into()),
        }
    }

    fn read(&mut self, address: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0; len];
        let mut done = 0;
        while done < len {
            let at = address.wrapping_add(done as u64);
            let page = 0x1000 - (at & 0xfff) as usize;
            let piece = (len - done).min(page);
            let mut read = 0;
            // SAFETY: writes at most `piece` bytes into the rest of our buffer.
            let worked = unsafe {
                ReadProcessMemory(
                    self.handle,
                    at as *const core::ffi::c_void,
                    out[done..].as_mut_ptr().cast(),
                    piece,
                    &mut read,
                )
            };
            done += read.min(piece);
            if worked == 0 || read < piece {
                break;
            }
        }
        out.truncate(done);
        // Our own breakpoints are nobody's business.
        for (n, byte) in out.iter_mut().enumerate() {
            if *byte == INT3
                && let Some(original) = self.replaced.get(&(address + n as u64))
            {
                *byte = *original;
            }
        }
        Ok(out)
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
        self.poke(address, bytes)
    }

    fn insert(&mut self, address: u64, _: usize) -> Result<()> {
        let original = self.read(address, 1)?;
        let original = *original
            .first()
            .ok_or("There is no memory at this address")?;
        self.poke(address, &[INT3])?;
        self.replaced.entry(address).or_insert(original);
        Ok(())
    }

    fn remove(&mut self, address: u64, _: usize) -> Result<()> {
        match self.replaced.remove(&address) {
            Some(original) => self.poke(address, &[original]),
            None => Ok(()),
        }
    }

    fn resume(&mut self, step: Option<ThreadId>) -> Result<()> {
        if let Some(thread) = step {
            let thread = thread as u32;
            let mut context = self.context(thread)?;
            match &mut context {
                Context::Wide(context) => context.0.EFlags |= TRAP_FLAG,
                Context::Narrow(context) => context.EFlags |= TRAP_FLAG,
            }
            self.set_context(thread, &context)?;
            self.stepping = Some(thread);
            for (&id, &handle) in &self.threads {
                if id != thread {
                    // SAFETY: the handle is open for as long as the thread is in the list.
                    unsafe { SuspendThread(handle) };
                    self.frozen.push(handle);
                }
            }
        }
        self.release()
    }

    fn interrupt(&mut self) -> Result<()> {
        self.interrupted = true;
        // SAFETY: the handle is open while the program lives.
        match unsafe { DebugBreakProcess(self.handle) } {
            0 => Err(problem("The program cannot be paused")),
            _ => Ok(()),
        }
    }

    fn wait(&mut self) -> Result<Option<Seen>> {
        self.wait_for(20)
    }

    fn last_output(&mut self) -> Vec<String> {
        crate::drain(&self.output)
    }

    fn modules(&mut self) -> Vec<Module> {
        self.modules.clone()
    }

    fn slide(&mut self, program: &Program) -> u64 {
        self.base.wrapping_sub(program.image_base)
    }

    fn finish(&mut self, kill: bool) {
        if self.handle.is_null() {
            return;
        }
        self.thaw();
        // SAFETY: the process is ours to end, and its handle is not used afterwards.
        unsafe {
            if kill {
                TerminateProcess(self.handle, 1);
                let _ = self.release();
                // Until its end is reported it stays around.
                for _ in 0..50 {
                    if matches!(self.wait_for(20), Ok(Some(Seen::Exited(_))) | Err(_)) {
                        break;
                    }
                }
            } else {
                DebugSetProcessKillOnExit(0);
                let _ = self.release();
                DebugActiveProcessStop(self.id);
            }
        }
        self.handle = std::ptr::null_mut();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.finish(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_command_line() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted("two words"), "\"two words\"");
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quoted(r"C:\a b\"), r#""C:\a b\\""#);
    }
}
