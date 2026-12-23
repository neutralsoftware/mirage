use serde_json::{Value, json};

/// MCP `tools/list` schema definitions for Mirage's 5 read tools and 3 staged-write tools.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_functions",
            "description": "List discovered/symbolized functions from the loaded binary along with any accepted human/agent rename overlays.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter on name or hex address." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Optional start index for pagination." },
                    "limit": { "type": "integer", "minimum": 1, "description": "Optional maximum number of functions to return." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_disasm",
            "description": "Disassemble instructions starting at addr, preserving raw hex bytes and any accepted inline comments.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Target address (integer, decimal string, or 0x-prefixed hex string)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 4096, "default": 128 },
                    "unbounded": { "type": "boolean", "default": false, "description": "If true, continue linear disassembly past RET + padding." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_decompile",
            "description": "Decompile the function at addr, returning raw decompiler C separately from accepted annotations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Function address (integer, decimal string, or 0x-prefixed hex string)." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_call_graph",
            "description": "Return call graph edges for the binary, or callers/callees/edges touching a specific function address.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Optional function address to filter callers, callees, and incident edges." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_type_heuristics",
            "description": "Run deterministic ABI/type-guessing heuristics (e.g., Win64 home-slot spills, va_list candidates, stdio constants) kept separate from raw decompiler output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Function address (integer, decimal string, or 0x-prefixed hex string)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 4096, "default": 128 }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_rename",
            "description": "Stage a Proposed function rename in the append-only EditLog for human review. Never mutates accepted project state directly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Function address (integer, decimal string, or 0x-prefixed hex string)." },
                    "name": { "type": "string", "minLength": 1 },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "name"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_comment",
            "description": "Stage a Proposed inline comment in the append-only EditLog for human review. Never mutates accepted project state directly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Target address (integer, decimal string, or 0x-prefixed hex string)." },
                    "text": { "type": "string", "minLength": 1 },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "text"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_type",
            "description": "Stage a Proposed recovered type annotation in the append-only EditLog for human review. Never mutates accepted project state directly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Function address (integer, decimal string, or 0x-prefixed hex string)." },
                    "slot": { "type": "string", "minLength": 1, "description": "Parameter/local slot identifier (e.g., param_2, local_18)." },
                    "type_str": { "type": "string", "minLength": 1, "description": "Candidate C type string (e.g., va_list, FILE *)." },
                    "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "slot", "type_str"],
                "additionalProperties": false
            }
        }),
    ]
}
