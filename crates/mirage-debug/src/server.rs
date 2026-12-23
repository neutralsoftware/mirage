//! Starts the debug server of this system: Apple's, GNU's or LLVM's.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use mirage_core::ArchKind;

use crate::Result;
use crate::launch::{Program, Start};

/// Starts the program under a server and connects to it.
pub fn start(
    program: &Program,
    start: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<(TcpStream, Child)> {
    let port = free_port()?;
    let mut child = server_command(program, start, port)?
        .spawn()
        .map_err(|err| format!("The debug server did not start: {err}"))?;
    let stream = connect_to_child(&mut child, port, cancelled)?;
    Ok((stream, child))
}

/// A port that nobody uses.
fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    Ok(listener.local_addr().map_err(|err| err.to_string())?.port())
}

fn in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
}

/// Apple's server comes with its developer tools. Intel programs on ARM have one of their own.
fn apple_server(arch: ArchKind) -> Option<PathBuf> {
    const FRAMEWORK: &str = "LLDB.framework/Versions/A/Resources/debugserver";
    if cfg!(target_arch = "aarch64") && matches!(arch, ArchKind::X86_64 | ArchKind::X86) {
        let translated = PathBuf::from("/Library/Apple/usr/libexec/oah/debugserver");
        return translated.is_file().then_some(translated);
    }
    let selected = Command::new("/usr/bin/xcode-select").arg("-p").output();
    let selected = selected
        .ok()
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
    let tools = Path::new("/Library/Developer/CommandLineTools");
    let mut places = Vec::new();
    for root in selected.iter().map(PathBuf::as_path).chain([tools]) {
        places.push(root.join("Library/PrivateFrameworks").join(FRAMEWORK));
        places.push(root.join("../SharedFrameworks").join(FRAMEWORK));
    }
    places.push(Path::new("/Applications/Xcode.app/Contents/SharedFrameworks").join(FRAMEWORK));
    places.into_iter().find(|place| place.is_file())
}

/// The command that starts a program under a debug server on this port.
fn server_command(program: &Program, start: &Start, port: u16) -> Result<Command> {
    let address = format!("127.0.0.1:{port}");
    let (process, arguments) = match start {
        Start::Attach { process } => (Some(process.to_string()), &[][..]),
        Start::Launch { arguments } => (None, &arguments[..]),
        Start::Connect { .. } => (None, &[][..]),
    };
    let mut command;
    if cfg!(target_os = "macos") {
        let server = apple_server(program.arch).ok_or(
            "Debugging needs Apple's command line tools. Install them with `xcode-select --install`.",
        )?;
        command = Command::new(server);
        match process {
            Some(process) => command.arg(&address).arg(format!("--attach={process}")),
            None => command
                .args(["--forward-env", &address, "--"])
                .arg(&program.path)
                .args(arguments),
        };
    } else if let Some(server) = in_path("gdbserver") {
        command = Command::new(server);
        match process {
            Some(process) => command.args(["--once", "--attach", &address, &process]),
            None => command
                .args(["--once", &address])
                .arg(&program.path)
                .args(arguments),
        };
    } else if let Some(server) = in_path("lldb-server") {
        command = Command::new(server);
        command.arg("gdbserver");
        match process {
            Some(process) => command.args(["--attach", &process, &address]),
            None => command
                .args([&address, "--"])
                .arg(&program.path)
                .args(arguments),
        };
    } else {
        return Err("Debugging needs `gdbserver` or `lldb-server`. They are in the packages `gdbserver`, `gdb` or `lldb` of your system.".into());
    }
    if let Some(folder) = program.path.parent().filter(|f| !f.as_os_str().is_empty()) {
        command.current_dir(folder);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

/// Waits for a server that was just started. The system may ask the user for a password first, so
/// only the user decides when that takes too long.
fn connect_to_child(
    child: &mut Child,
    port: u16,
    cancelled: &dyn Fn() -> bool,
) -> Result<TcpStream> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    loop {
        if let Ok(stream) = TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
            return Ok(stream);
        }
        if let Ok(Some(status)) = child.try_wait() {
            use std::io::Read;
            let mut text = String::new();
            if let Some(errors) = &mut child.stderr {
                let _ = errors.take(4000).read_to_string(&mut text);
            }
            let last = text.lines().rev().find(|line| !line.trim().is_empty());
            return Err(match last {
                Some(line) => format!("The program could not be started: {line}"),
                None => format!("The debug server gave up ({status})"),
            });
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}
