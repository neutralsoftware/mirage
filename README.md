# Mirage

Read compiled programs as C.

Mirage is a desktop app for reverse engineering on macOS and Windows. It opens PE, ELF and Mach-O files for x86, x86-64 and ARM64, and never runs them. It is written in Rust with [GPUI](https://crates.io/crates/gpui) and Ghidra's decompiler.

![A function in Mirage, as assembly and as C](site/app-dark.webp)

- **Names and types from debug information.** DWARF and PDB give functions, variables, structures and enums their own names. Rust, C++, MSVC and Go names are readable.
- **Prototypes of common C, POSIX and Windows functions**, also for stripped programs.
- **Assembly and C side by side**, with references, a function graph, a call tree, hex, strings, imports, exports and data.
- **Your own names, types and comments.** Types are written in C or imported from a header. Everything can be undone.
- **AI that asks first**, with your own Codex, Claude Code or Antigravity account. Other tools connect over MCP.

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

## Package it

| System | Command | Result |
| --- | --- | --- |
| macOS | `bash packaging/package.sh` | `target/Mirage.app`, `site/Mirage-macOS.zip` |
| Windows | `pwsh packaging/package.ps1` | `target\Mirage-Windows.zip` |

The Mac app is signed for this computer only. To give it to others without a warning from macOS, sign it with a Developer ID and notarize it. The [Build workflow](.github/workflows/build.yml) tests and packages both systems, by hand or for a `v*` tag.

## Connect other tools

`mirage-mcp` is a local MCP server that talks over stdio. In the Mac app it is at `Contents/MacOS/mirage-mcp`.

```
mirage-mcp --binary path/to/program [--db path/to/project.sqlite]
```

| Read | Propose |
| --- | --- |
| `get_binary_info`, `list_functions`, `list_strings`, `list_imports`, `list_types` | `propose_rename`, `propose_signature` |
| `get_disasm`, `get_decompile`, `get_xrefs` | `propose_variable_name`, `propose_type` |
| `get_flow_graph`, `get_call_graph`, `get_call_tree`, `get_type_heuristics` | `propose_declaration`, `propose_comment` |

Nothing a tool proposes changes the project until you accept it under Proposals.

## Work on it

| Crate | What is in it |
| --- | --- |
| `mirage-core` | The `AnalysisEngine` trait, C types and their parser, library prototypes, text graphs and the project database |
| `mirage-ghidra` | Loading, function discovery, debug information, disassembly and decompilation |
| `mirage-mcp` | The MCP server |
| `mirage-app` | The desktop app |

Only `main.rs` of the app knows about `mirage-ghidra`. Views use the trait, and all analysis and database work runs on a worker thread.

```
cargo test --workspace
cargo clippy --workspace --all-targets
```

[How the interface looks and why](docs/ui-direction.md) is worth reading before you change it. Debug builds can be driven with `MIRAGE_SCRIPT`, see [script.rs](crates/mirage-app/src/workspace/script.rs).
