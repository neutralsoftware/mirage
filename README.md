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
