//! Thin GPUI desktop shell for Mirage.
//!
//! Only `main.rs` constructs `mirage_ghidra::GhidraEngine` behind `Box<dyn AnalysisEngine>`.
//! All analysis, decoding, decompilation, and SQLite I/O run off the UI thread via `worker.rs`.

// Release builds are GUI programs: without this Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod art;
mod command;
mod fuzzy;
mod input;
mod listing;
mod locate;
mod paths;
mod project;
mod recents;
mod settings;
mod theme;
mod worker;
mod workspace;

use std::path::PathBuf;

use gpui::{
    App, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions,
    point, prelude::*, px, size,
};
use mirage_core::AnalysisEngine;

use crate::worker::WorkerHandle;
use crate::workspace::Workspace;

actions!(mirage, [Quit]);

fn parse_args() -> (Option<PathBuf>, Option<PathBuf>) {
    let mut args = std::env::args().skip(1);
    let mut db_path = None;
    let mut binary_path = None;

    while let Some(arg) = args.next() {
        if arg == "--db" {
            db_path = args.next().map(PathBuf::from);
        } else if arg == "--help" || arg == "-h" {
            eprintln!("usage: mirage-app [--db <sqlite_path>] [binary_path]");
            std::process::exit(0);
        } else if binary_path.is_none() {
            binary_path = Some(PathBuf::from(arg));
        }
    }

    (binary_path, db_path)
}

fn main() {
    // The agents that the user talks to see the open program through this same executable.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        let engine = Box::new(mirage_ghidra::GhidraEngine::new());
        if let Err(err) = mirage_mcp::cli::run(std::env::args().skip(2), engine) {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
        return;
    }
    let (initial_binary, initial_db) = parse_args();
    let mut engine: Box<dyn AnalysisEngine> = Box::new(mirage_ghidra::GhidraEngine::new());
    engine.use_signatures(&paths::signatures());
    let worker = WorkerHandle::spawn(engine);

    application_run(initial_binary, initial_db, worker);
}

fn application_run(
    initial_binary: Option<PathBuf>,
    initial_db: Option<PathBuf>,
    worker: WorkerHandle,
) {
    Application::new().run(move |cx: &mut App| {
        if let Err(err) = theme::load_fonts(cx) {
            eprintln!("could not load the bundled fonts: {err:#}");
        }
        cx.bind_keys([KeyBinding::new("secondary-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
        let worker_for_view = worker.clone();
        let bin_for_view = initial_binary.clone();
        let db_for_view = initial_db.clone();

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(860.0), px(560.0))),
                app_id: Some("dev.mirage.desktop".into()),
                titlebar: Some(TitlebarOptions {
                    title: Some("Mirage".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(13.0))),
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| Workspace::new(worker_for_view, bin_for_view, db_for_view, window, cx))
            },
        )
        .expect("failed to open Mirage window");

        // Scripted runs (see `workspace::script`) must not take focus from the user.
        if !cfg!(debug_assertions) || std::env::var_os("MIRAGE_SCRIPT").is_none() {
            cx.activate(true);
        }
    });
}
