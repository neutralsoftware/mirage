use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use mirage_core::{
    AnalysisEngine, ArchKind, BinaryFormat, BinaryInfo, CallEdge, CallGraph, CoreResult,
    EditStatus, FunctionInfo, FunctionOrigin, Instruction, ProjectDb,
};
use mirage_ghidra::GhidraEngine;
use mirage_mcp::McpServer;
use serde_json::{Value, json};

const MOCK_HASH: &str = "0123456789abcdef";

struct MockEngine {
    info: BinaryInfo,
    functions: Vec<FunctionInfo>,
    instructions: Vec<Instruction>,
    decompiled: String,
    graph: CallGraph,
}

impl MockEngine {
    fn win64_sample() -> Self {
        Self {
            info: BinaryInfo {
                path: "mock_win64.exe".to_string(),
                binary_hash: MOCK_HASH.to_string(),
                format: BinaryFormat::Pe64,
                arch: ArchKind::X86_64,
                language_id: "x86:LE:64:default:windows".to_string(),
                pointer_size: 8,
                big_endian: false,
                image_base: 0x140000000,
                entry_point: Some(0x140001000),
                is_stripped: true,
                sections: vec![],
                debug_info: None,
                slices: vec![],
            },
            functions: vec![
                FunctionInfo {
                    size_hint: Some(32),
                    ..FunctionInfo::new(0x140001000, "FUN_140001000", FunctionOrigin::Discovered)
                },
                FunctionInfo {
                    raw_symbol: Some("log_varargs".to_string()),
                    size_hint: Some(48),
                    ..FunctionInfo::new(0x140001200, "log_varargs", FunctionOrigin::SymbolTable)
                },
            ],
            instructions: vec![
                Instruction {
                    address: 0x140001200,
                    bytes: vec![0x48, 0x89, 0x54, 0x24, 0x10],
                    mnemonic: "MOV".to_string(),
                    operands: "qword ptr [RSP + 0x10],RDX".to_string(),
                    known_flow: None,
                },
                Instruction {
                    address: 0x140001205,
                    bytes: vec![0x4c, 0x89, 0x44, 0x24, 0x18],
                    mnemonic: "MOV".to_string(),
                    operands: "qword ptr [RSP + 0x18],R8".to_string(),
                    known_flow: None,
                },
                Instruction {
                    address: 0x14000120a,
                    bytes: vec![0x48, 0x8d, 0x44, 0x24, 0x10],
                    mnemonic: "LEA".to_string(),
                    operands: "RAX,[RSP + 0x10]".to_string(),
                    known_flow: None,
                },
                Instruction {
                    address: 0x14000120f,
                    bytes: vec![0xc3],
                    mnemonic: "RET".to_string(),
                    operands: String::new(),
                    known_flow: None,
                },
            ],
            decompiled: "int log_varargs(int n, ...) { FILE *s = __acrt_iob_func(1); return vfprintf(s, \"%d\", ap); }".to_string(),
            graph: CallGraph::new(vec![CallEdge {
                caller: 0x140001000,
                callee: 0x140001200,
                call_site: 0x140001012,
            }]),
        }
    }
}

impl AnalysisEngine for MockEngine {
    fn load_binary(&mut self, _path: &Path) -> CoreResult<()> {
        Ok(())
    }

    fn binary_info(&self) -> Option<&BinaryInfo> {
        Some(&self.info)
    }

    fn functions(&self) -> CoreResult<Vec<FunctionInfo>> {
        Ok(self.functions.clone())
    }

    fn disassemble(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let _ = addr;
        Ok(self
            .instructions
            .iter()
            .take(count.min(3))
            .cloned()
            .collect())
    }

    fn disassemble_unbounded(&self, addr: u64, count: usize) -> CoreResult<Vec<Instruction>> {
        let _ = addr;
        Ok(self.instructions.iter().take(count).cloned().collect())
    }

    fn decompile(&self, _addr: u64) -> CoreResult<String> {
        Ok(self.decompiled.clone())
    }

    fn call_graph(&self) -> CoreResult<CallGraph> {
        Ok(self.graph.clone())
    }
}

fn call_rpc(server: &McpServer, payload: Value) -> Value {
    let line = serde_json::to_string(&payload).unwrap();
    let reply = server
        .handle_json_line(&line)
        .expect("expected JSON-RPC response");
    serde_json::from_str(&reply).unwrap()
}

fn call_tool(server: &McpServer, id: u64, name: &str, args: Value) -> Value {
    let resp = call_rpc(
        server,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args
            }
        }),
    );
    assert!(resp.get("error").is_none(), "unexpected error: {resp}");
    assert_eq!(resp["result"]["isError"], false);
    resp["result"]["structuredContent"].clone()
}

fn make_mock_server() -> (McpServer, Arc<Mutex<ProjectDb>>) {
    let db = Arc::new(Mutex::new(ProjectDb::open_in_memory().unwrap()));
    let server = McpServer::new(Arc::new(MockEngine::win64_sample()), Arc::clone(&db));
    (server, db)
}

#[test]
fn initialize_ping_and_list_tools() {
    let (server, _db) = make_mock_server();

    let init = call_rpc(
        &server,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "mirage-mcp");

    let notif =
        server.handle_json_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert!(notif.is_none());

    let ping = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    );
    assert_eq!(ping["result"], json!({}));

    let tools = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    );
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "list_functions",
        "get_disasm",
        "get_decompile",
        "get_call_graph",
        "get_type_heuristics",
        "propose_rename",
        "propose_comment",
        "propose_type",
        "find_bytes",
        "search",
        "propose_patch",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
}

#[test]
fn read_tools_over_jsonrpc() {
    let (server, _db) = make_mock_server();

    let all_fns = call_tool(&server, 1, "list_functions", json!({}));
    assert_eq!(all_fns["total"], 2);
    let filtered = call_tool(&server, 2, "list_functions", json!({ "filter": "varargs" }));
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["functions"][0]["name"], "log_varargs");

    let disasm_hex = call_tool(
        &server,
        3,
        "get_disasm",
        json!({ "addr": "0x140001200", "limit": 8 }),
    );
    assert_eq!(disasm_hex["count"], 3);
    assert_eq!(disasm_hex["instructions"][0]["bytes"], "48 89 54 24 10");

    let disasm_num = call_tool(
        &server,
        4,
        "get_disasm",
        json!({ "addr": 0x140001200u64, "limit": 8, "unbounded": true }),
    );
    assert_eq!(disasm_num["count"], 4);

    let decomp = call_tool(
        &server,
        5,
        "get_decompile",
        json!({ "addr": "0x140001200" }),
    );
    assert!(
        decomp["code"]
            .as_str()
            .unwrap()
            .contains("__acrt_iob_func(1)")
    );

    let cg_all = call_tool(&server, 6, "get_call_graph", json!({}));
    assert_eq!(cg_all["edge_count"], 1);
    let cg_filtered = call_tool(
        &server,
        7,
        "get_call_graph",
        json!({ "addr": "0x140001200" }),
    );
    assert_eq!(cg_filtered["callers"].as_array().unwrap().len(), 1);
    assert_eq!(cg_filtered["callees"].as_array().unwrap().len(), 0);

    let heur = call_tool(
        &server,
        8,
        "get_type_heuristics",
        json!({ "addr": "0x140001200" }),
    );
    assert_eq!(
        heur["note"],
        "inferred_overlays_separate_from_raw_decompiler"
    );
    let overlays = heur["report"]["overlays"].as_array().unwrap();
    assert!(overlays.iter().any(|o| o["kind"] == "Win64HomeSlotSpill"));
    assert!(
        overlays
            .iter()
            .any(|o| o["kind"] == "VaListCandidate" && o["suggested_type"] == "va_list")
    );
    assert!(
        overlays
            .iter()
            .any(|o| o["kind"] == "StandardStreamConstant" && o["label"] == "stdout")
    );
}

#[test]
fn staged_write_tools_never_silently_mutate_state() {
    let (server, db) = make_mock_server();

    let r = call_tool(
        &server,
        1,
        "propose_rename",
        json!({ "addr": "0x140001000", "name": "entry_dispatch", "rationale": "calls log_varargs" }),
    );
    assert_eq!(r["status"], "Proposed");
    assert_eq!(r["source"], "Agent");
    assert_eq!(r["requires_user_review"], true);

    let c = call_tool(
        &server,
        2,
        "propose_comment",
        json!({ "addr": "0x140001200", "text": "spills varargs home slots" }),
    );
    assert_eq!(c["status"], "Proposed");

    let t = call_tool(
        &server,
        3,
        "propose_type",
        json!({ "addr": "0x140001200", "slot": "param_2", "type_str": "va_list", "confidence": 0.91 }),
    );
    assert_eq!(t["status"], "Proposed");

    let p = call_tool(
        &server,
        4,
        "propose_patch",
        json!({ "addr": "0x140001200", "bytes": "90 0x90", "rationale": "skips the check" }),
    );
    assert_eq!(p["status"], "Proposed");
    assert_eq!(p["new_value"], "90 90");
    let refused = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "propose_patch", "arguments": {"addr": "0x140001200", "bytes": "9? 90"}}}),
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("hexadecimal")
    );
    let patch_id = p["edit_id"].as_i64().unwrap();
    db.lock().unwrap().reject_edit(patch_id).unwrap();

    // Accepted annotations MUST remain empty until user review.
    {
        let guard = db.lock().unwrap();
        let ann = guard.annotations(MOCK_HASH).unwrap();
        assert!(ann.renames.is_empty());
        assert!(ann.comments.is_empty());
        assert!(ann.types.is_empty());
        assert_eq!(guard.pending_proposals(MOCK_HASH).unwrap().len(), 3);
    }

    // Accept rename and reject comment.
    let rename_id = r["edit_id"].as_i64().unwrap();
    let comment_id = c["edit_id"].as_i64().unwrap();
    {
        let mut guard = db.lock().unwrap();
        assert_eq!(
            guard.accept_edit(rename_id).unwrap().status,
            EditStatus::Accepted
        );
        assert_eq!(
            guard.reject_edit(comment_id).unwrap().status,
            EditStatus::Rejected
        );
    }

    let fns = call_tool(
        &server,
        4,
        "list_functions",
        json!({ "filter": "entry_dispatch" }),
    );
    assert_eq!(fns["total"], 1);
    assert_eq!(fns["functions"][0]["accepted_name"], "entry_dispatch");

    let decomp = call_tool(
        &server,
        5,
        "get_decompile",
        json!({ "addr": "0x140001000" }),
    );
    assert!(decomp["code"].is_string());

    // Undo removes accepted rename cleanly.
    {
        let mut guard = db.lock().unwrap();
        guard.undo(MOCK_HASH).unwrap().unwrap();
    }
    let fns_after_undo = call_tool(
        &server,
        6,
        "list_functions",
        json!({ "filter": "entry_dispatch" }),
    );
    assert_eq!(fns_after_undo["total"], 0);
}

#[test]
fn error_handling_and_stdio_roundtrip() {
    let (server, _db) = make_mock_server();

    let parse_err = server.handle_json_line("{bad json").unwrap();
    let parse_val: Value = serde_json::from_str(&parse_err).unwrap();
    assert_eq!(parse_val["error"]["code"], -32700);

    let method_err = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 10, "method": "nope/method"}),
    );
    assert_eq!(method_err["error"]["code"], -32601);

    let unknown_tool = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": {"name": "delete_everything"}}),
    );
    assert_eq!(unknown_tool["error"]["code"], -32602);

    let bad_addr = call_rpc(
        &server,
        json!({"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "get_disasm", "arguments": {"addr": "0xzzzz"}}}),
    );
    assert_eq!(bad_addr["error"]["code"], -32602);

    let input = concat!(
        "\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
    );
    let mut out = Vec::new();
    server.serve_stdio(Cursor::new(input), &mut out).unwrap();
    let lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
    assert_eq!(lines.len(), 2);
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("mirage_mcp_e2e_{}_{}", std::process::id(), label));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn end_to_end_ghidra_mcp_session() {
    let tmp = TempDirGuard::new("session");
    let src = tmp.path.join("sample.c");
    let bin = tmp.path.join("sample_bin");
    std::fs::write(
        &src,
        "__attribute__((noinline)) int helper(int x, int y) { return (x * 7) ^ y; }\nint main(int argc, char **argv) { (void)argv; return helper(argc, 5) + 1; }\n",
    )
    .unwrap();

    let status = Command::new("clang")
        .args(["-O1", src.to_str().unwrap(), "-o", bin.to_str().unwrap()])
        .status()
        .expect("run clang");
    assert!(status.success(), "clang failed");

    let mut engine = GhidraEngine::new();
    engine.load_binary(&bin).expect("load compiled binary");
    let db = Arc::new(Mutex::new(ProjectDb::open_in_memory().unwrap()));
    let server = McpServer::new(Arc::new(engine), Arc::clone(&db));

    let funcs = call_tool(&server, 1, "list_functions", json!({ "filter": "helper" }));
    assert!(funcs["total"].as_u64().unwrap() >= 1);
    let helper_addr = funcs["functions"][0]["address_hex"].as_str().unwrap();

    let disasm = call_tool(
        &server,
        2,
        "get_disasm",
        json!({ "addr": helper_addr, "limit": 64 }),
    );
    assert!(disasm["count"].as_u64().unwrap() >= 1);

    let decomp = call_tool(&server, 3, "get_decompile", json!({ "addr": helper_addr }));
    assert!(decomp["code"].as_str().unwrap().contains("helper"));

    let cg = call_tool(&server, 4, "get_call_graph", json!({}));
    assert!(
        cg["edge_count"].as_u64().unwrap() >= 1,
        "expected call graph edge, got: {cg}"
    );

    let prop = call_tool(
        &server,
        5,
        "propose_rename",
        json!({ "addr": helper_addr, "name": "mix_xy", "rationale": "x * 7 ^ y" }),
    );
    assert_eq!(prop["status"], "Proposed");
    assert_eq!(prop["requires_user_review"], true);
}

/// Sends a call that should be refused and returns the message.
fn refused(server: &McpServer, name: &str, args: Value) -> String {
    let params = json!({ "name": name, "arguments": args });
    let reply = call_rpc(
        server,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params }),
    );
    reply["error"]["message"]
        .as_str()
        .expect("an error")
        .to_string()
}

#[test]
fn an_agent_can_work_through_a_stripped_program() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mirage-ghidra/tests/fixtures/shop-stripped-arm64.elf"
    );
    let mut engine = GhidraEngine::new();
    engine.load_binary(Path::new(path)).unwrap();
    let hash = engine.binary_info().unwrap().binary_hash.clone();
    let db = Arc::new(Mutex::new(ProjectDb::open_in_memory().unwrap()));
    let server = McpServer::new(Arc::new(engine), Arc::clone(&db));

    assert_eq!(
        call_tool(&server, 1, "get_binary_info", json!({}))["format"],
        "Elf64"
    );
    let strings = call_tool(&server, 2, "list_strings", json!({ "filter": "MEMORY" }));
    assert_eq!(strings["total"], 1);
    let xrefs = call_tool(
        &server,
        3,
        "get_xrefs",
        json!({ "addr": strings["strings"][0]["address_hex"] }),
    );
    let user = &xrefs["references_to"][0];
    assert_eq!(user["name"], "sub_1010794");

    let imports = call_tool(&server, 4, "list_imports", json!({ "filter": "calloc" }));
    let signature = imports["imports"][0]["signature"].as_str().unwrap();
    assert!(signature.starts_with("void *calloc(size_t "), "{signature}");
    let graph = call_tool(&server, 5, "get_flow_graph", json!({ "addr": "0x1010794" }));
    let drawing = graph["graph"].as_str().unwrap();
    assert!(
        drawing.contains("calloc") && drawing.contains('▼'),
        "{drawing}"
    );
    let tree = call_tool(&server, 6, "get_call_tree", json!({ "addr": "0x1010794" }));
    assert!(tree["tree"].as_str().unwrap().contains("─ exit"), "{tree}");
    let callers = call_tool(
        &server,
        7,
        "get_call_tree",
        json!({ "addr": "0x1010794", "callers": true }),
    );
    assert!(
        callers["tree"].as_str().unwrap().contains("main"),
        "{callers}"
    );

    // What the decompiler cannot read is refused with the reason.
    refused(
        &server,
        "propose_declaration",
        json!({ "code": "struct Item { int" }),
    );
    refused(
        &server,
        "propose_signature",
        json!({ "addr": "0x1010794", "signature": "nonsense!" }),
    );
    refused(
        &server,
        "propose_rename",
        json!({ "addr": "0x1010794", "name": "two words" }),
    );
    let code = "struct Item { char name[32]; int price; };";
    let declared = call_tool(&server, 8, "propose_declaration", json!({ "code": code }));
    let signature = "int *item_new(const char *name, int price)";
    let typed = call_tool(
        &server,
        9,
        "propose_signature",
        json!({ "addr": "0x1010794", "signature": signature }),
    );

    // Nothing changes until a person accepts it.
    let before = call_tool(&server, 10, "get_decompile", json!({ "addr": "0x1010794" }));
    assert!(!before["code"].as_str().unwrap().contains("price"));
    assert_eq!(
        call_tool(&server, 11, "list_types", json!({ "filter": "item" }))["total"],
        0
    );
    for proposal in [declared, typed] {
        db.lock()
            .unwrap()
            .accept_edit(proposal["edit_id"].as_i64().unwrap())
            .unwrap();
    }
    assert!(
        db.lock()
            .unwrap()
            .pending_proposals(&hash)
            .unwrap()
            .is_empty()
    );
    let after = call_tool(&server, 12, "get_decompile", json!({ "addr": "0x1010794" }));
    assert!(
        after["code"].as_str().unwrap().contains("int price)"),
        "{after}"
    );
    assert_eq!(after["variables"][1]["name"], "price");
    let types = call_tool(&server, 13, "list_types", json!({ "filter": "item" }));
    assert_eq!(types["types"][0]["name"], "Item");
}

#[test]
fn many_things_are_searched_in_one_request() {
    let (server, _db) = make_mock_server();
    let terms = json!(["log_varargs", "mov", "nowhere"]);
    let found = call_tool(
        &server,
        1,
        "search",
        json!({ "terms": terms, "in": ["names", "assembly"] }),
    );
    let count = |term: &str| found["found_per_term"][term].as_u64().unwrap();
    assert!(count("log_varargs") >= 1, "{found:#}");
    assert!(count("mov") >= 1, "{found:#}");
    assert_eq!(count("nowhere"), 0);
    assert_eq!(found["is_complete"], true);
    assert_eq!(found["continue_at"], Value::Null);

    let few = call_tool(
        &server,
        2,
        "search",
        json!({ "terms": terms, "in": ["assembly"], "limit": 1 }),
    );
    assert_eq!(few["found"].as_array().unwrap().len(), 1);
    assert_eq!(few["is_complete"], false);
}
