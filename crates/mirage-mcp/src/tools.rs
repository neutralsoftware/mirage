use serde_json::{Value, json};

/// Schemas of all tools. Those that change something only ever make proposals.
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
                    "limit": { "type": "integer", "minimum": 1, "default": 500, "description": "Maximum number of functions to return. The result says how many there are in total." }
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
                    "addr": { "description": "Target address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 4096, "default": 128 },
                    "unbounded": { "type": "boolean", "default": false, "description": "If true, continue linear disassembly past RET + padding." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_decompile",
            "description": "Decompile the function at addr to C, with everything a person has accepted applied. Also lists the variables with the slot to use in propose_type and propose_variable_name. While types_are_final is false, the types of the whole program are still being worked out, and asking again later gives better code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Function address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." }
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
                    "addr": { "description": "Function address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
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
                    "addr": { "description": "Function address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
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
                    "addr": { "description": "Target address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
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
                    "addr": { "description": "Function address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "slot": { "type": "string", "minLength": 1, "description": "Parameter/local slot identifier (e.g., param_2, local_18)." },
                    "type_str": { "type": "string", "minLength": 1, "description": "Candidate C type string (e.g., va_list, FILE *)." },
                    "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "slot", "type_str"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_binary_info",
            "description": "Format, architecture, entry point and sections of the loaded program.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "read_bytes",
            "description": "Read the program's bytes at addr as a hex dump, for tables, keys and other data.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "length": { "type": "integer", "minimum": 1, "maximum": 4096, "default": 64 }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "find_bytes",
            "description": "Find bytes or text anywhere in the program. Returns addresses with the function or section around them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "minLength": 1, "description": "Hexadecimal bytes with ?? for unknown ones such as 48 8b ?? 05, or text in quotes." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 100 }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "search",
            "description": "Look for many things in the whole program at once: names, strings, types, comments, bytes, assembly and decompiled C. Prefer this to reading functions one by one. Searching assembly and C reads every function; if the reply has a continue_at, ask again with it to go on.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terms": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "maxItems": 200, "description": "What to look for. Each is looked for on its own." },
                    "in": { "type": "array", "items": { "type": "string", "enum": ["names", "strings", "types", "comments", "bytes", "assembly", "code"] }, "minItems": 1, "description": "Where to look. Names, strings, types, comments and code if left out." },
                    "how": { "type": "string", "enum": ["text", "word", "regex"], "default": "text" },
                    "case_sensitive": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 100, "description": "Hits to return. The counts are always complete for what was read." },
                    "continue_at": { "description": "Address from the previous reply, to go on with assembly and C." }
                },
                "required": ["terms"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_xrefs",
            "description": "List what refers to an address (code, data or string) and what the function there refers to.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_strings",
            "description": "List strings in the program with the number of references to each.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Case-insensitive text to look for." },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "default": 200 }
                },
                "required": [],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_imports",
            "description": "List functions the program takes from libraries, with their C prototypes where known.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Case-insensitive text to look for." },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "default": 200 }
                },
                "required": [],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "list_types",
            "description": "List structures, unions, enums and typedefs with their definitions in C, from debug information and accepted declarations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Case-insensitive text to look for." },
                    "offset": { "type": "integer", "minimum": 0 },
                    "limit": { "type": "integer", "minimum": 1, "default": 200 }
                },
                "required": [],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_flow_graph",
            "description": "Draw the control flow of a function as text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "get_call_tree",
            "description": "Draw as text what a function calls, or what calls it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 16, "default": 4 },
                    "callers": { "type": "boolean", "default": false, "description": "Show callers instead." }
                },
                "required": ["addr"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_signature",
            "description": "Propose a C prototype for a function. A person reviews it in Mirage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "signature": { "type": "string", "minLength": 1, "description": "For example: int parse(const char *text, size_t length)" },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "signature"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_variable_name",
            "description": "Propose a name for a parameter or local variable. A person reviews it in Mirage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "slot": { "type": "string", "minLength": 1, "description": "The slot get_decompile lists for the variable." },
                    "name": { "type": "string", "minLength": 1 },
                    "rationale": { "type": "string" }
                },
                "required": ["addr", "slot", "name"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_patch",
            "description": "Propose other bytes at an address, for example to change a branch. The file itself never changes: a person reviews the patch in Mirage and may save a patched copy. Instructions must keep their size, so fill what is left with the processor's no-operation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "addr": { "description": "Address (integer, decimal string, 0x-prefixed hex string, or the name of a function)." },
                    "bytes": { "type": "string", "minLength": 1, "description": "Hexadecimal bytes such as 90 90, or text in quotes." },
                    "rationale": { "type": "string" },
                    "confidence": { "type": "number", "minimum": 0, "maximum": 1 }
                },
                "required": ["addr", "bytes"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose_declaration",
            "description": "Propose C declarations: structures, unions, enums, typedefs or prototypes. A person reviews them in Mirage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "minLength": 1, "description": "For example: struct Item { char name[32]; int price; };" },
                    "rationale": { "type": "string" }
                },
                "required": ["code"],
                "additionalProperties": false
            }
        }),
    ]
}
