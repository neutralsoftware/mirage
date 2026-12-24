//! What the engine recovers from the small programs in `fixtures`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mirage_core::{
    AnalysisEngine, ArchKind, BinaryFormat, CoreError, FunctionInfo, FunctionOrigin, LoadOptions,
    Pattern, ProjectAnnotations, RecoveredType, TypeKind, XrefKind,
};
use mirage_ghidra::GhidraEngine;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load(name: &str) -> GhidraEngine {
    let mut engine = GhidraEngine::new();
    engine.load_binary(&fixture(name)).expect("load");
    engine
}

fn function(engine: &GhidraEngine, name: &str) -> FunctionInfo {
    let functions = engine.functions().unwrap();
    functions
        .into_iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("no function {name}"))
}

fn code(engine: &GhidraEngine, name: &str) -> String {
    engine
        .decompile(function(engine, name).address)
        .expect("decompile")
}

#[track_caller]
fn assert_contains(code: &str, expected: &[&str]) {
    for text in expected {
        assert!(code.contains(text), "missing `{text}` in:\n{code}");
    }
}

#[test]
fn dwarf_gives_names_and_types() {
    let engine = load("shop.elf");
    assert!(
        engine
            .binary_info()
            .unwrap()
            .debug_info
            .as_ref()
            .unwrap()
            .starts_with("DWARF")
    );
    let item_new = function(&engine, "item_new");
    assert_eq!(item_new.origin, FunctionOrigin::DebugInfo);
    assert_eq!(
        item_new.signature.unwrap(),
        "Item *item_new(char *name, int price)"
    );
    assert_contains(
        &code(&engine, "item_new"),
        &[
            "Item *item_new(char *name, int price)",
            "->price = price;",
            "->count = 1;",
            "stderr",
        ],
    );
    assert_contains(
        &code(&engine, "cart_add"),
        &[
            "Status cart_add(Cart *cart, Item *item)",
            "item->next = cart->head;",
            "STATUS_FULL",
            "g_total",
        ],
    );
    // The arguments come from the format string.
    assert_contains(
        &code(&engine, "print_item"),
        &["item->name, item->price, item->count)"],
    );
    assert_contains(
        &code(&engine, "main"),
        &["cart_visit(&g_cart, print_item, &", "puts(g_banner)"],
    );
    let types = engine.types().unwrap();
    assert_contains(
        &types.types["Item"].definition(),
        &["char name[32];", "Item *next;"],
    );
    let line = engine.source_location(item_new.address).unwrap();
    assert!(line.file.ends_with("shop.c"));
    assert_eq!(line.line, 14);
}

#[test]
fn pdb_gives_names_and_types() {
    let engine = load("scene.exe");
    assert!(
        engine
            .binary_info()
            .unwrap()
            .debug_info
            .as_ref()
            .unwrap()
            .starts_with("PDB")
    );
    assert_contains(
        &code(&engine, "find_nearest"),
        &[
            "int find_nearest(Entity *list, float limit, Entity **result)",
            "length_squared(&list->position)",
            "list = list->next;",
        ],
    );
    assert_contains(
        &code(&engine, "dispatch"),
        &["COLOR_BLUE", "entity->payload.number = event", "g_handler"],
    );
    // A literal from read-only data.
    assert_contains(
        &code(&engine, "entry"),
        &["find_nearest(g_entities, 10.0, &"],
    );
}

#[test]
fn stripped_programs_keep_what_can_be_known() {
    for name in ["shop-stripped.exe", "shop-stripped-arm64.elf"] {
        let engine = load(name);
        let info = engine.binary_info().unwrap();
        assert!(info.is_stripped && info.debug_info.is_none(), "{name}");
        let main = function(&engine, "main");
        assert_eq!(
            main.signature.as_deref(),
            Some("int main(int argc, char **argv)"),
            "{name}"
        );
        let calloc = function(&engine, "calloc");
        assert_eq!(calloc.origin, FunctionOrigin::ImportStub, "{name}");
        assert_eq!(
            calloc.signature.as_deref(),
            Some("void *calloc(size_t count, size_t size)")
        );
        let functions = engine.functions().unwrap();
        assert!(
            functions
                .iter()
                .any(|f| f.hint.as_deref() == Some("\"out of memory\"")),
            "{name}"
        );
        assert_contains(
            &engine.decompile(main.address).unwrap(),
            &["printf(\"total %d (%d)\\n\", "],
        );

        let strings = engine.strings().unwrap();
        let text = strings
            .iter()
            .find(|s| s.text.starts_with("out of memory"))
            .unwrap();
        let xrefs = engine.xrefs().unwrap();
        assert!(
            xrefs
                .to(text.address)
                .iter()
                .any(|x| x.kind == XrefKind::Address),
            "{name}"
        );
        assert!(
            !engine
                .call_graph()
                .unwrap()
                .callees_of(main.address)
                .is_empty(),
            "{name}"
        );
    }
}

#[test]
fn edits_show_up_in_the_code() {
    let engine = load("shop-stripped.exe");
    let main = function(&engine, "main").address;
    let called = |hint: &str| {
        let functions = engine.functions().unwrap();
        functions
            .into_iter()
            .find(|f| f.hint.as_deref() == Some(hint))
            .unwrap()
            .address
    };
    let item_new = called("\"out of memory\"");
    let before = engine.decompile_function(item_new).unwrap();
    let local = before
        .locals
        .iter()
        .find(|l| !l.is_param)
        .expect("a local")
        .original
        .clone();

    let mut edits = ProjectAnnotations::default();
    let header = "struct Item { char name[32]; int price; unsigned count; struct Item *next; };";
    edits.headers.insert("shop".into(), header.into());
    edits.renames.insert(item_new, "make_item".into());
    edits.signatures.insert(
        item_new,
        "struct Item *make_item(const char *name, int price)".into(),
    );
    edits
        .locals
        .entry(item_new)
        .or_default()
        .insert(local.clone(), "fresh".into());
    edits
        .types
        .entry(item_new)
        .or_default()
        .push(RecoveredType {
            slot: local,
            type_str: "struct Item *".into(),
        });
    assert_eq!(
        engine.apply_annotations(&edits).unwrap(),
        Vec::<String>::new()
    );
    let text = engine.decompile(item_new).unwrap();
    assert_contains(
        &text,
        &[
            "Item *make_item(char *name, int price)",
            "Item *fresh;",
            "fresh->price = price;",
        ],
    );
    assert_contains(&engine.decompile(main).unwrap(), &["make_item("]);

    // Mistakes are reported and leave the rest alone.
    edits.signatures.insert(main, "int main(".into());
    assert_eq!(engine.apply_annotations(&edits).unwrap().len(), 1);

    // Without annotations everything is as it was.
    engine
        .apply_annotations(&ProjectAnnotations::default())
        .unwrap();
    assert_eq!(
        engine.decompile_function(item_new).unwrap().text(),
        before.text()
    );
}

#[test]
fn renames_functions_from_debug_info() {
    let engine = load("shop.elf");
    let main = function(&engine, "main").address;
    engine.decompile_function(main).unwrap();
    let mut edits = ProjectAnnotations::default();
    edits.renames.insert(main, "run_shop".into());
    engine.apply_annotations(&edits).unwrap();
    let text = engine.decompile(main).unwrap();
    assert_contains(&text, &["int run_shop(int argc, char **argv)"]);
    engine
        .apply_annotations(&ProjectAnnotations::default())
        .unwrap();
    let text = engine.decompile(main).unwrap();
    assert_contains(&text, &["int main(int argc, char **argv)"]);
}

/// The same stripped program on every processor: `main`, imports and strings are all found again.
#[test]
fn other_processors_read_the_same() {
    use ArchKind::*;
    for (name, arch, pointer_size, big_endian) in [
        ("x86", X86, 4, false),
        ("arm", Arm, 4, false),
        ("mips", Mips, 4, true),
        ("powerpc", PowerPc, 4, true),
        ("powerpc64", PowerPc64, 8, false),
        ("riscv64", Riscv64, 8, false),
        ("loongarch64", LoongArch64, 8, false),
    ] {
        let engine = load(&format!("shop-{name}.elf"));
        let info = engine.binary_info().unwrap();
        assert_eq!(info.arch, arch);
        assert_eq!(info.pointer_size, pointer_size, "{name}");
        assert_eq!(info.big_endian, big_endian, "{name}");
        let main = code(&engine, "main");
        println!("{name}: {main}");
        assert_contains(
            &main,
            &[
                "int main(int argc, char **argv)",
                "printf(\"total %d (%d)\\n\"",
                "strtol(",
            ],
        );
        let others = engine.functions().unwrap();
        let text: Vec<String> = others
            .iter()
            .filter(|f| f.is_auto_named() && f.size_hint.is_some_and(|size| size > 24))
            .filter_map(|f| engine.decompile(f.address).ok())
            .collect();
        let text = text.join("\n");
        assert_contains(
            &text,
            &[
                "calloc(1, ",
                "\"out of memory\\n\"",
                "exit(1);",
                "\"%s: %d x%u\\n\"",
            ],
        );
        assert!(!text.contains("halt_baddata"), "{name}");
    }
}

#[test]
fn static_libraries_open_as_one_program() {
    for (name, arch) in [
        ("linux-x64", ArchKind::X86_64),
        ("macos-arm64", ArchKind::Aarch64),
        ("windows-arm64", ArchKind::Aarch64),
        ("linux-mips", ArchKind::Mips),
    ] {
        let engine = load(&format!("libstack-{name}.a"));
        let info = engine.binary_info().unwrap();
        assert_eq!((info.format, info.arch), (BinaryFormat::Archive, arch));
        let print = function(&engine, "stack_print");
        assert_eq!(print.library.as_deref(), Some("stack-print.o"), "{name}");
        let print = engine.decompile(print.address).unwrap();
        println!("{name}: {print}");
        // Text, functions of the C library and a variable of the other member.
        assert_contains(
            &print,
            &[
                "strlen(",
                "printf(\"%s: %d values, %s (%zu)\\n\"",
                "printf(\"  %d\\n\"",
                "stack_errors",
                "puts(\"there were errors\")",
            ],
        );
        if name != "windows-arm64" {
            assert_contains(&print, &["void stack_print(Stack *", "->next"]);
        }
        let push = code(&engine, "stack_push");
        assert_contains(&push, &["malloc(", "stack_errors"]);
        assert!(
            engine
                .exports()
                .unwrap()
                .iter()
                .any(|e| e.name == "stack_pop")
        );
    }
}

#[test]
fn files_without_a_header_need_a_processor() {
    let path = std::env::temp_dir().join(format!("mirage-raw-{}.bin", std::process::id()));
    std::fs::write(&path, [0xb8, 0x2a, 0, 0, 0, 0xc3]).unwrap();
    let mut engine = GhidraEngine::new();
    let unknown = engine.load_binary(&path);
    let options = LoadOptions {
        processor: Some("x86:LE:32:default:gcc".into()),
        base: 0x8000,
        ..LoadOptions::default()
    };
    let loaded = engine.load_with(&path, &options);
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(unknown, Err(CoreError::UnknownFormat { .. })));
    loaded.unwrap();
    assert_contains(&engine.decompile(0x8000).unwrap(), &["return 0x2a;"]);
}

#[test]
fn signatures_name_the_library_inside_a_stripped_program() {
    let folder = std::env::temp_dir().join(format!("mirage-signatures-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (text, count) = load("libstack-linux-x64.a").make_signatures().unwrap();
    assert_eq!(count, 3);
    std::fs::write(folder.join("stack.sig"), text).unwrap();

    assert!(
        !load("uses-stack.elf")
            .functions()
            .unwrap()
            .iter()
            .any(|f| f.name == "stack_push")
    );
    let mut engine = GhidraEngine::new();
    engine.use_signatures(&folder);
    let loaded = engine.load_binary(&fixture("uses-stack.elf"));
    std::fs::remove_dir_all(&folder).unwrap();
    loaded.unwrap();
    for name in ["stack_push", "stack_pop", "stack_print"] {
        let found = function(&engine, name);
        assert_eq!(found.origin, FunctionOrigin::Library);
        assert_eq!(found.library.as_deref(), Some("libstack-linux-x64.a"));
    }
    assert_contains(&code(&engine, "main"), &["stack_push(", "stack_print("]);
    assert!(load("shop.elf").make_signatures().is_err());
}

#[test]
fn patches_change_the_code_and_the_saved_file() {
    let path = std::env::temp_dir().join(format!("mirage-patch-{}.bin", std::process::id()));
    std::fs::write(&path, [0xb8, 0x2a, 0, 0, 0, 0xc3]).unwrap();
    let mut engine = GhidraEngine::new();
    let options = LoadOptions {
        processor: Some("x86:LE:64:default:gcc".into()),
        base: 0x1000,
        ..LoadOptions::default()
    };
    engine.load_with(&path, &options).unwrap();
    assert!(engine.decompile(0x1000).unwrap().contains("0x2a"));

    // The later of two patches counts where they overlap.
    let mut annotations = ProjectAnnotations {
        patches: vec![(0x1001, vec![7, 1]), (0x1002, vec![0])],
        ..ProjectAnnotations::default()
    };
    assert!(engine.apply_annotations(&annotations).unwrap().is_empty());
    let code = engine.decompile(0x1000).unwrap();
    assert!(code.contains("return 7;"), "{code}");
    assert_eq!(engine.read_bytes(0x1000, 3).unwrap(), [0xb8, 7, 0]);
    let mov = &engine.disassemble(0x1000, 1).unwrap()[0];
    assert_eq!(mov.bytes, [0xb8, 7, 0, 0, 0]);
    assert_eq!(engine.patched_file().unwrap(), [0xb8, 7, 0, 0, 0, 0xc3]);
    let pattern = Pattern::parse("b8 ?? 00").unwrap();
    assert_eq!(engine.find_bytes(&pattern, 10).unwrap(), [0x1000]);

    annotations.patches = vec![(0x1005, vec![0x90, 0xc3])];
    let problems = engine.apply_annotations(&annotations).unwrap();
    assert_eq!(problems, ["0x1006 is not in the file"]);
    engine
        .apply_annotations(&ProjectAnnotations::default())
        .unwrap();
    assert!(engine.decompile(0x1000).unwrap().contains("0x2a"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn code_ends_with_a_call_that_ends_the_function() {
    let engine = load("shop-stripped.exe");
    let code = engine.decompile(0x1_4000_1930).unwrap();
    // The function after it starts with a check of this variable.
    assert_contains(&code, &["has no image-section"]);
    assert!(!code.contains("data_1400070d0"), "{code}");
}

fn settled(name: &str) -> GhidraEngine {
    let engine = load(name);
    let progress = engine.settle(Duration::from_secs(60)).unwrap();
    assert!(progress.is_done(), "{name}");
    engine
}

/// Code of the function that calls another one.
fn caller_of(engine: &GhidraEngine, callee: &str) -> String {
    let functions = engine.functions().unwrap();
    let codes = functions
        .iter()
        .filter(|f| f.is_auto_named())
        .map(|f| engine.decompile(f.address).unwrap());
    let found = codes.into_iter().find(|code| code.contains(callee));
    found.unwrap_or_else(|| panic!("nothing calls {callee}"))
}

#[test]
fn structures_are_found_in_stripped_programs() {
    for (name, size) in [
        ("words-arm64.elf", 0x88),
        ("words-arm.elf", 0x44),
        ("words.exe", 0x88),
    ] {
        let engine = settled(name);
        let types = engine.types().unwrap();
        let node = types.types.values().find(|def| match &def.kind {
            TypeKind::Struct { fields, .. } => {
                fields.iter().any(|f| f.name == "next") && fields.len() == 3
            }
            _ => false,
        });
        let node = node.unwrap_or_else(|| panic!("{name}: no list in {:#?}", types.types));
        assert_contains(
            &node.definition(),
            &[
                "char *field_0;",
                "int field_",
                &format!("{} *next;", node.name),
            ],
        );
        if name.ends_with(".elf") {
            let table = types.types.values().find(|def| {
                def.definition()
                    .contains(&format!("{} *field_0[16];", node.name))
            });
            let kind = table.map(|table| &table.kind);
            assert!(
                matches!(kind, Some(TypeKind::Struct { size: found, .. }) if *found == size),
                "{name}: {kind:?}"
            );
        }
        let put = caller_of(&engine, "strdup(");
        assert_contains(
            &put,
            &["copy = ", "strdup(text);", "->next = ", "->field_0 = copy;"],
        );
    }
}

#[test]
fn names_survive_what_is_learned_later() {
    let engine = load("words-arm64.elf");
    let functions = engine.functions().unwrap();
    let find = functions.iter().find(|f| f.is_auto_named()).unwrap();
    let before = engine.decompile_function(find.address).unwrap();
    let result = before.locals.iter().rfind(|l| !l.is_param);
    let mut edits = ProjectAnnotations::default();
    let names = edits.locals.entry(find.address).or_default();
    names.insert(result.unwrap().original.clone(), "wanted".into());
    engine.apply_annotations(&edits).unwrap();
    engine.settle(Duration::from_secs(60)).unwrap();
    assert_contains(
        &engine.decompile(find.address).unwrap(),
        &["*wanted;", "wanted = wanted->next;", "return wanted;"],
    );
}

#[test]
fn virtual_functions_are_called_by_name() {
    let engine = settled("figures.o");
    assert_contains(
        &code(&engine, "Canvas::total"),
        &[
            "double Canvas::total(Canvas *this)",
            "->vtable->area)(",
            "return",
        ],
    );
    let canvas = engine.types().unwrap().types["Canvas"].definition();
    assert_contains(&canvas, &["int field_40;", "double field_48;"]);
}

/// Prototypes, constants, structures, callbacks and COM, on both architectures.
#[test]
fn windows_programs_read_like_their_source() {
    for name in ["desk64.exe", "desk32.exe"] {
        let engine = settled(name);
        let save = caller_of(&engine, "WriteFile(");
        assert_contains(
            &save,
            &[
                "WIN32_ERROR sub_",
                "LPWSTR lpFileName",
                "GENERIC_READ|GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_ALWAYS",
                "hFile == INVALID_HANDLE_VALUE",
                "return ERROR_WRITE_FAULT;",
            ],
        );
        let window = caller_of(&engine, "BeginPaint(");
        assert_contains(
            &window,
            &[
                "LRESULT sub_",
                "(HWND hWnd, WINDOW_MESSAGE ",
                "WPARAM wParam, LPARAM lParam)",
                "== WM_PAINT",
                "== WM_CREATE",
                "PAINTSTRUCT ps;",
                "GetClientRect(hWnd, &rect);",
            ],
        );
        let worker = caller_of(&engine, "FindFirstFileW(");
        assert_contains(
            &worker,
            &[
                "uint32_t sub_",
                " *lpThreadParameter)",
                "WIN32_FIND_DATAW findData",
            ],
        );
        let link = caller_of(&engine, "CoCreateInstance(");
        assert_contains(
            &link,
            &[
                "&CLSID_ShellLink, NULL, CLSCTX_INPROC_SERVER, &IID_IShellLinkW, &shellLink)",
                "if (SUCCEEDED(",
                "(*shellLink->lpVtbl->SetPath)(shellLink, param_1);",
                "(*shellLink->lpVtbl->QueryInterface)(shellLink, &IID_IPersistFile, &persistFile)",
                "(*persistFile->lpVtbl->Save)(persistFile, param_2, 1);",
                "(*shellLink->lpVtbl->Release)(shellLink);",
            ],
        );
        let functions = engine.functions().unwrap();
        let main = functions.iter().find(|f| f.name == "wWinMain").unwrap();
        let main = engine.decompile(main.address).unwrap();
        assert_contains(
            &main,
            &[
                "int wWinMain(HINSTANCE hInstance, HINSTANCE hPrevInstance, LPWSTR lpCmdLine, SHOW_WINDOW_CMD nShowCmd)",
                "NULL, NULL, hInstance, NULL);",
                "ShowWindow(",
                ", nShowCmd);",
                "wndClass.style = CS_HREDRAW|CS_VREDRAW;",
                "wndClass.lpfnWndProc = sub_",
                "GetMessageW(&msg, NULL, 0, 0)",
            ],
        );
    }
}

#[test]
fn types_of_the_platform_can_be_used_in_edits() {
    let engine = settled("desk64.exe");
    let functions = engine.functions().unwrap();
    let is_worker = |f: &&FunctionInfo| {
        let code = engine.decompile(f.address).unwrap_or_default();
        code.contains("FindFirstFileW(") && !f.name.contains("FindFirst")
    };
    let worker = functions.iter().find(is_worker).unwrap();
    let mut annotations = ProjectAnnotations::default();
    let sig = "DWORD worker(SERVICE_STATUS_PROCESS *status);".to_string();
    annotations.signatures.insert(worker.address, sig);
    let problems = engine.apply_annotations(&annotations).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let code = engine.decompile(worker.address).unwrap();
    assert_contains(
        &code,
        &[
            "(SERVICE_STATUS_PROCESS *status)",
            "status->dwControlsAccepted",
        ],
    );
}

/// Messages, classes, literals and blocks, in programs without symbols.
#[test]
fn objective_c_programs_read_like_their_source() {
    for name in ["notes-arm64", "notes-x86_64"] {
        let engine = settled(name);
        let functions = engine.functions().unwrap();
        let code_of = |name: &str| {
            let function = functions.iter().find(|f| f.name == name);
            engine.decompile(function.unwrap().address).unwrap()
        };
        assert_contains(
            &code_of("-[Note addLine:]"),
            &[
                "(Note *self, SEL _cmd, ",
                "[line length]",
                "self->_count = self->_count + 1;",
                "lines = [self lines];",
                "[lines addObject:uppercaseString];",
            ],
        );
        assert_contains(
            &code_of("-[Note speak]"),
            &[
                "NSString *-[Note speak](Note *self",
                "[NSString stringWithFormat:@\"%@: %d\", title, self->_count]",
            ],
        );
        assert_contains(
            &code_of("-[Note save:error:]"),
            &[
                "BOOL -[Note save:error:]",
                "NSError **error)",
                "[lines componentsJoinedByString:@\"\\n\"]",
                "atomically:YES encoding:NSUTF8StringEncoding error:error]",
            ],
        );
        let main = code_of("main");
        assert_contains(
            &main,
            &[
                " = [Note noteWithTitle:@\"Groceries\"];",
                "NSLog(@\"failed: %@\", string);",
                " setFrame:rect];",
                "Block_layout block;",
            ],
        );
        // Counting references and keeping the stack is not part of the program.
        for noise in [
            "objc_retain",
            "objc_release",
            "func_0x",
            "extraout",
            "unaff_",
        ] {
            assert!(!main.contains(noise), "{noise} in {main}");
        }
        let list = caller_of(&engine, "arrayWithObjects:");
        assert_contains(&list, &["id sub_", ":@\"one\", ", ", @\"three\", nil];"]);
        let name = caller_of(&engine, "CFGetTypeID(");
        assert_contains(&name, &["CFTypeRef cf;", "CFDictionaryGetValue("]);
    }
    let engine = settled("notes-arm64");
    let list = caller_of(&engine, "arrayWithObjects:");
    assert_contains(&list, &["@\"one\", @2, @\"three\", nil"]);
    assert!(engine.types().unwrap().types.contains_key("Note"));
}
