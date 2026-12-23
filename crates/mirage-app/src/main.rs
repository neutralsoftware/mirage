//! Thin GPUI desktop shell for Mirage.
//!
//! Only `main.rs` constructs `mirage_ghidra::GhidraEngine` behind `Box<dyn AnalysisEngine>`.
//! All analysis, decoding, decompilation, and SQLite I/O run off the UI thread via `worker.rs`.

// Release builds are GUI programs: without this Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod art;
mod assistant;
mod fuzzy;
mod paths;
mod syntax;
mod theme;
mod views;
mod worker;

use std::path::PathBuf;

use gpui::{
    App, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, actions,
    point, prelude::*, px, size,
};
use mirage_core::AnalysisEngine;

use crate::views::MirageWorkspace;
use crate::worker::WorkerHandle;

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
    let (initial_binary, initial_db) = parse_args();
    let engine: Box<dyn AnalysisEngine> = Box::new(mirage_ghidra::GhidraEngine::new());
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
        let worker_for_quit = worker.clone();
        cx.on_action(move |_: &Quit, cx| {
            worker_for_quit.shutdown();
            cx.quit();
        });
        let worker_for_close = worker.clone();
        cx.on_window_closed(move |cx| {
            if cx.windows().is_empty() {
                worker_for_close.shutdown();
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
                cx.new(|cx| {
                    MirageWorkspace::new(worker_for_view, bin_for_view, db_for_view, window, cx)
                })
            },
        )
        .expect("failed to open Mirage window");

        // Scripted runs (see `views::workspace::script`) must not take focus from the user.
        if !cfg!(debug_assertions) || std::env::var_os("MIRAGE_SCRIPT").is_none() {
            cx.activate(true);
        }
    });
}
