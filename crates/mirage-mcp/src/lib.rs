//! Local JSON-RPC / MCP server for Mirage (planned for Milestone 3).
//!
//! Will expose read tools (`list_functions`, `get_disasm`, `get_decompile`,
//! `get_call_graph`, `get_type_heuristics`) and staged write tools
//! (`propose_rename`, `propose_comment`, `propose_type`) that always append
//! `Proposed` entries to `mirage-core`'s `EditLog` without silently mutating
//! accepted project state.
