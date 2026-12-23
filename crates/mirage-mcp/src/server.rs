use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use mirage_core::{
    AnalysisEngine, EditKind, EditSource, NewEdit, ProjectDb, analyze_function_heuristics,
};
use serde_json::{Value, json};

use crate::protocol::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, JsonRpcRequest, JsonRpcResponse,
    METHOD_NOT_FOUND, PARSE_ERROR, parse_address,
};
use crate::tools::tool_definitions;

const DEFAULT_DISASM_LIMIT: usize = 128;
const MAX_DISASM_LIMIT: usize = 4096;

/// Local JSON-RPC 2.0 / MCP tool server backed strictly by `mirage-core`.
pub struct McpServer {
    engine: Arc<dyn AnalysisEngine>,
    db: Arc<Mutex<ProjectDb>>,
}

impl McpServer {
    pub fn new(engine: Arc<dyn AnalysisEngine>, db: Arc<Mutex<ProjectDb>>) -> Self {
        Self { engine, db }
    }

    /// Process a single line of JSON-RPC input, returning `None` for notifications.
    pub fn handle_json_line(&self, line: &str) -> Option<String> {
        let req: JsonRpcRequest = match serde_json::from_str(line) {
            Ok(req) => req,
            Err(err) => {
                let resp = JsonRpcResponse::err(None, PARSE_ERROR, format!("parse error: {err}"));
                return serde_json::to_string(&resp).ok();
            }
        };
        let resp = self.handle_request(req)?;
        serde_json::to_string(&resp).ok()
    }

    pub fn handle_request(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        if req.jsonrpc != "2.0" {
            return req.id.map(|id| {
                JsonRpcResponse::err(
                    Some(id),
                    INVALID_REQUEST,
                    format!("unsupported jsonrpc version: {}", req.jsonrpc),
                )
            });
        }

        // Notifications do not receive JSON-RPC responses.
        if req.method == "notifications/initialized" || req.method.starts_with("notifications/") {
            return None;
        }
        let id = req.id?;

        let response = match req.method.as_str() {
            "initialize" => JsonRpcResponse::ok(
                Some(id),
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "mirage-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
            "ping" => JsonRpcResponse::ok(Some(id), json!({})),
            "tools/list" => JsonRpcResponse::ok(
                Some(id),
                json!({
                    "tools": tool_definitions()
                }),
            ),
            "tools/call" => self.handle_tools_call(id, req.params),
            other => JsonRpcResponse::err(
                Some(id),
                METHOD_NOT_FOUND,
                format!("unknown method: {other}"),
            ),
        };
        Some(response)
    }

    pub fn serve_stdio<R: BufRead, W: Write>(
        &self,
        reader: R,
        mut writer: W,
    ) -> anyhow::Result<()> {
        for line_res in reader.lines() {
            let line = line_res?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_json_line(&line) {
                writer.write_all(reply.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    fn handle_tools_call(&self, id: Value, params: Option<Value>) -> JsonRpcResponse {
        let Some(params_obj) = params.and_then(|v| v.as_object().cloned()) else {
            return JsonRpcResponse::err(
                Some(id),
                INVALID_PARAMS,
                "tools/call requires an object params payload",
            );
        };
        let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
            return JsonRpcResponse::err(
                Some(id),
                INVALID_PARAMS,
                "tools/call requires string field 'name'",
            );
        };
        let args = params_obj
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let result = match name {
            "list_functions" => self.tool_list_functions(&args),
            "get_disasm" => self.tool_get_disasm(&args),
            "get_decompile" => self.tool_get_decompile(&args),
            "get_call_graph" => self.tool_get_call_graph(&args),
            "get_type_heuristics" => self.tool_get_type_heuristics(&args),
            "propose_rename" => self.tool_propose_rename(&args),
            "propose_comment" => self.tool_propose_comment(&args),
            "propose_type" => self.tool_propose_type(&args),
            other => {
                return JsonRpcResponse::err(
                    Some(id),
                    INVALID_PARAMS,
                    format!("unknown tool: {other}"),
                );
            }
        };

        match result {
            Ok(payload) => match serde_json::to_string_pretty(&payload) {
                Ok(text) => JsonRpcResponse::ok(
                    Some(id),
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "structuredContent": payload,
                        "isError": false
                    }),
                ),
                Err(err) => JsonRpcResponse::err(
                    Some(id),
                    INTERNAL_ERROR,
                    format!("failed to serialize tool result: {err}"),
                ),
            },
            Err((code, msg)) => JsonRpcResponse::err(Some(id), code, msg),
        }
    }

    fn require_binary_hash(&self) -> Result<String, (i64, String)> {
        self.engine
            .binary_info()
            .map(|info| info.binary_hash.clone())
            .ok_or_else(|| (INTERNAL_ERROR, "no binary is currently loaded".to_string()))
    }

    fn lock_db(&self) -> std::sync::MutexGuard<'_, ProjectDb> {
        self.db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn tool_list_functions(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let filter = args
            .get("filter")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase());
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize);

        let funcs = self
            .engine
            .functions()
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let annotations = self
            .lock_db()
            .annotations(&binary_hash)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        let mut rows: Vec<Value> = funcs
            .into_iter()
            .filter_map(|f| {
                let addr_hex = format!("{:#x}", f.address);
                let accepted_name = annotations.renames.get(&f.address).cloned();
                let accepted_signature = annotations.signatures.get(&f.address).cloned();
                if let Some(ref needle) = filter {
                    let matches_name = f.name.to_ascii_lowercase().contains(needle);
                    let matches_addr = addr_hex.to_ascii_lowercase().contains(needle);
                    let matches_alias = accepted_name
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(needle));
                    if !(matches_name || matches_addr || matches_alias) {
                        return None;
                    }
                }
                Some(json!({
                    "address": f.address,
                    "address_hex": addr_hex,
                    "name": f.name,
                    "raw_symbol": f.raw_symbol,
                    "origin": f.origin,
                    "accepted_name": accepted_name,
                    "accepted_signature": accepted_signature,
                }))
            })
            .collect();

        let total = rows.len();
        if offset >= rows.len() {
            rows.clear();
        } else {
            rows = rows.split_off(offset);
            if let Some(lim) = limit {
                rows.truncate(lim);
            }
        }

        Ok(json!({
            "total": total,
            "offset": offset,
            "count": rows.len(),
            "functions": rows
        }))
    }

    fn tool_get_disasm(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let addr = required_addr(args, "addr")?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_DISASM_LIMIT)
            .clamp(1, MAX_DISASM_LIMIT);
        let unbounded = args
            .get("unbounded")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let insns = if unbounded {
            self.engine.disassemble_unbounded(addr, limit)
        } else {
            self.engine.disassemble(addr, limit)
        }
        .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        let annotations = self
            .lock_db()
            .annotations(&binary_hash)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        let items: Vec<Value> = insns
            .into_iter()
            .map(|insn| {
                let comment = annotations.comments.get(&insn.address).cloned();
                json!({
                    "address": insn.address,
                    "address_hex": format!("{:#x}", insn.address),
                    "bytes": insn.hex_bytes(),
                    "mnemonic": insn.mnemonic,
                    "operands": insn.operands,
                    "comment": comment,
                })
            })
            .collect();

        Ok(json!({
            "address": addr,
            "address_hex": format!("{addr:#x}"),
            "unbounded": unbounded,
            "count": items.len(),
            "instructions": items
        }))
    }

    fn tool_get_decompile(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let addr = required_addr(args, "addr")?;

        let raw_c = self
            .engine
            .decompile(addr)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let annotations = self
            .lock_db()
            .annotations(&binary_hash)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        Ok(json!({
            "address": addr,
            "address_hex": format!("{addr:#x}"),
            "raw_c": raw_c,
            "accepted_rename": annotations.renames.get(&addr),
            "accepted_signature": annotations.signatures.get(&addr),
            "accepted_comment": annotations.comments.get(&addr),
            "accepted_types": annotations.types.get(&addr).cloned().unwrap_or_default(),
        }))
    }

    fn tool_get_call_graph(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let filter_addr = match args.get("addr") {
            Some(v) if !v.is_null() => Some(parse_address(v).map_err(|e| (INVALID_PARAMS, e))?),
            _ => None,
        };

        let graph = self
            .engine
            .call_graph()
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let funcs = self
            .engine
            .functions()
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let annotations = self
            .lock_db()
            .annotations(&binary_hash)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        let mut names = BTreeMap::new();
        for f in funcs {
            let resolved = annotations
                .renames
                .get(&f.address)
                .cloned()
                .unwrap_or(f.name);
            names.insert(f.address, resolved);
        }

        let format_edge = |caller: u64, callee: u64, call_site: u64| {
            json!({
                "caller": caller,
                "caller_hex": format!("{caller:#x}"),
                "caller_name": names.get(&caller),
                "callee": callee,
                "callee_hex": format!("{callee:#x}"),
                "callee_name": names.get(&callee),
                "call_site": call_site,
                "call_site_hex": format!("{call_site:#x}"),
            })
        };

        if let Some(addr) = filter_addr {
            let callers: Vec<Value> = graph
                .callers_of(addr)
                .into_iter()
                .map(|c| json!({ "address": c, "address_hex": format!("{c:#x}"), "name": names.get(&c) }))
                .collect();
            let callees: Vec<Value> = graph
                .callees_of(addr)
                .into_iter()
                .map(|c| json!({ "address": c, "address_hex": format!("{c:#x}"), "name": names.get(&c) }))
                .collect();
            let edges: Vec<Value> = graph
                .edges
                .iter()
                .filter(|e| e.caller == addr || e.callee == addr)
                .map(|e| format_edge(e.caller, e.callee, e.call_site))
                .collect();
            Ok(json!({
                "address": addr,
                "address_hex": format!("{addr:#x}"),
                "callers": callers,
                "callees": callees,
                "edges": edges,
            }))
        } else {
            let edges: Vec<Value> = graph
                .edges
                .iter()
                .map(|e| format_edge(e.caller, e.callee, e.call_site))
                .collect();
            Ok(json!({
                "edge_count": edges.len(),
                "edges": edges,
            }))
        }
    }

    fn tool_get_type_heuristics(&self, args: &Value) -> Result<Value, (i64, String)> {
        let info = self
            .engine
            .binary_info()
            .ok_or_else(|| (INTERNAL_ERROR, "no binary is currently loaded".to_string()))?;
        let addr = required_addr(args, "addr")?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_DISASM_LIMIT)
            .clamp(1, MAX_DISASM_LIMIT);

        let insns = self
            .engine
            .disassemble(addr, limit)
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let decompiled = self.engine.decompile(addr).ok();
        let report = analyze_function_heuristics(info, addr, &insns, decompiled.as_deref());

        Ok(json!({
            "address": addr,
            "address_hex": format!("{addr:#x}"),
            "note": "inferred_overlays_separate_from_raw_decompiler",
            "report": report,
        }))
    }

    fn tool_propose_rename(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let addr = required_addr(args, "addr")?;
        let name = required_non_empty_str(args, "name")?;
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::to_string);

        // SAFETY: agent writes MUST always be staged as Proposed in EditLog.
        let entry = self
            .lock_db()
            .propose_edit(NewEdit {
                binary_hash,
                address: addr,
                kind: EditKind::Rename,
                slot: String::new(),
                source: EditSource::Agent,
                new_value: name,
                rationale,
                confidence: None,
            })
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        Ok(proposal_response(&entry))
    }

    fn tool_propose_comment(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let addr = required_addr(args, "addr")?;
        let text = required_non_empty_str(args, "text")?;
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::to_string);

        // SAFETY: agent writes MUST always be staged as Proposed in EditLog.
        let entry = self
            .lock_db()
            .propose_edit(NewEdit {
                binary_hash,
                address: addr,
                kind: EditKind::Comment,
                slot: String::new(),
                source: EditSource::Agent,
                new_value: text,
                rationale,
                confidence: None,
            })
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        Ok(proposal_response(&entry))
    }

    fn tool_propose_type(&self, args: &Value) -> Result<Value, (i64, String)> {
        let binary_hash = self.require_binary_hash()?;
        let addr = required_addr(args, "addr")?;
        let slot = required_non_empty_str(args, "slot")?;
        let type_str = required_non_empty_str(args, "type_str")?;
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::to_string);
        let confidence = match args.get("confidence") {
            Some(v) if !v.is_null() => {
                let c = v.as_f64().ok_or_else(|| {
                    (
                        INVALID_PARAMS,
                        "'confidence' must be a number in 0.0..=1.0".to_string(),
                    )
                })?;
                if !(0.0..=1.0).contains(&c) {
                    return Err((
                        INVALID_PARAMS,
                        "'confidence' must be between 0.0 and 1.0".to_string(),
                    ));
                }
                Some(c)
            }
            _ => None,
        };

        // SAFETY: agent writes MUST always be staged as Proposed in EditLog.
        let entry = self
            .lock_db()
            .propose_edit(NewEdit {
                binary_hash,
                address: addr,
                kind: EditKind::RecoveredType,
                slot,
                source: EditSource::Agent,
                new_value: type_str,
                rationale,
                confidence,
            })
            .map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        Ok(proposal_response(&entry))
    }
}

fn required_addr(args: &Value, field: &str) -> Result<u64, (i64, String)> {
    let val = args
        .get(field)
        .ok_or_else(|| (INVALID_PARAMS, format!("missing required field '{field}'")))?;
    parse_address(val).map_err(|e| (INVALID_PARAMS, e))
}

fn required_non_empty_str(args: &Value, field: &str) -> Result<String, (i64, String)> {
    let raw = args.get(field).and_then(Value::as_str).ok_or_else(|| {
        (
            INVALID_PARAMS,
            format!("missing required string field '{field}'"),
        )
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((INVALID_PARAMS, format!("field '{field}' must not be empty")));
    }
    Ok(trimmed.to_string())
}

fn proposal_response(entry: &mirage_core::EditEntry) -> Value {
    json!({
        "edit_id": entry.id,
        "status": entry.status,
        "source": entry.source,
        "kind": entry.kind,
        "slot": entry.slot,
        "address": entry.address,
        "address_hex": format!("{:#x}", entry.address),
        "previous_value": entry.previous_value,
        "new_value": entry.new_value,
        "rationale": entry.rationale,
        "confidence": entry.confidence,
        "requires_user_review": true,
    })
}
