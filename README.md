# Mirage v0.1

Fast, keyboard-first, dark-mode static-analysis reverse engineering IDE built in Rust with **GPUI**, **`ghidra-decompiler`**, **SQLite**, and a local **MCP** server for staged AI-agent collaboration.

## Workspace Crates
- `crates/mirage-core` — `AnalysisEngine` trait, domain types, SQLite `ProjectDb` with append-only transactional `EditLog` (apply, reject, undo, redo), and deterministic Win64/ABI heuristics kept separate from raw decompiler output.
- `crates/mirage-ghidra` — Pure-Rust adapter wrapping `ghidra-decompiler::Program` with `object`-based PE/ELF/Mach-O metadata/symbol/export fallback and bounded linear disassembly.
- `crates/mirage-mcp` — Local JSON-RPC 2.0 / MCP stdio server exposing 5 read tools (`list_functions`, `get_disasm`, `get_decompile`, `get_call_graph`, `get_type_heuristics`) and 3 staged-write tools (`propose_rename`, `propose_comment`, `propose_type`) that always stage `Proposed` entries without mutating accepted state.
- `crates/mirage-app` — Thin dark-mode-first GPUI desktop shell (`gpui 0.2.2`) running all analysis and SQLite I/O off the UI thread.

## Architecture Boundary
`gpui` views never couple to `ghidra-decompiler`. Only `crates/mirage-app/src/main.rs` constructs `mirage_ghidra::GhidraEngine` behind `Box<dyn AnalysisEngine>` and passes it to the background worker thread (`worker.rs`).

## Build & Test
```bash
cargo check --workspace
cargo test --workspace
cargo build -p mirage-app -p mirage-mcp
```

## Running
```bash
# Desktop IDE (optional initial binary & SQLite DB path)
cargo run -p mirage-app -- [--db path/to/project.sqlite] path/to/binary

# Local MCP stdio server (defaults DB to <binary>.mirage.sqlite)
cargo run -p mirage-mcp -- --binary path/to/binary [--db path/to/project.sqlite]
```

## Keyboard Shortcuts
| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl + K` | Open Command Palette (jump to `0xaddr`, symbol, or command) |
| `Cmd/Ctrl + O` | Open binary file dialog |
| `Cmd/Ctrl + P` or `/` | Focus sidebar fuzzy function filter |
| `j`/`k` or `Up`/`Down` | Navigate filtered functions |
| `Cmd/Ctrl + Shift + A` | Toggle Raw C / Annotated C |
| `Cmd/Ctrl + Shift + R` | Re-decompile current function |
| `Cmd/Ctrl + J` | Toggle Pending AI Proposals diff drawer |
| `Cmd/Ctrl + Z` / `Cmd/Ctrl + Shift + Z` | Undo / Redo last accepted edit |

## macOS app

Run `bash packaging/package.sh` on macOS with Rust and Xcode command line tools. This creates a locally signed development bundle in `target/Mirage.app` and the download for `site/index.html`. The app includes a sample binary, this guide and the stdio MCP server in `Contents/MacOS/mirage-mcp`. Distribution to other Macs requires separate signing and notarization for a normal Gatekeeper experience.

Choose **Explore sample** or press ⌘O. Mirage reads binaries without executing them. It stores annotations next to the file in a .mirage.sqlite database. If a new sidecar cannot be created, Mirage tries ~/Library/Application Support/Mirage/Projects using the binary hash. To share that database with MCP, supply the same path with `--db`.

## Navigation

Vim mode starts enabled. Toggle it in Settings (⌘,). Use ⌘O for the system picker, as Ctrl-O navigates back in Vim mode. Type leader sequences one key at a time. Escape cancels a prefix or dialog. Press ? for help.

| Keys | Action |
| --- | --- |
| Space ff | Fuzzy search the current directory, or Downloads before opening a file. Choose Browse for another location |
| Space rr or N | Rename the selected function |
| Space fs / Space fg / Space fb | Search ASCII strings, instructions or functions |
| Space aa | Ask the selected AI provider |
| h / l | Navigate functions or instructions |
| j / k, 10j, gg / G | Move by a count, jump to first or last |
| Ctrl-D / Ctrl-U | Move 15 rows down or up |
| Ctrl-O / Ctrl-I | Navigate back or forward |
| yy | Copy the current address |
| m / Space bb | Toggle or search session bookmarks |
| u / Ctrl-R | Undo or redo |
| ; / X / Enter | Comment on instruction, see call references, follow selected call |
| Tab / F2 / F4 / F5 | Cycle layout, local call graph, decoded hex bytes, re-decompile |

Strings lists the first 25,000 printable ASCII sequences of at least five characters, capped at 256 characters each. Files looks at up to 25,000 directory entries. Signatures are annotations. The graph shows callers and callees, and the hex view covers the current disassembly range.

## AI providers

Use an installed, signed-in Codex (`codex`), Antigravity (`agy`) or Claude Code (`claude`) CLI. Choose the provider in Settings and enter an optional model ID supported by that CLI. Leave it empty to use its default. Settings persist in ~/Library/Application Support/Mirage/settings.json.

Ask AI sends your prompt and up to 16,000 characters of selected pseudocode to the chosen provider when you confirm. Only use this with code you may share. Provider usage limits and charges may apply. The answer is a proposed function comment. Review it in Proposals before accepting. A provider failure never switches to another provider. External MCP clients can also propose renames, comments and types.
