//! What the engine recovers from the small programs in `fixtures`.

use std::path::{Path, PathBuf};

use mirage_core::{
    AnalysisEngine, FunctionInfo, FunctionOrigin, ProjectAnnotations, RecoveredType, XrefKind,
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
        &["COLOR_BLUE", "payload).number = event", "g_handler"],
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
