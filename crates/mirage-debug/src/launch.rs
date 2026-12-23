//! Starts programs under a debug server, or finds one that already runs.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mirage_core::{ArchKind, BinaryFormat, BinaryInfo};

use crate::gdb::Client;
use crate::{Backend, Result};

/// What to debug.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    Launch {
        arguments: Vec<String>,
    },
    Attach {
        process: u32,
    },
    /// `host:port` of a debug server.
    Connect {
        address: String,
    },
}

/// The parts of the open file that matter here.
#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
    pub format: BinaryFormat,
    pub arch: ArchKind,
    pub big_endian: bool,
    pub pointer_size: u8,
    pub image_base: u64,
    pub entry_point: Option<u64>,
}

impl From<&BinaryInfo> for Program {
    fn from(info: &BinaryInfo) -> Self {
        Self {
            path: PathBuf::from(&info.path),
            format: info.format,
            arch: info.arch,
            big_endian: info.big_endian,
            pointer_size: info.pointer_size,
            image_base: info.image_base,
            entry_point: info.entry_point,
        }
    }
}

/// Splits a command line the way shells do.
pub fn split_arguments(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut letters = text.chars();
    while let Some(c) = letters.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some('\''), c) => word.get_or_insert_default().push(c),
            // Windows paths are full of backslashes that mean nothing.
            (_, '\\') if !cfg!(windows) => word.get_or_insert_default().extend(letters.next()),
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// Whether this computer can run a program, and why not.
pub fn can_run(info: &BinaryInfo) -> Result<()> {
    check(&Program::from(info))
}

fn check(program: &Program) -> Result<()> {
    let (system, suits) = match program.format {
        BinaryFormat::MachO32 | BinaryFormat::MachO64 => ("macOS", cfg!(target_os = "macos")),
        BinaryFormat::Elf32 | BinaryFormat::Elf64 => ("Linux", cfg!(target_os = "linux")),
        BinaryFormat::Pe32 | BinaryFormat::Pe64 => ("Windows", cfg!(windows)),
        _ => return Err("This file is not a program that can run by itself. Connect to an emulator or a board that runs it.".into()),
    };
    match suits {
        true => Ok(()),
        false => Err(format!(
            "This is a program for {system}. Start it there under `gdbserver :1234 {}` and connect to that computer.",
            program
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )),
    }
}

/// Starts debugging. Call this on the thread that will use the result.
pub fn open(
    program: &Program,
    start: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<Box<dyn Backend>> {
    if let Start::Connect { address } = start {
        let address = address.trim();
        let address = match address.strip_prefix(':') {
            Some(port) => format!("127.0.0.1:{port}"),
            None if address.bytes().all(|b| b.is_ascii_digit()) => format!("127.0.0.1:{address}"),
            None => address.to_string(),
        };
        let places = address
            .to_socket_addrs()
            .map_err(|err| format!("{address} is not a host and a port: {err}"))?;
        let places: Vec<SocketAddr> = places.collect();
        let mut problem = "no address".to_string();
        // An emulator that was started just before may need a moment.
        for _ in 0..12 {
            for place in &places {
                match TcpStream::connect_timeout(place, Duration::from_secs(8)) {
                    Ok(stream) => return Ok(Box::new(Client::new(stream, None, None, program)?)),
                    Err(err) => problem = err.to_string(),
                }
            }
            if cancelled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        return Err(format!("Nothing answers at {address}: {problem}"));
    }
    check(program)?;
    #[cfg(all(windows, target_arch = "x86_64"))]
    return Ok(Box::new(crate::windows::Process::open(program, start)?));
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let (stream, child) = crate::server::start(program, start, cancelled)?;
        let attached = match start {
            Start::Attach { process } => Some(*process),
            _ => None,
        };
        Ok(Box::new(Client::new(
            stream,
            Some(child),
            attached,
            program,
        )?))
    }
}

/// Processes that run this program right now.
pub fn attachable(path: &Path) -> Vec<u32> {
    let path = path.canonicalize().unwrap_or(path.to_path_buf());
    #[cfg(windows)]
    return crate::launch::windows_processes(&path);
    #[cfg(target_os = "linux")]
    {
        let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        processes
            .filter(|p| std::fs::read_link(p.path().join("exe")).is_ok_and(|file| file == path))
            .filter_map(|process| process.file_name().to_str()?.parse().ok())
            .collect()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let output = std::process::Command::new("ps")
            .args(["-axo", "pid=,comm="])
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let list = String::from_utf8_lossy(&output.stdout);
        list.lines()
            .filter_map(|line| line.trim().split_once(' '))
            .filter(|(_, file)| Path::new(file.trim()) == path)
            .filter_map(|(process, _)| process.parse().ok())
            .collect()
    }
}

#[cfg(windows)]
fn windows_processes(path: &Path) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut out = Vec::new();
    // SAFETY: the snapshot is only used between its creation and `CloseHandle`, and the entry
    // says how large it is, as the system requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let len = entry.szExeFile.iter().position(|&c| c == 0);
            let file = String::from_utf16_lossy(&entry.szExeFile[..len.unwrap_or(0)]);
            if file.eq_ignore_ascii_case(&name) {
                out.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(
            split_arguments(r#"one "two three" 'four "5' six"#),
            ["one", "two three", "four \"5", "six"]
        );
        assert_eq!(split_arguments("  "), Vec::<String>::new());
        assert_eq!(split_arguments("''"), [""]);
    }
}
