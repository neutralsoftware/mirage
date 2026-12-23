//! Local JSON-RPC 2.0 / MCP server for Mirage.
//!
//! Exposes read tools (`list_functions`, `get_disasm`, `get_decompile`,
//! `get_call_graph`, `get_type_heuristics`) and staged write tools
//! (`propose_rename`, `propose_comment`, `propose_type`) that always append
//! `Proposed` entries to `mirage-core`'s `EditLog` without silently mutating
//! accepted project state.

pub mod cli;
pub mod protocol;
pub mod server;
pub mod tools;

pub use protocol::{JsonRpcError, JsonRpcRequest, JsonRpcResponse, parse_address};
pub use server::McpServer;
pub use tools::tool_definitions;
