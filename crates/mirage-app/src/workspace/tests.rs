//! Drives the whole window with the real engine: opens a small program, visits every view and edits.

use std::path::PathBuf;

use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px, size};
use mirage_core::{EditKind, EditSource, NewEdit, ProjectDb};

use super::*;

const MAIN: Address = 0x1001870;

/// A window with a copy of `shop.elf` open.
fn open(
    cx: &mut TestAppContext,
    name: &str,
) -> (gpui::Entity<Workspace>, PathBuf, VisualTestContext) {
    let dir = crate::paths::data_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("shop.elf");
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mirage-ghidra/tests/fixtures/shop.elf"
    );
    std::fs::copy(fixture, &program).unwrap();
    let worker = WorkerHandle::spawn(Box::new(mirage_ghidra::GhidraEngine::new()));
    let path = program.clone();
    let (view, window) = cx.add_window_view(|window, cx| {
        let mut this = Workspace::new(worker, Some(path), None, window, cx);
        this.settings = Settings {
            vim: false,
            ..Settings::default()
        };
        crate::command::set_vim(false);
        this
    });
    let window = window.clone();
    window.simulate_resize(size(px(1360.), px(860.)));
    window.run_until_parked();
    (view, program, window)
}

fn code(view: &gpui::Entity<Workspace>, window: &mut VisualTestContext) -> String {
    view.read_with(window, |this, _| {
        this.open.as_ref().unwrap().function.code.text()
    })
}

#[gpui::test]
fn opens_the_main_function(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "opens");
    view.read_with(&window, |this, _| {
        assert_eq!(this.address, MAIN);
        assert_eq!(this.view, View::Code);
        assert!(
            this.recents
                .items
                .iter()
                .any(|r| r.path.ends_with("opens/shop.elf"))
        );
    });
    assert!(code(&view, &mut window).contains("item_new(text, "));
}

#[gpui::test]
fn every_view_survives_keys_and_clicks(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "views");
    let keys =
        "down down pagedown end up home left right enter escape x escape tab space space escape";
    for shown in View::ALL {
        view.update(&mut window, |this, cx| this.show(shown, cx));
        window.run_until_parked();
        window.simulate_keystrokes(keys);
        view.update(&mut window, |this, cx| {
            this.dialog = None;
            this.show(shown, cx);
        });
        // Nothing in this area opens a file dialog.
        for y in (150..840).step_by(46) {
            for x in (20..1350).step_by(133) {
                window.simulate_click(point(px(x as f32), px(y as f32)), Modifiers::none());
            }
        }
        window.run_until_parked();
        view.read_with(&window, |this, _| assert!(this.project.is_some()));
    }
    for (width, height) in [(860., 560.), (2400., 1400.)] {
        window.simulate_resize(size(px(width), px(height)));
        window.run_until_parked();
    }
}

#[gpui::test]
fn every_dialog_opens_and_closes(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "dialogs");
    for keys in [
        "g",
        "n",
        "y",
        ";",
        "a",
        "x",
        "?",
        "f1",
        "secondary-,",
        "insert",
    ] {
        window.simulate_keystrokes(keys);
        view.read_with(&window, |this, _| assert!(this.dialog.is_some(), "{keys}"));
        window.simulate_keystrokes("down up left right");
        window.simulate_keystrokes("escape");
        view.read_with(&window, |this, _| assert!(this.dialog.is_none(), "{keys}"));
    }
    window.simulate_keystrokes("secondary-k");
    window.simulate_input("cart_a");
    view.read_with(&window, |this, _| assert!(this.palette.is_some()));
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    view.read_with(&window, |this, _| assert_eq!(this.address, 0x10017e0));
    window.simulate_keystrokes("escape");
    window.run_until_parked();
    view.read_with(&window, |this, _| assert_eq!(this.address, MAIN));
}

#[gpui::test]
fn names_and_types_can_be_changed_and_undone(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "edits");
    window.simulate_keystrokes("n");
    window.simulate_input("run_shop");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert!(code(&view, &mut window).contains("int run_shop(int argc, char **argv)"));

    // A mistake keeps the dialog open.
    window.simulate_keystrokes("y");
    window.simulate_input("nonsense!");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    view.read_with(&window, |this, _| {
        assert!(matches!(
            &this.dialog,
            Some(Dialog::Prompt {
                problem: Some(_),
                ..
            })
        ));
    });
    window.simulate_keystrokes("escape y");
    window.simulate_input("long run_shop(int count, char **words)");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    let text = code(&view, &mut window);
    assert!(text.contains("run_shop(int count, char **words)"), "{text}");

    window.simulate_keystrokes("secondary-z secondary-z");
    window.run_until_parked();
    let text = code(&view, &mut window);
    assert!(text.contains("int main(int argc, char **argv)"), "{text}");
}

#[gpui::test]
fn proposals_wait_until_they_are_accepted(cx: &mut TestAppContext) {
    let (view, program, mut window) = open(cx, "proposals");
    let (path, hash) = view.read_with(&window, |this, _| {
        let program = &this.project.as_ref().unwrap().program;
        (program.db_path.clone(), program.info.binary_hash.clone())
    });
    assert_eq!(path.parent(), program.parent());
    let mut db = ProjectDb::open(&path).unwrap();
    for (kind, slot, value) in [
        (EditKind::Rename, "", "start_shop"),
        (EditKind::Comment, "", "Adds every argument to the cart."),
        (EditKind::LocalRename, "text", "word"),
    ] {
        db.propose_edit(NewEdit {
            binary_hash: hash.clone(),
            address: MAIN,
            kind,
            slot: slot.into(),
            source: EditSource::Agent,
            new_value: value.into(),
            rationale: None,
            confidence: None,
        })
        .unwrap();
    }
    window.executor().advance_clock(Duration::from_secs(5));
    window.run_until_parked();
    view.read_with(&window, |this, _| {
        assert_eq!(
            this.project.as_ref().unwrap().program.edits.proposals.len(),
            3
        );
        assert_eq!(this.side, Side::Proposals);
    });
    assert!(code(&view, &mut window).contains("main("));
    view.update(&mut window, |this, cx| this.accept_all(cx));
    window.run_until_parked();
    let text = code(&view, &mut window);
    assert!(
        text.contains("start_shop(") && text.contains("char *word;"),
        "{text}"
    );
    view.read_with(&window, |this, _| {
        assert!(
            this.project
                .as_ref()
                .unwrap()
                .program
                .edits
                .proposals
                .is_empty()
        );
    });
}

#[gpui::test]
fn the_sample_opens_and_becomes_a_project(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "sample");
    view.update(&mut window, |this, cx| {
        this.close_program();
        cx.notify();
    });
    window.run_until_parked();
    view.update(&mut window, |this, cx| this.open_sample(cx));
    window.run_until_parked();
    view.read_with(&window, |this, _| {
        let path = &this.project.as_ref().unwrap().program.info.path;
        assert!(std::path::Path::new(path).ends_with("Examples/shop.elf"));
        assert!(this.recents.items[0].path.ends_with("Examples/shop.elf"));
    });
}
