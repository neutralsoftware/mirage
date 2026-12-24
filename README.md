# Mirage

Read compiled programs as C.

Mirage is a desktop app for reverse engineering on macOS and Windows. It opens programs, libraries and firmware for x86, ARM, MIPS, PowerPC, RISC-V and many more processors, shows them as C and debugs them while they run. It is written in Rust with [GPUI](https://crates.io/crates/gpui) and Ghidra's decompiler.

![A function in Mirage, as assembly and as C](site/app-dark.webp)

- **Names and types from debug information.** DWARF and PDB give functions, variables, structures and enums their own names. Rust, C++, MSVC and Go names are readable.
- **The types of the platforms**, also for stripped programs: the C library, the Win32 API with its flags and COM interfaces, Apple's frameworks, and C++ containers such as `std::string`.
- **Objective-C as Objective-C.** Messages, classes, properties, literals and blocks. Swift names are readable.
- **Search for many things at once** in names, strings, types, comments, bytes, assembly and C, as text or regular expressions.
- **Assembly and C side by side**, with references, a function graph, a call tree, hex, strings, imports, exports and data.
- **Libraries.** Opens DLLs, shared objects, static libraries, object files and macOS bundles, follows imports into them, and recognizes library functions in stripped programs.
- **A live debugger** with breakpoints, steps, registers, the call stack, threads and memory, next to the C code. Works with native programs and with every GDB server, such as QEMU or a debug probe.
- **Patches.** Change instructions, see the new C code at once and save a patched copy.
- **Your own names, types and comments.** Types are written in C or imported from a header. Everything can be undone.
- **AI that asks first.** Codex, Claude or Antigravity explores the program with you, through the command line tool and account you already have, with the model you choose. Other tools connect over MCP.

New here? Read [Getting started](docs/getting-started.md). On Windows, press Ctrl where it says Cmd.

## Run it

You need a current stable [Rust](https://rustup.rs). On macOS you also need the Xcode command line tools. On Windows you need the C++ build tools of Visual Studio and the Windows SDK.

```
cargo run --release -p mirage-app -- path/to/program
```

The path is optional. Work is saved in `<program>.mirage.sqlite` next to the program, or in the data folder if that place is read-only. `--db` chooses another file.

The data folder also holds the settings:

| System | Folder |
| --- | --- |
| macOS | `~/Library/Application Support/Mirage` |
| Windows | `%APPDATA%\Mirage` |

## What it reads

| | |
| --- | --- |
| Files | PE, ELF and Mach-O programs and libraries, `.a` and `.lib` archives, object files, kernel modules, universal binaries, app bundles and raw bytes |
| Processors with their own support | x86, x86-64, ARM, ARM64, MIPS, PowerPC and RISC-V in 32 and 64 bits, SPARC, LoongArch, 68000, SuperH, Xtensa, Hexagon, TriCore, PA-RISC, AVR, MSP430 and BPF |
| Other processors | Everything that Ghidra's decompiler knows. `mirage-mcp --processors` lists them |
| Debug information | DWARF, PDB and symbol tables |

x86, ARM, MIPS, PowerPC, RISC-V and LoongArch are covered by tests. The others are used less, so expect rougher C there.

## Debug

| Program | Needs |
| --- | --- |
| Windows on Windows | Nothing |
| macOS on macOS | Xcode command line tools, and your password the first time |
| Linux on Linux | `gdbserver` or `lldb-server` |
| Anything else | A GDB server where it runs, such as `gdbserver`, QEMU with `-s`, or OpenOCD |

## Package it

| System | Command | Result |
| --- | --- | --- |
| macOS | `bash packaging/package.sh` | `target/Mirage.app`, `site/Mirage-macOS.zip` |
| Windows | `pwsh packaging/package.ps1` | `target\Mirage-Windows.zip` |

The Mac app is signed for this computer only. To give it to others without a warning from macOS, sign it with a Developer ID and notarize it. The [Build workflow](.github/workflows/build.yml) tests and packages both systems, by hand or for a `v*` tag.

## Open it from the terminal

The Mac app contains a `mirage` command. Link it into a folder on your `PATH`:

```
ln -s "$PWD/target/Mirage.app/Contents/Resources/bin/mirage" ~/.local/bin/mirage
mirage path/to/program
```

`mirage --help` lists the options. On Windows, `Mirage.exe` takes the same path and `--db`.

## Connect other tools

`mirage-mcp` is a local MCP server that talks over stdio. In the Mac app it is at `Contents/MacOS/mirage-mcp`.

```
mirage-mcp --binary path/to/program [--db path/to/project.sqlite]
```

`--processor` and `--base` say how to read raw bytes, and `--signatures` names a folder with library signatures. `--help` explains them.

| Read | Propose |
| --- | --- |
| `get_binary_info`, `list_functions`, `list_strings`, `list_imports`, `list_types` | `propose_rename`, `propose_signature` |
| `get_disasm`, `get_decompile`, `get_xrefs` | `propose_variable_name`, `propose_type` |
| `search`, `read_bytes`, `find_bytes` | `propose_patch` |
| `get_flow_graph`, `get_call_graph`, `get_call_tree`, `get_type_heuristics` | `propose_declaration`, `propose_comment` |

Nothing a tool proposes changes the project until you accept it under Proposals.

## Work on it

| Crate | What is in it |
| --- | --- |
| `mirage-core` | The `AnalysisEngine` trait, C and C++ types and their parsers, library prototypes, the catalogs of Windows and macOS, search, text graphs and the project database |
| `mirage-ghidra` | Loading, function discovery, debug information, disassembly and decompilation |
| `mirage-debug` | The debugger: GDB's remote protocol, Windows' debugging functions, call stacks |
| `mirage-mcp` | The MCP server |
| `mirage-app` | The desktop app |

Only `main.rs` of the app knows about `mirage-ghidra`. Views use the trait, and all analysis and database work runs on a worker thread.

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

Some debugger tests need `qemu-system-*` or, on Linux, `gdbserver`. They are skipped without them.

[How the interface looks and why](docs/ui-direction.md) is worth reading before you change it. Debug builds can be driven with `MIRAGE_SCRIPT`, see [script.rs](crates/mirage-app/src/workspace/script.rs).

[winapi.py](tools/winapi.py) and [appleapi.py](tools/appleapi.py) make the catalogs of Windows and macOS again from newer sources.

## Thanks to

The decompiler is Ghidra's, by the NSA (Apache-2.0), in the Rust port [ghidra-decompiler](https://crates.io/crates/ghidra-decompiler). The declarations of Windows come from [windows-bindgen](https://crates.io/crates/windows-bindgen) by Microsoft (MIT or Apache-2.0), those of macOS from [objc2](https://crates.io/crates/objc2) (Zlib, Apache-2.0 or MIT).
