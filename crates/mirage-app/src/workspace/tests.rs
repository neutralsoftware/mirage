//! Drives the whole window with the real engine: opens a small program, visits every view and edits.

use std::path::{Path, PathBuf};

use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px, size};
use mirage_core::{EditKind, EditSource, NewEdit, ProjectDb};
use mirage_debug::Reason;

use super::*;

const MAIN: Address = 0x1001870;

fn fixture(name: &str) -> PathBuf {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mirage-ghidra/tests/fixtures"
    );
    PathBuf::from(folder).join(name)
}

/// A window with a copy of `shop.elf` open.
pub fn open(
    cx: &mut TestAppContext,
    name: &str,
) -> (gpui::Entity<Workspace>, PathBuf, VisualTestContext) {
    open_copy(cx, name, &fixture("shop.elf"))
}

fn open_copy(
    cx: &mut TestAppContext,
    name: &str,
    file: &Path,
) -> (gpui::Entity<Workspace>, PathBuf, VisualTestContext) {
    let dir = crate::paths::data_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join(file.file_name().unwrap());
    std::fs::copy(file, &program).unwrap();
    let mut engine: Box<dyn mirage_core::AnalysisEngine> =
        Box::new(mirage_ghidra::GhidraEngine::new());
    engine.use_signatures(&crate::paths::signatures());
    let worker = WorkerHandle::spawn(engine);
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
    for keys in ["g", "n", "y", ";", "x", "?", "f1", "secondary-,", "insert"] {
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

#[gpui::test]
fn raw_bytes_ask_for_a_processor_once(cx: &mut TestAppContext) {
    let (view, program, mut window) = open(cx, "raw");
    let dump = program.with_file_name("dump.bin");
    // int f(int a) { return a + 1; }
    std::fs::write(&dump, b"\x55\x48\x89\xe5\x8d\x47\x01\x5d\xc3").unwrap();
    view.update(&mut window, |this, cx| this.open_program(dump.clone(), cx));
    window.run_until_parked();
    view.read_with(&window, |this, _| {
        assert!(matches!(this.dialog, Some(Dialog::Processor(_))));
    });
    window.simulate_keystrokes("x 8 6 space 6 4 tab secondary-a 0 x 4 0 0 0 enter");
    window.run_until_parked();
    let is_read = |this: &Workspace| {
        let info = &this.project.as_ref().unwrap().program.info;
        assert!(this.dialog.is_none());
        assert!(info.language_id.starts_with("x86:LE:64"));
        assert_eq!(info.sections[0].address, 0x4000);
        assert!(
            this.open
                .as_ref()
                .unwrap()
                .function
                .code
                .text()
                .contains("+ 1")
        );
    };
    view.read_with(&window, |this, _| is_read(this));
    // The answer is part of the project.
    view.update(&mut window, |this, cx| {
        this.close_program();
        this.open_program(dump, cx);
    });
    window.run_until_parked();
    view.read_with(&window, |this, _| is_read(this));
}

#[gpui::test]
fn libraries_name_the_functions_they_left_in_programs(cx: &mut TestAppContext) {
    let (view, program, mut window) = open(cx, "library");
    let folder = program.parent().unwrap();
    for (from, to) in [
        ("libstack-linux-x64.a", "libstack.a"),
        ("uses-stack.elf", "app"),
    ] {
        std::fs::copy(fixture(from), folder.join(to)).unwrap();
    }
    let mut show = |file: &str| {
        view.update(&mut window, |this, cx| {
            this.open_program(folder.join(file), cx)
        });
        window.run_until_parked();
        view.read_with(&window, |this, _| {
            let functions = &this.project.as_ref().unwrap().program.functions;
            let of_library =
                |f: &&mirage_core::FunctionInfo| f.origin == mirage_core::FunctionOrigin::Library;
            functions.iter().filter(of_library).count()
        })
    };
    assert_eq!(show("app"), 0);
    show("libstack.a");
    view.update(&mut window, |this, cx| {
        this.show(View::Overview, cx);
        this.run(Command::SaveSignatures, cx);
    });
    window.run_until_parked();
    let mut show = |file: &str| {
        view.update(&mut window, |this, cx| {
            this.open_program(folder.join(file), cx)
        });
        window.run_until_parked();
        view.read_with(&window, |this, _| {
            let functions = &this.project.as_ref().unwrap().program.functions;
            functions.iter().any(|f| f.name == "stack_push")
        })
    };
    assert!(show("app"));
}

#[gpui::test]
fn questions_are_typed_next_to_the_code(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "chat");
    window.simulate_keystrokes("a n ; g");
    view.read_with(&window, |this, _| {
        assert_eq!(this.side, Side::Chat);
        assert_eq!(this.chat.input.text(), "n;g");
        assert!(this.dialog.is_none());
    });
    window.simulate_keystrokes("shift-enter x enter");
    view.read_with(&window, |this, _| assert!(this.chat.input.is_empty()));
    window.simulate_keystrokes("escape g");
    view.read_with(&window, |this, _| {
        assert!(matches!(this.dialog, Some(Dialog::Prompt { .. })));
    });
    window.simulate_keystrokes("escape secondary-j n");
    window.run_until_parked();
}

#[gpui::test]
fn bytes_are_found_and_changed(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "patches");
    let window = &mut window;
    let original = code(&view, window);
    let (first, size) = view.update(window, |this, cx| {
        this.show(View::Code, cx);
        let row = &this.open.as_ref().unwrap().rows[0];
        (row.address, row.size)
    });
    let bytes = |view: &gpui::Entity<Workspace>, window: &mut VisualTestContext| {
        view.read_with(window, |this, _| {
            this.open.as_ref().unwrap().rows[0].bytes.clone()
        })
    };
    let before = bytes(&view, window);

    // The selected instruction does nothing any more, until that is taken back.
    view.update(window, |this, cx| {
        this.address = first;
        this.run(Command::EraseInstruction, cx);
    });
    window.run_until_parked();
    assert_eq!(bytes(&view, window), "90");
    view.read_with(window, |this, _| {
        let edits = &this.project.as_ref().unwrap().program.edits;
        assert_eq!(edits.annotations.patches[0].1.len() as u64, size);
        assert!(this.can(Command::SavePatched));
    });
    window.simulate_keystrokes("secondary-z");
    window.run_until_parked();
    assert_eq!(bytes(&view, window), before);
    assert_eq!(code(&view, window), original);

    // The same by hand, and back with nothing.
    window.simulate_keystrokes("e");
    window.run_until_parked();
    window.simulate_input("nonsense");
    window.simulate_keystrokes("enter");
    view.read_with(window, |this, _| assert!(this.dialog.is_some()));
    window.simulate_keystrokes("secondary-a");
    window.simulate_input("cc");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(bytes(&view, window), "cc");
    window.simulate_keystrokes("e");
    window.run_until_parked();
    window.simulate_keystrokes("backspace enter");
    window.run_until_parked();
    assert_eq!(bytes(&view, window), before);

    window.simulate_keystrokes("alt-b");
    window.simulate_input("ff ff ??");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    view.read_with(window, |this, _| {
        assert!(matches!(&this.dialog, Some(Dialog::Found { rows, .. }) if rows.len() > 1));
    });
    window.simulate_keystrokes("down enter");
    window.run_until_parked();
    view.read_with(window, |this, _| assert!(this.dialog.is_none()));
}

/// An emulated board that is stopped when it goes out of scope.
struct Board(std::process::Child);

impl Drop for Board {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Lets the debugger work in real time until something has happened.
fn wait_until(
    view: &gpui::Entity<Workspace>,
    window: &mut VisualTestContext,
    is_done: impl Fn(&Workspace) -> bool,
) {
    for _ in 0..2000 {
        window.executor().advance_clock(Duration::from_millis(20));
        window.run_until_parked();
        if view.read_with(window, |this, _| is_done(this)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("nothing happens");
}

#[gpui::test]
fn debugs_an_emulated_board(cx: &mut TestAppContext) {
    // The listener has to be gone before the emulator wants the port.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../mirage-debug/tests/fixtures/count-arm64.elf");
    let board = std::process::Command::new("qemu-system-aarch64")
        .args(["-M", "virt", "-cpu", "cortex-a57", "-S", "-display", "none"])
        .args(["-monitor", "none", "-serial", "none"])
        .args(["-gdb", &format!("tcp:127.0.0.1:{port}")])
        .arg("-kernel")
        .arg(&file)
        .stdin(std::process::Stdio::null())
        .spawn();
    let Ok(board) = board else {
        eprintln!("QEMU is not installed");
        return;
    };
    let _board = Board(board);
    let (view, _, mut window) = open_copy(cx, "debug", &file);
    let window = &mut window;
    let at = |name: &str, window: &mut VisualTestContext| {
        view.read_with(window, |this, _| {
            this.project.as_ref().unwrap().find(name).unwrap()
        })
    };
    let (count, factorial) = (at("count", window), at("factorial", window));

    // This computer cannot run it, so running it asks for a server.
    window.simulate_keystrokes("f5");
    window.simulate_input(&format!("localhost:{port}"));
    window.simulate_keystrokes("enter");
    wait_until(&view, window, |this| this.debug.current().is_some());

    view.update(window, |this, cx| {
        this.go_to(count, cx);
        this.pane = Pane::Listing;
        this.address = count;
    });
    window.simulate_keystrokes("b f5");
    wait_until(&view, window, |this| this.debug.current() == Some(count));
    view.read_with(window, |this, _| {
        assert_eq!(this.side, Side::Debug);
        assert_eq!(this.address, count);
        assert_eq!(this.debug.stop.as_ref().unwrap().reason, Reason::Breakpoint);
    });
    // Into the call of `factorial`.
    for _ in 0..30 {
        let before = view.read_with(window, |this, _| this.debug.current().unwrap());
        window.simulate_keystrokes("f11");
        wait_until(&view, window, |this| {
            this.debug.current().is_some_and(|now| now != before)
        });
        if view.read_with(window, |this, _| this.debug.current()) == Some(factorial) {
            break;
        }
    }
    wait_until(&view, window, |this| {
        this.open.as_ref().unwrap().function.address == factorial
    });
    // Memory outside of the file, every row of the panel, and the end.
    for y in (100..840).step_by(18) {
        window.simulate_click(point(px(1200.), px(y as f32)), Modifiers::none());
        window.run_until_parked();
    }
    view.update(window, |this, cx| {
        this.dialog = None;
        let sp = this.debug.stop.as_ref().unwrap().sp;
        this.go_to_memory(sp, cx);
    });
    window.run_until_parked();
    view.read_with(window, |this, _| assert_eq!(this.view, View::Hex));
    window.simulate_keystrokes("shift-f5");
    wait_until(&view, window, |this| !this.debug.is_active());
}

#[gpui::test]
fn many_things_are_looked_for_at_once(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "find");
    let window = &mut window;
    window.simulate_keystrokes("secondary-shift-f");
    window.simulate_input("main");
    window.simulate_keystrokes("shift-enter");
    window.simulate_input("printf");
    window.simulate_keystrokes("shift-enter");
    window.simulate_input("nowhere");
    view.read_with(window, |this, _| {
        assert_eq!((this.view, this.pane), (View::Find, Pane::Find));
        assert_eq!(this.find.input.text(), "main\nprintf\nnowhere");
    });
    window.simulate_keystrokes("enter");
    for _ in 0..200 {
        window.executor().advance_clock(Duration::from_millis(100));
        window.run_until_parked();
        if view.read_with(window, |this, _| !this.find.is_busy()) {
            break;
        }
    }
    let first = view.read_with(window, |this, _| {
        assert!(!this.find.is_busy());
        assert_eq!(this.pane, Pane::Main);
        let count = |term| this.find.count(term);
        assert!(count(0) > 0 && count(1) > 1, "{} {}", count(0), count(1));
        assert_eq!(count(2), 0);
        this.address
    });
    // The keys go through the results and open one.
    window.simulate_keystrokes("down down down enter");
    window.run_until_parked();
    view.read_with(window, |this, _| {
        assert_ne!(this.view, View::Find);
        assert_ne!(this.address, first);
    });
    // The results are still there after going back.
    window.simulate_keystrokes("alt-t escape");
    view.read_with(window, |this, _| assert!(this.find.count(1) > 1));
}

#[gpui::test]
fn models_are_chosen_next_to_the_question(cx: &mut TestAppContext) {
    let (view, _, mut window) = open(cx, "models");
    let window = &mut window;
    window.simulate_keystrokes("secondary-shift-m");
    view.read_with(window, |this, _| {
        assert_eq!((this.side, this.pane), (Side::Chat, Pane::Chat));
        assert!(this.picker.is_some());
        assert_eq!(this.settings.provider, 0);
    });
    // The next tool but one, and one of its models that thinks a little.
    window.simulate_keystrokes("tab tab down right");
    window.simulate_input("opus");
    window.simulate_keystrokes("enter");
    view.read_with(window, |this, _| {
        assert!(this.picker.is_none());
        assert_eq!(this.settings.provider().name(), "Claude");
        assert_eq!(this.settings.model(), "opus");
        assert_eq!(this.settings.effort(), "low");
        assert_eq!(this.model_label(), "Claude Opus · Low");
        assert!(this.chat.input.is_empty());
    });
    // Leaving changes nothing, and any name can be typed.
    window.simulate_keystrokes("secondary-shift-m up escape secondary-shift-m");
    window.simulate_input("my-model");
    view.read_with(window, |this, _| assert_eq!(this.settings.model(), "opus"));
    window.simulate_keystrokes("enter");
    view.read_with(window, |this, _| {
        assert_eq!(this.settings.model(), "my-model");
    });
}
