use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mirage_core::search::{Found, How, Index, Query, Scope, Searcher};
use mirage_core::{
    AnalysisEngine, EditKind, EditSource, FlowGraph, NewEdit, Pattern, ProjectAnnotations,
    ProjectDb, RecoveredType, TextGraph, Xref, analyze_function_heuristics, call_tree, hex,
};
use serde_json::{Value, json};

use crate::protocol::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, JsonRpcRequest, JsonRpcResponse,
    METHOD_NOT_FOUND, PARSE_ERROR, parse_address,
};
use crate::tools::tool_definitions;

/// Whole programs do not fit in anyone's context.
const DEFAULT_FUNCTION_LIMIT: usize = 500;
const DEFAULT_DISASM_LIMIT: usize = 128;
const MAX_DISASM_LIMIT: usize = 4096;
/// How long a request may wait for the analysis of the whole program. It continues with the next.
const PATIENCE: Duration = Duration::from_secs(8);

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
        let mut args = params_obj
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        self.resolve_name(&mut args);

        let result = match name {
            "list_functions" => self.tool_list_functions(&args),
            "get_disasm" => self.tool_get_disasm(&args),
            "get_decompile" => self.tool_get_decompile(&args),
            "get_call_graph" => self.tool_get_call_graph(&args),
            "get_type_heuristics" => self.tool_get_type_heuristics(&args),
            "get_binary_info" => self.tool_binary_info(),
            "read_bytes" => self.tool_read_bytes(&args),
            "find_bytes" => self.tool_find_bytes(&args),
            "search" => self.tool_search(&args),
            "get_xrefs" => self.tool_xrefs(&args),
            "list_strings" => self.tool_strings(&args),
            "list_imports" => self.tool_imports(&args),
            "list_types" => self.tool_types(&args),
            "get_flow_graph" => self.tool_flow_graph(&args),
            "get_call_tree" => self.tool_call_tree(&args),
            "propose_signature" => self.tool_propose_signature(&args),
            "propose_variable_name" => self.tool_propose_variable_name(&args),
            "propose_patch" => self.tool_propose_patch(&args),
            "propose_declaration" => self.tool_propose_declaration(&args),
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

    /// Agents often use a function's name where its address belongs.
    fn resolve_name(&self, args: &mut Value) {
        let Some(addr) = args.get_mut("addr") else {
            return;
        };
        let Some(name) = addr.as_str().map(|text| text.trim().to_string()) else {
            return;
        };
        if parse_address(addr).is_ok() {
            return;
        }
        let renames = self
            .require_binary_hash()
            .ok()
            .and_then(|hash| self.lock_db().annotations(&hash).ok())
            .map(|annotations| annotations.renames)
            .unwrap_or_default();
        let renamed = renames.iter().find(|(_, new)| **new == name);
        let found = renamed.map(|(&address, _)| address).or_else(|| {
            let functions = self.engine.functions().ok()?;
            functions.iter().find(|f| f.name == name).map(|f| f.address)
        });
        if let Some(address) = found {
            *addr = json!(address);
        }
    }

    fn tool_read_bytes(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let length = args.get("length").and_then(Value::as_u64).unwrap_or(64);
        let bytes = self
            .engine
            .read_bytes(addr, length.clamp(1, 4096) as usize)
            .map_err(internal)?;
        let rows: Vec<String> = bytes
            .chunks(16)
            .enumerate()
            .map(|(n, row)| {
                let hex: Vec<String> = row.iter().map(|b| format!("{b:02x}")).collect();
                let text = row.iter().map(|&b| match b {
                    0x20..0x7f => b as char,
                    _ => '.',
                });
                let text: String = text.collect();
                format!("{:#x}  {:<47}  {text}", addr + n as u64 * 16, hex.join(" "))
            })
            .collect();
        Ok(json!({ "address": addr, "count": bytes.len(), "rows": rows }))
    }

    fn tool_find_bytes(&self, args: &Value) -> ToolResult {
        let text = required_non_empty_str(args, "pattern")?;
        let pattern = Pattern::parse(&text).ok_or((INVALID_PARAMS, NOT_BYTES.to_string()))?;
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(100);
        let limit = limit.clamp(1, 1000) as usize;
        let found = self.engine.find_bytes(&pattern, limit).map_err(internal)?;
        let functions = self.engine.functions().map_err(internal)?;
        let sections = self.engine.binary_info().map(|info| info.sections.clone());
        let sections = sections.unwrap_or_default();
        let rows = found.iter().map(|&address| {
            let section = sections
                .iter()
                .find(|s| (s.address..s.address + s.size).contains(&address));
            let function = section.filter(|s| s.is_executable).and_then(|_| {
                let before = functions.iter().filter(|f| f.address <= address);
                before.max_by_key(|f| f.address)
            });
            json!({
                "address": address,
                "address_hex": format!("{address:#x}"),
                "function": function.map(|f| f.name.as_str()),
                "section": section.map(|s| s.name.as_str()),
            })
        });
        let rows: Vec<Value> = rows.collect();
        Ok(json!({ "count": rows.len(), "is_complete": rows.len() < limit, "found": rows }))
    }

    fn tool_search(&self, args: &Value) -> ToolResult {
        let invalid = |message: String| (INVALID_PARAMS, message);
        let list = |key: &str| {
            let items = args.get(key).and_then(Value::as_array);
            items.cloned().unwrap_or_default()
        };
        let terms = list("terms");
        let terms: Vec<&str> = terms.iter().filter_map(Value::as_str).collect();
        let terms = Query::terms(&terms.join("\n"));
        if terms.is_empty() || terms.len() > 200 {
            return Err(invalid("terms takes 1 to 200 texts".into()));
        }
        let scopes = match list("in") {
            some if !some.is_empty() => serde_json::from_value(Value::Array(some))
                .map_err(|err| invalid(format!("in: {err}")))?,
            _ => {
                let fast = Scope::ALL.into_iter();
                fast.filter(|s| !matches!(s, Scope::Bytes | Scope::Assembly))
                    .collect()
            }
        };
        let how = match args.get("how") {
            Some(how) => {
                serde_json::from_value(how.clone()).map_err(|err| invalid(format!("how: {err}")))?
            }
            None => How::Text,
        };
        let query = Query {
            terms,
            scopes,
            how,
            is_case_sensitive: args["case_sensitive"].as_bool().unwrap_or(false),
        };
        let from = match args.get("continue_at") {
            Some(from) => Some(parse_address(from).map_err(invalid)?),
            None => None,
        };
        let limit = args["limit"].as_u64().unwrap_or(100).clamp(1, 1000) as usize;
        let searcher = Searcher::new(&query).map_err(invalid)?;

        let start = Instant::now();
        let engine = self.engine.as_ref();
        let hash = self.require_binary_hash()?;
        let annotations = self.lock_db().annotations(&hash).map_err(internal)?;
        let mut index = Index::new(engine, &annotations).map_err(internal)?;
        let mut found = Found::default();
        if from.is_none() {
            let program = searcher.program(engine, &annotations, &index);
            found.extend(program.map_err(internal)?);
        }
        let mut rest = Vec::new();
        if searcher.is_slow() {
            rest = index.functions().collect();
            rest.retain(|&function| from.is_none_or(|from| function >= from));
        }
        let mut read = 0;
        while read < rest.len() && start.elapsed() < PATIENCE && found.hits.len() < limit {
            found.extend(searcher.function(engine, &mut index, rest[read]));
            read += 1;
        }
        let counts = query.terms.iter().enumerate();
        let counts = counts.map(|(n, term)| (term.clone(), json!(found.count(Some(n), None))));
        let counts: serde_json::Map<String, Value> = counts.collect();
        let rows = found.hits.iter().take(limit).map(|hit| {
            json!({
                "term": query.terms[hit.term],
                "in": hit.scope,
                "address_hex": (hit.scope != Scope::Types).then(|| format!("{:#x}", hit.address)),
                "place": hit.place,
                "text": hit.text.trim(),
            })
        });
        let rows: Vec<Value> = rows.collect();
        let total = found.count(None, None);
        Ok(json!({
            "count": total,
            "is_complete": rows.len() == total && read == rest.len(),
            "continue_at": rest.get(read).map(|at| format!("{at:#x}")),
            "found_per_term": counts,
            "found": rows,
        }))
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

    fn tool_list_functions(&self, args: &Value) -> ToolResult {
        let binary_hash = self.require_binary_hash()?;
        let filter = args
            .get("filter")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase());
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_FUNCTION_LIMIT, |n| n as usize);

        let funcs = self.engine.functions().map_err(internal)?;
        let annotations = self.lock_db().annotations(&binary_hash).map_err(internal)?;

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
            rows.truncate(limit);
        }

        Ok(json!({
            "total": total,
            "offset": offset,
            "count": rows.len(),
            "functions": rows
        }))
    }

    fn tool_get_disasm(&self, args: &Value) -> ToolResult {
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
        .map_err(internal)?;

        let annotations = self.lock_db().annotations(&binary_hash).map_err(internal)?;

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

    fn tool_get_decompile(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let annotations = self.sync()?;
        let progress = self.engine.settle(PATIENCE).map_err(internal)?;
        let code = self.engine.decompile_function(addr).map_err(internal)?;
        let locals: Vec<Value> = code
            .locals
            .iter()
            .map(|l| {
                json!({
                    "name": l.name,
                    "slot": l.original,
                    "type": l.ty,
                    "is_param": l.is_param,
                })
            })
            .collect();
        Ok(json!({
            "address": addr,
            "address_hex": format!("{addr:#x}"),
            "code": code.text(),
            "signature": code.signature,
            "variables": locals,
            "comment": annotations.comments.get(&addr),
            "source": self.engine.source_location(addr),
            "types_are_final": progress.is_done(),
        }))
    }

    fn tool_get_call_graph(&self, args: &Value) -> ToolResult {
        let binary_hash = self.require_binary_hash()?;
        let filter_addr = match args.get("addr") {
            Some(v) if !v.is_null() => Some(parse_address(v).map_err(|e| (INVALID_PARAMS, e))?),
            _ => None,
        };

        let graph = self.engine.call_graph().map_err(internal)?;
        let funcs = self.engine.functions().map_err(internal)?;
        let annotations = self.lock_db().annotations(&binary_hash).map_err(internal)?;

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

    fn tool_get_type_heuristics(&self, args: &Value) -> ToolResult {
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

        let insns = self.engine.disassemble(addr, limit).map_err(internal)?;
        let decompiled = self.engine.decompile(addr).ok();
        let report = analyze_function_heuristics(info, addr, &insns, decompiled.as_deref());

        Ok(json!({
            "address": addr,
            "address_hex": format!("{addr:#x}"),
            "note": "inferred_overlays_separate_from_raw_decompiler",
            "report": report,
        }))
    }

    /// Gives the engine what people have accepted, so that agents read what they see.
    fn sync(&self) -> Result<ProjectAnnotations, (i64, String)> {
        let hash = self.require_binary_hash()?;
        let annotations = self.lock_db().annotations(&hash).map_err(internal)?;
        self.engine
            .apply_annotations(&annotations)
            .map_err(internal)?;
        Ok(annotations)
    }

    fn names(&self) -> Result<BTreeMap<u64, String>, (i64, String)> {
        let annotations = self.sync()?;
        let mut names: BTreeMap<u64, String> = BTreeMap::new();
        for text in self.engine.strings().map_err(internal)?.iter() {
            names.insert(text.address, format!("{:?}", text.text));
        }
        for data in self.engine.data_symbols().map_err(internal)? {
            names.insert(data.address, data.name);
        }
        for import in self.engine.imports().map_err(internal)? {
            for address in import.slot.into_iter().chain(import.thunk) {
                names.insert(address, import.name.clone());
            }
        }
        for function in self.engine.functions().map_err(internal)? {
            names.insert(function.address, function.name);
        }
        names.extend(annotations.renames);
        Ok(names)
    }

    fn tool_binary_info(&self) -> ToolResult {
        let info = self
            .engine
            .binary_info()
            .ok_or_else(|| (INTERNAL_ERROR, "no binary is currently loaded".to_string()))?;
        Ok(json!(info))
    }

    fn tool_xrefs(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let names = self.names()?;
        let functions = self.engine.functions().map_err(internal)?;
        let around = |address: u64| {
            let at = functions
                .partition_point(|f| f.address <= address)
                .checked_sub(1)?;
            let function = &functions[at];
            let end = function.address + function.size_hint.unwrap_or(1).max(1);
            (address < end).then(|| {
                names
                    .get(&function.address)
                    .unwrap_or(&function.name)
                    .clone()
            })
        };
        let xrefs = self.engine.xrefs().map_err(internal)?;
        let end = functions
            .iter()
            .find(|f| f.address == addr)
            .map_or(addr + 1, |f| addr + f.size_hint.unwrap_or(1).max(1));
        let show = |x: &Xref, other: u64| {
            json!({
                "from": format!("{:#x}", x.from),
                "to": format!("{:#x}", x.to),
                "kind": x.kind,
                "name": names.get(&other).cloned().or_else(|| around(other)),
            })
        };
        let to: Vec<Value> = xrefs.to(addr).iter().map(|x| show(x, x.from)).collect();
        let from: Vec<Value> = xrefs
            .from_range(addr, end)
            .iter()
            .map(|x| show(x, x.to))
            .collect();
        Ok(json!({
            "address_hex": format!("{addr:#x}"),
            "name": names.get(&addr),
            "references_to": to,
            "references_from": from,
        }))
    }

    fn tool_strings(&self, args: &Value) -> ToolResult {
        let xrefs = self.engine.xrefs().map_err(internal)?;
        let strings = self.engine.strings().map_err(internal)?;
        page(
            args,
            "strings",
            strings.iter(),
            |s| s.text.clone(),
            |s| {
                json!({
                    "address_hex": format!("{:#x}", s.address),
                    "text": s.text,
                    "encoding": s.encoding,
                    "references": xrefs.to(s.address).len(),
                })
            },
        )
    }

    fn tool_imports(&self, args: &Value) -> ToolResult {
        let imports = self.engine.imports().map_err(internal)?;
        page(
            args,
            "imports",
            imports.iter(),
            |i| i.name.clone(),
            |i| {
                json!({
                    "name": i.name,
                    "library": i.library,
                    "address_hex": i.thunk.or(i.slot).map(|a| format!("{a:#x}")),
                    "signature": i.signature,
                })
            },
        )
    }

    fn tool_types(&self, args: &Value) -> ToolResult {
        self.sync()?;
        let types = self.engine.types().map_err(internal)?;
        page(
            args,
            "types",
            types.types.values(),
            |t| t.name.clone(),
            |t| json!({ "name": t.name, "definition": t.definition() }),
        )
    }

    fn tool_flow_graph(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let names = self.names()?;
        let instructions = self
            .engine
            .disassemble(addr, MAX_DISASM_LIMIT)
            .map_err(internal)?;
        let flow = FlowGraph::build(&instructions);
        let texts: Vec<Vec<String>> = flow
            .blocks
            .iter()
            .map(|block| {
                let mut lines = vec![format!("{:x}", block.start)];
                lines.extend(instructions[block.instructions.clone()].iter().map(|i| {
                    let target = i.operands.strip_prefix("0x");
                    let target = target.and_then(|hex| u64::from_str_radix(hex, 16).ok());
                    let operands = target.and_then(|a| names.get(&a)).unwrap_or(&i.operands);
                    format!("{:<7} {operands}", i.mnemonic.to_ascii_lowercase())
                        .trim_end()
                        .to_string()
                }));
                lines
            })
            .collect();
        let mut edges = Vec::new();
        for (from, block) in flow.blocks.iter().enumerate() {
            edges.extend(block.successors.iter().map(|&(to, kind)| (from, to, kind)));
        }
        Ok(json!({
            "address_hex": format!("{addr:#x}"),
            "blocks": flow.blocks.len(),
            "graph": TextGraph::draw(&texts, &edges).to_string(),
        }))
    }

    fn tool_call_tree(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .unwrap_or(4)
            .clamp(1, 16) as usize;
        let callers = args
            .get("callers")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let names = self.names()?;
        let calls = self.engine.call_graph().map_err(internal)?;
        let next = |address: u64| match callers {
            true => calls.callers_of(address),
            false => calls.callees_of(address),
        };
        let mut text = String::new();
        for branch in call_tree(&next, addr, depth, 500) {
            let name = names.get(&branch.address).cloned();
            text.push_str(&branch.prefix);
            text.push_str(&name.unwrap_or_else(|| format!("sub_{:x}", branch.address)));
            text.push_str(if branch.repeated { " ↑\n" } else { "\n" });
        }
        Ok(json!({ "address_hex": format!("{addr:#x}"), "callers": callers, "tree": text }))
    }

    /// Agents only ever propose. A person accepts or rejects each change in Mirage.
    ///
    /// Types the engine cannot read are refused right away, so that agents can correct them.
    fn propose(
        &self,
        args: &Value,
        addr: u64,
        kind: EditKind,
        slot: String,
        value: String,
    ) -> ToolResult {
        let annotations = self.sync()?;
        let mut wanted = annotations.clone();
        match kind {
            EditKind::FunctionSignature => {
                wanted.signatures.insert(addr, value.clone());
            }
            EditKind::RecoveredType => wanted.types.entry(addr).or_default().push(RecoveredType {
                slot: slot.clone(),
                type_str: value.clone(),
            }),
            EditKind::TypeHeader => {
                wanted.headers.insert(slot.clone(), value.clone());
            }
            EditKind::Patch => {
                let bytes = Pattern::parse(&value).and_then(|pattern| pattern.exact());
                wanted.patches.extend(bytes.map(|bytes| (addr, bytes)));
            }
            _ => {}
        }
        if wanted != annotations {
            let before = self
                .engine
                .apply_annotations(&annotations)
                .map_err(internal)?;
            let after = self.engine.apply_annotations(&wanted).map_err(internal)?;
            self.engine
                .apply_annotations(&annotations)
                .map_err(internal)?;
            if let Some(problem) = after.into_iter().find(|p| !before.contains(p)) {
                return Err((INVALID_PARAMS, problem));
            }
        }
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::to_string);
        let confidence = match args.get("confidence") {
            Some(v) if !v.is_null() => {
                let valid = v.as_f64().filter(|c| (0.0..=1.0).contains(c));
                let message = "'confidence' must be a number between 0.0 and 1.0";
                Some(valid.ok_or_else(|| (INVALID_PARAMS, message.to_string()))?)
            }
            _ => None,
        };
        let entry = self
            .lock_db()
            .propose_edit(NewEdit {
                binary_hash: self.require_binary_hash()?,
                address: addr,
                kind,
                slot,
                source: EditSource::Agent,
                new_value: value,
                rationale,
                confidence,
            })
            .map_err(internal)?;
        Ok(proposal_response(&entry))
    }

    fn tool_propose_rename(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let name = required_name(args, "name")?;
        self.propose(args, addr, EditKind::Rename, String::new(), name)
    }

    fn tool_propose_comment(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let text = required_non_empty_str(args, "text")?;
        self.propose(args, addr, EditKind::Comment, String::new(), text)
    }

    fn tool_propose_type(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let slot = required_non_empty_str(args, "slot")?;
        let ty = required_non_empty_str(args, "type_str")?;
        self.propose(args, addr, EditKind::RecoveredType, slot, ty)
    }

    fn tool_propose_signature(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let signature = required_non_empty_str(args, "signature")?;
        self.propose(
            args,
            addr,
            EditKind::FunctionSignature,
            String::new(),
            signature,
        )
    }

    fn tool_propose_variable_name(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let slot = required_non_empty_str(args, "slot")?;
        let name = required_name(args, "name")?;
        self.propose(args, addr, EditKind::LocalRename, slot, name)
    }

    fn tool_propose_patch(&self, args: &Value) -> ToolResult {
        let addr = required_addr(args, "addr")?;
        let text = required_non_empty_str(args, "bytes")?;
        let bytes = Pattern::parse(&text).and_then(|pattern| pattern.exact());
        let bytes = bytes.ok_or((INVALID_PARAMS, NOT_BYTES.to_string()))?;
        self.propose(args, addr, EditKind::Patch, String::new(), hex(&bytes))
    }

    fn tool_propose_declaration(&self, args: &Value) -> ToolResult {
        let code = required_non_empty_str(args, "code")?;
        let title = code
            .split(['{', ';'])
            .next()
            .unwrap_or(&code)
            .trim()
            .to_string();
        self.propose(args, 0, EditKind::TypeHeader, title, code)
    }
}

const NOT_BYTES: &str = "write hexadecimal bytes such as 48 8b 05, or text in quotes";

type ToolResult = Result<Value, (i64, String)>;

fn internal(error: impl std::fmt::Display) -> (i64, String) {
    (INTERNAL_ERROR, error.to_string())
}

/// Filters a list by name and returns the part the client asked for.
fn page<'a, T: 'a>(
    args: &Value,
    field: &str,
    items: impl Iterator<Item = &'a T>,
    name: impl Fn(&T) -> String,
    show: impl Fn(&T) -> Value,
) -> ToolResult {
    let filter = args
        .get("filter")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    let number = |key| args.get(key).and_then(Value::as_u64).map(|n| n as usize);
    let (offset, limit) = (
        number("offset").unwrap_or(0),
        number("limit").unwrap_or(200),
    );
    let found: Vec<&T> = items
        .filter(|item| filter.is_empty() || name(item).to_lowercase().contains(&filter))
        .collect();
    let rows: Vec<Value> = found
        .iter()
        .skip(offset)
        .take(limit)
        .map(|item| show(item))
        .collect();
    Ok(json!({ "total": found.len(), "offset": offset, "count": rows.len(), field: rows }))
}

fn required_name(args: &Value, field: &str) -> Result<String, (i64, String)> {
    let name = required_non_empty_str(args, field)?;
    match name.chars().any(char::is_whitespace) {
        true => Err((INVALID_PARAMS, format!("'{field}' must not contain spaces"))),
        false => Ok(name),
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
