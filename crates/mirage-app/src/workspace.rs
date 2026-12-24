//! The window: what is open, where the user is, and what happens when they act.

mod band;
mod calls;
mod chat;
mod chrome;
mod code;
mod debug;
mod dialog;
mod find;
mod glass;
mod graph;
mod hex;
mod inspector;
mod overview;
mod palette;
mod patch;
mod picker;
mod processor;
#[cfg(debug_assertions)]
mod script;
mod sidebar;
mod start;
mod table;
#[cfg(test)]
mod tests;
mod text;
mod titlebar;
mod vim;

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    ClipboardItem, Context, Empty, ExternalPaths, FocusHandle, KeyDownEvent, PathPromptOptions,
    Pixels, Point, ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*,
};
use mirage_core::{Address, EditKind, LoadOptions, LocalVar, TextGraph, TokenKind};

use crate::command::{self, Command};
use crate::input::Input;
use crate::listing::{self, Row};
use crate::project::Project;
use crate::recents::{Recent, Recents, now};
use crate::settings::Settings;
use crate::theme;
use crate::worker::{Change, Function, LoadError, Program, Settling, WorkerHandle};

use dialog::{Dialog, Prompt};
use hex::Hex;
use palette::Palette;
use sidebar::Sidebar;
use table::{Table, Tables};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Overview,
    Code,
    Graph,
    Calls,
    Hex,
    Find,
    Strings,
    Imports,
    Exports,
    Data,
    Types,
    Bookmarks,
}

impl View {
    pub const ALL: [View; 12] = [
        View::Overview,
        View::Code,
        View::Graph,
        View::Calls,
        View::Hex,
        View::Find,
        View::Strings,
        View::Imports,
        View::Exports,
        View::Data,
        View::Types,
        View::Bookmarks,
    ];

    pub fn is_table(self) -> bool {
        self as u8 >= View::Strings as u8
    }

    /// Views that show the selected function.
    pub fn is_function(self) -> bool {
        matches!(self, View::Code | View::Graph | View::Calls)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Both,
    Listing,
    Code,
}

/// What the keyboard acts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Functions,
    Listing,
    Code,
    /// Whatever fills the window in the other views.
    Main,
    /// The filter of the function list.
    FunctionFilter,
    TableFilter,
    /// The question to the agent.
    Chat,
    /// What to look for in the whole program.
    Find,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Hidden,
    Details,
    Proposals,
    Chat,
    Debug,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    view: View,
    function: Option<Address>,
    address: Address,
}

/// What the user last clicked or moved to.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub text: String,
    pub kind: TokenKind,
    pub target: Option<Address>,
}

/// The function on screen, with everything derived from it.
pub struct Open {
    pub function: Function,
    pub rows: Vec<Row>,
    graph: OnceCell<TextGraph>,
}

struct Opening {
    name: String,
    started: Instant,
}

struct Menu {
    at: Point<Pixels>,
    items: Vec<Command>,
}

/// Dividers that can be dragged.
#[derive(Clone, Copy, PartialEq)]
enum Divider {
    Sidebar,
    Split,
    Side,
}

pub struct Workspace {
    worker: WorkerHandle,
    handle: FocusHandle,
    settings: Settings,
    recents: Recents,
    start: start::Start,
    initial_db: Option<PathBuf>,

    project: Option<Project>,
    /// Counts opened programs, so that late answers about an old one are dropped.
    session: u64,
    opening: Option<Opening>,
    /// Function to show once the program that was asked for is open.
    wanted: Option<String>,

    view: View,
    pane: Pane,
    layout: Layout,
    side: Side,
    show_sidebar: bool,
    sidebar_width: f32,
    side_width: f32,
    /// Share of the assembly in the code view.
    split: f32,

    open: Option<Rc<Open>>,
    /// Function being analyzed, and since when.
    pending: Option<(Address, Instant)>,
    /// Selected function, instruction, string or variable.
    address: Address,
    /// Line and token in the C code.
    cursor: (usize, usize),
    selection: Option<Selection>,
    back: Vec<Place>,
    forward: Vec<Place>,

    sidebar: Sidebar,
    tables: Tables,
    hex: Hex,
    listing_scroll: UniformListScrollHandle,
    code_scroll: UniformListScrollHandle,
    graph_scroll: UniformListScrollHandle,
    /// The function and block that the graph was last moved to.
    graph_shown: Option<(Address, usize)>,
    calls: calls::Calls,
    find: find::Find,
    picker: Option<picker::Picker>,
    models: picker::Models,

    palette: Option<Palette>,
    dialog: Option<Dialog>,
    menu: Option<Menu>,
    status: Option<(String, Instant)>,
    prefix: String,
    chat: chat::Chat,
    debug: debug::Debug,
    band: band::Band,
    exporting: Option<(usize, usize)>,
    settling: Settling,
    /// How the window was last told to look.
    shown_glass: Option<bool>,
}

/// A small program with debug information, built from `shop.c`.
const SAMPLE: &[u8] = include_bytes!("../../mirage-ghidra/tests/fixtures/shop.elf");

impl Workspace {
    pub fn new(
        worker: WorkerHandle,
        binary: Option<PathBuf>,
        db: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let handle = cx.focus_handle();
        handle.focus(window);
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let mut this = Self {
            worker,
            handle,
            settings: Settings::load(),
            recents: Recents::load(),
            start: start::Start::default(),
            initial_db: db,
            project: None,
            session: 0,
            opening: None,
            wanted: None,
            view: View::Code,
            pane: Pane::Functions,
            layout: Layout::Both,
            side: Side::Details,
            show_sidebar: true,
            sidebar_width: 264.,
            side_width: 292.,
            split: 0.5,
            open: None,
            pending: None,
            address: 0,
            cursor: (0, 0),
            selection: None,
            back: Vec::new(),
            forward: Vec::new(),
            sidebar: Sidebar::default(),
            tables: Tables::default(),
            hex: Hex::default(),
            listing_scroll: UniformListScrollHandle::new(),
            code_scroll: UniformListScrollHandle::new(),
            graph_scroll: UniformListScrollHandle::new(),
            graph_shown: None,
            calls: calls::Calls::default(),
            find: find::Find::default(),
            picker: None,
            models: Default::default(),
            palette: None,
            dialog: None,
            menu: None,
            status: None,
            prefix: String::new(),
            chat: chat::Chat::default(),
            debug: debug::Debug::default(),
            band: band::Band::default(),
            exporting: None,
            settling: Settling::default(),
            shown_glass: None,
        };
        crate::command::set_vim(this.settings.vim);
        #[cfg(debug_assertions)]
        script::start(window, cx);
        this.watch_edits(cx);
        this.watch_analysis(cx);
        this.animate(window, cx);
        if let Some(path) = binary {
            this.open_program(path, cx);
        }
        this
    }

    /// Runs `work` off the UI thread and `then` with its result, unless another program was opened.
    fn background<R: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(WorkerHandle) -> R + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        let (worker, session) = (self.worker.clone(), self.session);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(worker) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.session == session {
                    then(this, result, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Redraws while something on screen moves.
    fn animate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(90))
                    .await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let is_busy = this.opening.is_some()
                        || this.chat.is_busy()
                        || this.exporting.is_some()
                        || this.find.is_busy()
                        || this.pending.is_some();
                    let shimmers = this.project.is_none() && window.is_window_active();
                    let fades = this
                        .status
                        .as_ref()
                        .is_some_and(|(_, at)| at.elapsed().as_secs() > 6);
                    if fades {
                        this.status = None;
                    }
                    if is_busy || shimmers || fades {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Agents connected through `mirage-mcp` write proposals to the same database.
    fn watch_edits(&mut self, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let session = this.update(cx, |this, _| {
                    (this.project.is_some() && this.opening.is_none()).then_some(this.session)
                });
                let Ok(session) = session else { break };
                let Some(session) = session else { continue };
                let worker = worker.clone();
                let Ok(edits) = cx
                    .background_executor()
                    .spawn(async move { worker.edits() })
                    .await
                else {
                    continue;
                };
                let _ = this.update(cx, |this, cx| {
                    let Some(project) = this.project.as_mut().filter(|_| this.session == session)
                    else {
                        return;
                    };
                    if project.program.edits == edits {
                        return;
                    }
                    let new = edits
                        .proposals
                        .len()
                        .saturating_sub(project.program.edits.proposals.len());
                    project.program.edits = edits;
                    if new > 0 {
                        // The conversation says so itself.
                        if !matches!(this.side, Side::Chat | Side::Debug) {
                            this.side = Side::Proposals;
                        }
                        this.say(format!(
                            "{new} new proposal{}",
                            if new == 1 { "" } else { "s" }
                        ));
                    }
                    this.names_changed(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Follows the analysis of the whole program, and shows what it found when it is done.
    fn watch_analysis(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let pause = Duration::from_millis(300);
                cx.background_executor().timer(pause).await;
                let alive = this.update(cx, |this, cx| {
                    let settling = this.worker.settling();
                    if this.settling == settling || this.project.is_none() {
                        return;
                    }
                    let is_new = this.settling.rounds != settling.rounds;
                    this.settling = settling;
                    cx.notify();
                    if is_new && this.opening.is_none() {
                        this.show_findings(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn show_findings(&mut self, cx: &mut Context<Self>) {
        self.background(
            cx,
            |worker| worker.findings(),
            |this, found, cx| {
                let (Ok((functions, types)), Some(project)) = (found, &mut this.project) else {
                    return;
                };
                let program = &mut project.program;
                // Most edits teach the analysis nothing.
                if program.functions == functions && program.types == types {
                    return;
                }
                program.functions = functions;
                program.types = types;
                this.names_changed(cx);
            },
        );
    }

    pub fn say(&mut self, message: impl Into<String>) {
        self.status = Some((message.into(), Instant::now()));
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.dialog = Some(Dialog::Message {
            title: "That did not work".into(),
            text: message.into(),
        });
    }

    // Opening programs.

    fn choose_file(
        &mut self,
        prompt: &'static str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            // Frameworks are folders.
            directories: cfg!(target_os = "macos"),
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| then(this, path, cx));
            }
        })
        .detach();
    }

    pub fn open_program(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_with(path, None, cx);
    }

    /// Opens a program, or reads it another way with `options`.
    fn open_with(&mut self, path: PathBuf, options: Option<LoadOptions>, cx: &mut Context<Self>) {
        if self.opening.is_some() {
            return;
        }
        let path = crate::locate::program(&path);
        self.session += 1;
        self.dialog = None;
        self.palette = None;
        self.menu = None;
        self.opening = Some(Opening {
            name: crate::recents::file_name(&path),
            started: Instant::now(),
        });
        let db = self.initial_db.take();
        cx.notify();
        let (file, database) = (path.clone(), db.clone());
        self.background(
            cx,
            move |worker| worker.load(file, database, options),
            move |this, result, cx| {
                this.opening = None;
                let problem = match result {
                    Ok(program) => return this.show_program(program, cx),
                    Err(problem) => problem,
                };
                // The engine has let go of the previous program by now.
                this.close_program();
                match problem {
                    LoadError::Unknown { has_addresses } => {
                        this.initial_db = db;
                        this.choose_processor(path, has_addresses, cx);
                    }
                    LoadError::Failed(text) => {
                        this.wanted = None;
                        this.fail(text);
                    }
                }
            },
        );
    }

    /// Opens the library that the selected imported function lives in, at that function.
    fn open_library(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let subject = self.subject();
        let import = project
            .program
            .imports
            .iter()
            .find(|i| i.thunk == Some(subject) || i.slot == Some(subject));
        let Some(import) = import else {
            return self.say("Select an imported function first");
        };
        let name = import.name.clone();
        let Some(library) = import.library.clone() else {
            return self.say(format!("This program does not say where {name} comes from"));
        };
        self.open_library_file(&library, Some(name), cx);
    }

    fn open_library_file(
        &mut self,
        library: &str,
        function: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(project) = &self.project else { return };
        match crate::locate::library(&project.program.info, library) {
            Some(path) => {
                self.wanted = function;
                self.open_program(path, cx);
            }
            None if library.starts_with("/usr/lib/") || library.starts_with("/System/") => {
                self.say(format!(
                    "macOS keeps {library} in its shared cache, not in a file"
                ));
            }
            None => self.say(format!("{library} is not on this computer")),
        }
    }

    fn save_signatures(&mut self, cx: &mut Context<Self>) {
        self.background(
            cx,
            |worker| worker.save_signatures(),
            |this, result, _| match result {
                Ok(count) => this.say(format!(
                    "Programs opened from now on show the names of these {count} functions"
                )),
                Err(err) => this.fail(err),
            },
        );
    }

    fn close_program(&mut self) {
        self.session += 1;
        self.dialog = None;
        self.project = None;
        self.open = None;
        self.pending = None;
        self.exporting = None;
        self.menu = None;
        self.start = start::Start::default();
        self.debug = debug::Debug::default();
        self.chat = chat::Chat::new(Default::default(), self.chat.status);
    }

    fn show_program(&mut self, program: Program, cx: &mut Context<Self>) {
        let path = PathBuf::from(&program.info.path);
        let path = path.canonicalize().unwrap_or(path);
        self.recents.add(Recent {
            format: crate::project::format_name(program.info.format).into(),
            arch: crate::project::arch_name(&program.info),
            functions: program.functions.len(),
            edits: program.edits.log_len,
            size: std::fs::metadata(&path).map_or(0, |m| m.len()),
            opened: now(),
            path,
        });
        let project = Project::new(program);
        let wanted = self.wanted.take().and_then(|name| project.find(&name));
        let start = wanted.or_else(|| project.start());
        self.address = start
            .or(project.program.info.sections.first().map(|s| s.address))
            .unwrap_or(0);
        let status = self.chat.status;
        self.chat = chat::Chat::new(Default::default(), status);
        self.background(
            cx,
            |worker| worker.setting("chat"),
            move |this, transcript, _| {
                if let Ok(Some(transcript)) = transcript {
                    this.chat = chat::Chat::new(transcript, status);
                }
            },
        );
        self.side = match project.program.edits.proposals.is_empty() {
            _ if matches!(self.side, Side::Chat | Side::Debug) => self.side,
            false => Side::Proposals,
            true if self.side == Side::Proposals => Side::Details,
            true => self.side,
        };
        self.band = band::Band::new(&project);
        self.project = Some(project);
        self.open = None;
        self.selection = None;
        self.back.clear();
        self.forward.clear();
        self.sidebar = Sidebar::default();
        self.tables = Tables::default();
        self.hex = Hex::default();
        self.find = find::Find::default();
        self.restore_debug(cx);
        self.pane = Pane::Functions;
        self.view = if start.is_some() {
            View::Code
        } else {
            View::Overview
        };
        self.names_changed(cx);
        if let Some(address) = start {
            self.sidebar.reveal(address, self.project.as_ref());
            self.load_function(address, cx);
        }
        if let Some(project) = &self.project {
            let functions = &project.program.functions;
            let known = functions
                .iter()
                .filter(|f| f.origin == mirage_core::FunctionOrigin::Library)
                .count();
            if known > 0 {
                self.say(format!("Recognized {known} library functions"));
            }
        }
    }

    fn open_sample(&mut self, cx: &mut Context<Self>) {
        self.background(
            cx,
            |_| {
                let folder = crate::paths::data_dir().join("Examples");
                let sample = folder.join("shop.elf");
                std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                if !sample.exists() {
                    std::fs::write(&sample, SAMPLE).map_err(|e| e.to_string())?;
                }
                Ok::<_, String>(sample)
            },
            |this, result, cx| match result {
                Ok(path) => this.open_program(path, cx),
                Err(err) => this.fail(err),
            },
        );
    }

    fn load_symbols(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.opening = Some(Opening {
            name: crate::recents::file_name(&path),
            started: Instant::now(),
        });
        self.background(
            cx,
            move |worker| worker.load_debug_info(path),
            |this, result, cx| {
                this.opening = None;
                match result {
                    Ok((summary, program)) => {
                        this.show_program(program, cx);
                        this.say(summary);
                    }
                    Err(err) => this.fail(err),
                }
            },
        );
    }

    fn import_header(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let title = crate::recents::file_name(&path);
                self.edit(0, EditKind::TypeHeader, title, text, cx);
            }
            Err(err) => self.fail(format!("{}: {err}", path.display())),
        }
    }

    /// Writes the C code of every function to a file, a few at a time so the rest stays usable.
    fn export_c(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let path = PathBuf::from(&project.program.info.path);
        let name = format!("{}.c", project.file_name());
        let functions: Vec<Address> = project
            .program
            .functions
            .iter()
            .filter(|f| f.origin != mirage_core::FunctionOrigin::ImportStub)
            .map(|f| f.address)
            .collect();
        let types: Vec<String> = project
            .program
            .types
            .types
            .values()
            .map(|t| t.definition())
            .collect();
        let header = format!(
            "// {}\n// Exported by Mirage\n\n{}\n\n",
            project.file_name(),
            types.join("\n\n")
        );
        let chosen = cx.prompt_for_new_path(path.parent().unwrap_or(Path::new(".")), Some(&name));
        let (worker, session) = (self.worker.clone(), self.session);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            // The code reads better once the types of the whole program are known.
            while !worker.settling().progress.is_done() {
                let pause = Duration::from_millis(200);
                cx.background_executor().timer(pause).await;
                let current = this.update(cx, |this, _| {
                    this.exporting = Some((0, functions.len()));
                    this.session == session
                });
                if !current.unwrap_or(false) {
                    let _ = this.update(cx, |this, _| this.exporting = None);
                    return;
                }
            }
            let mut text = header;
            for (n, chunk) in functions.chunks(16).enumerate() {
                let (worker, chunk) = (worker.clone(), chunk.to_vec());
                let part = cx.background_executor().spawn(async move {
                    let mut out = String::new();
                    for address in chunk {
                        match worker.decompile(address) {
                            Ok(code) => out.push_str(&format!("// {address:#x}\n{code}\n")),
                            Err(err) => out.push_str(&format!("// {address:#x}: {err}\n\n")),
                        }
                    }
                    out
                });
                text.push_str(&part.await);
                let done = ((n + 1) * 16).min(functions.len());
                let current = this.update(cx, |this, cx| {
                    cx.notify();
                    this.exporting = Some((done, functions.len()));
                    this.session == session
                });
                if !current.unwrap_or(false) {
                    let _ = this.update(cx, |this, _| this.exporting = None);
                    return;
                }
            }
            let result = std::fs::write(&path, text);
            let _ = this.update(cx, |this, cx| {
                this.exporting = None;
                match result {
                    Ok(()) => this.say(format!("Exported to {}", crate::paths::display(&path))),
                    Err(err) => this.fail(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_text(&mut self, name: String, text: String, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let path = PathBuf::from(&project.program.info.path);
        let chosen = cx.prompt_for_new_path(path.parent().unwrap_or(Path::new(".")), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let result = std::fs::write(&path, text);
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.say(format!("Exported to {}", crate::paths::display(&path))),
                    Err(err) => this.fail(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Moving around.

    fn place(&self) -> Place {
        Place {
            view: self.view,
            function: self.open.as_ref().map(|open| open.function.address),
            address: self.address,
        }
    }

    fn remember(&mut self) {
        let place = self.place();
        if self.back.last() != Some(&place) {
            self.back.push(place);
        }
        self.forward.clear();
    }

    /// Shows an address where it makes most sense: code as code, everything else as bytes.
    pub fn go_to(&mut self, address: Address, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.menu = None;
        if let Some(function) = project.function_around(address).map(|f| f.address) {
            self.remember();
            if !self.view.is_function() {
                self.view = View::Code;
            }
            self.show_function(function, address, cx);
        } else if project.section(address).is_some() {
            self.remember();
            self.view = View::Hex;
            self.pane = Pane::Main;
            self.address = address;
            self.selection = None;
            self.hex.reveal(address, &project);
        } else {
            self.say(format!("{address:#x} is not part of this program"));
        }
        cx.notify();
    }

    fn show_function(&mut self, function: Address, address: Address, cx: &mut Context<Self>) {
        self.address = address;
        self.sidebar.reveal(function, self.project.as_ref());
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.function.address == function)
        {
            self.reveal_address();
        } else {
            self.selection = None;
            self.load_function(function, cx);
        }
        cx.notify();
    }

    fn load_function(&mut self, function: Address, cx: &mut Context<Self>) {
        if self.pending.is_some_and(|(address, _)| address == function) {
            return;
        }
        self.pending = Some((function, Instant::now()));
        self.background(
            cx,
            move |worker| worker.function(function),
            move |this, result, cx| {
                // Another function may have been chosen in the meantime.
                if this.pending.is_none_or(|(address, _)| address != function) {
                    return;
                }
                this.pending = None;
                match result {
                    Ok(function) => this.show_loaded(function),
                    Err(err) => this.say(err),
                }
                cx.notify();
            },
        );
    }

    fn show_loaded(&mut self, function: Function) {
        let Some(project) = &self.project else { return };
        let is_same = self
            .open
            .as_ref()
            .is_some_and(|o| o.function.address == function.address);
        let rows = listing::rows(&function, project);
        self.open = Some(Rc::new(Open {
            rows,
            function,
            graph: OnceCell::new(),
        }));
        if is_same {
            // Keep the cursor inside the text.
            let had_selection = self.selection.is_some();
            self.set_cursor(self.cursor.0, self.cursor.1, false);
            if !had_selection {
                self.selection = None;
            }
        } else {
            self.cursor = (0, 0);
            self.listing_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.code_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.graph_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.reveal_address();
        }
        self.calls.forget();
    }

    /// Scrolls the code views to the selected instruction.
    fn reveal_address(&mut self) {
        let Some(open) = self.open.clone() else {
            return;
        };
        if self.address == open.function.address {
            return;
        }
        if let Some(row) = open.row_at(self.address) {
            // Return addresses and the like may point into the middle of an instruction.
            self.address = open.rows[row].address;
            self.listing_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
        if let Some(line) = open.line_at(self.address) {
            self.cursor = (line, 0);
            self.code_scroll
                .scroll_to_item(line, ScrollStrategy::Center);
        }
        if self.view == View::Graph
            && let Some(row) = open.graph_row(self.address)
        {
            self.graph_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn travel(&mut self, forward: bool, cx: &mut Context<Self>) {
        let place = if forward {
            self.forward.pop()
        } else {
            self.back.pop()
        };
        let Some(place) = place else { return };
        let here = self.place();
        if forward {
            &mut self.back
        } else {
            &mut self.forward
        }
        .push(here);
        self.view = place.view;
        if let Some(function) = place.function {
            self.show_function(function, place.address, cx);
        }
        self.address = place.address;
        if place.view == View::Hex
            && let Some(project) = &self.project
        {
            self.hex.reveal(place.address, project);
        }
        self.pane = match place.view {
            view if view.is_table() || matches!(view, View::Hex | View::Find) => Pane::Main,
            _ => Pane::Functions,
        };
        cx.notify();
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        if view != self.view {
            self.remember();
        }
        self.view = view;
        self.menu = None;
        self.pane = match view {
            View::Code if self.layout == Layout::Code => Pane::Code,
            View::Code => Pane::Listing,
            _ => Pane::Main,
        };
        match view {
            View::Hex => {
                if let Some(project) = &self.project {
                    self.hex.reveal(self.address, project);
                }
            }
            View::Graph => self.reveal_address(),
            _ => {}
        }
        cx.notify();
    }

    /// Selects an instruction and the C code that came from it.
    fn select_instruction(&mut self, address: Address, scroll_code: bool) {
        self.address = address;
        let Some(open) = self.open.clone() else {
            return;
        };
        if let Some(line) = open.line_at(address) {
            self.cursor = (line, 0);
            if scroll_code {
                self.code_scroll
                    .scroll_to_item(line, ScrollStrategy::Center);
            }
        }
    }

    /// Selects a token of the C code and the instruction it came from.
    fn set_cursor(&mut self, line: usize, token: usize, scroll_listing: bool) {
        let Some(open) = self.open.clone() else {
            return;
        };
        let lines = &open.function.code.lines;
        let line = line.min(lines.len().saturating_sub(1));
        let Some(tokens) = lines.get(line).map(|l| &l.tokens) else {
            return;
        };
        let token = token.min(tokens.len().saturating_sub(1));
        self.cursor = (line, token);
        self.selection = tokens
            .get(token)
            .filter(|t| !t.text.trim().is_empty())
            .map(|t| Selection {
                text: t.text.clone(),
                kind: t.kind,
                target: t.target,
            });
        let address = tokens.get(token).and_then(|t| t.address);
        if let Some(address) = address.or_else(|| lines[line].addresses().first().copied()) {
            self.address = address;
            if scroll_listing && let Some(row) = open.row_at(address) {
                self.listing_scroll
                    .scroll_to_item(row, ScrollStrategy::Center);
            }
        }
    }

    /// The function, variable or string the user is looking at.
    pub fn subject(&self) -> Address {
        let target = self.selection.as_ref().and_then(|s| s.target);
        match self.pane {
            Pane::Listing | Pane::Code | Pane::Main if self.view.is_function() => target
                .or(self.open.as_ref().map(|open| open.function.address))
                .unwrap_or(self.address),
            Pane::Functions | Pane::FunctionFilter if self.view.is_function() => self
                .open
                .as_ref()
                .map_or(self.address, |open| open.function.address),
            _ => self.address,
        }
    }

    /// The selected variable of the current function.
    fn local(&self) -> Option<LocalVar> {
        let selection = self.selection.as_ref()?;
        if !matches!(selection.kind, TokenKind::Variable | TokenKind::Param) {
            return None;
        }
        let locals = &self.open.as_ref()?.function.code.locals;
        locals
            .iter()
            .find(|local| local.name == selection.text)
            .cloned()
    }

    // Edits.

    fn edit(
        &mut self,
        address: Address,
        kind: EditKind,
        slot: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        self.background(
            cx,
            move |worker| worker.edit(address, kind, slot, value),
            |this, result, cx| match result {
                Ok(change) => this.apply(change, cx),
                Err(err) => this.fail(err),
            },
        );
    }

    fn change(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(WorkerHandle) -> Result<Change, String> + Send + 'static,
    ) {
        self.background(cx, work, |this, result, cx| match result {
            Ok(change) => {
                if change.entry.is_none() {
                    this.say("Nothing left to change");
                }
                this.apply(change, cx)
            }
            Err(err) => this.fail(err),
        });
    }

    fn apply(&mut self, change: Change, cx: &mut Context<Self>) {
        let Some(project) = &mut self.project else {
            return;
        };
        if project.program.edits.annotations.patches != change.edits.annotations.patches {
            self.hex.refresh();
        }
        project.program.edits = change.edits;
        project.program.types = change.types;
        if let Some(problem) = change.problems.first() {
            self.status = Some((format!("Skipped: {problem}"), Instant::now()));
        }
        self.names_changed(cx);
    }

    /// Everything that shows names is out of date.
    fn names_changed(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        self.sidebar.update(project);
        self.tables.forget();
        self.calls.forget();
        if let Some(function) = self.open.as_ref().map(|open| open.function.address) {
            self.pending = None;
            self.load_function(function, cx);
        }
        cx.notify();
    }

    fn save_settings(&mut self) {
        crate::command::set_vim(self.settings.vim);
        if let Err(err) = self.settings.save() {
            self.fail(format!("The settings could not be saved: {err}"));
        }
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.say(format!("Copied {what}"));
    }

    // Commands.

    /// Whether a command makes sense right now.
    pub fn can(&self, command: Command) -> bool {
        use Command::*;
        match command {
            Open | Palette | Settings | Shortcuts | Guide => true,
            Back => !self.back.is_empty(),
            Forward => !self.forward.is_empty(),
            CopyCode | CopyListing | CopyGraph | Refresh | Retype | ExportListing | ToggleGraph => {
                self.open.is_some()
            }
            SavePatched => self
                .project
                .as_ref()
                .is_some_and(|p| !p.program.edits.annotations.patches.is_empty()),
            EraseInstruction => self.open.is_some() && self.view.is_function(),
            DebugRun | DebugAttach | DebugConnect | DebugPanel | Breakpoint | StepOver
            | StepInto | StepOut | RunToCursor | Pause | StopDebugging => self.can_debug(command),
            _ => self.project.is_some(),
        }
    }

    pub fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        self.menu = None;
        if !self.can(command) || self.opening.is_some() {
            return;
        }
        match command {
            Command::Open => {
                self.choose_file("Open", cx, |this, path, cx| this.open_program(path, cx))
            }
            Command::Projects => self.close_program(),
            Command::ReadAs => {
                if let Some(project) = &self.project {
                    let path = PathBuf::from(&project.program.info.path);
                    self.choose_processor(path, false, cx);
                }
            }
            Command::OpenLibrary => self.open_library(cx),
            Command::SaveSignatures => self.save_signatures(cx),
            Command::LoadSymbols => {
                self.choose_file("Load", cx, |this, path, cx| this.load_symbols(path, cx))
            }
            Command::ImportHeader => {
                self.choose_file("Import", cx, |this, path, cx| this.import_header(path, cx))
            }
            Command::ExportC => self.export_c(cx),
            Command::ExportListing => {
                if let Some(open) = &self.open {
                    let name = format!("{:x}.asm", open.function.address);
                    self.save_text(name, open.listing(), cx);
                }
            }
            Command::Palette => self.palette = Some(Palette::default()),
            Command::Goto => self.ask_for(Prompt::Goto, String::new()),
            Command::Back => self.travel(false, cx),
            Command::Forward => self.travel(true, cx),
            Command::Follow => self.follow(cx),
            Command::References => self.show_references(self.subject()),
            Command::Rename => self.rename(),
            Command::Retype => self.retype(),
            Command::Comment => {
                let address = self.comment_address();
                let comments = self
                    .project
                    .as_ref()
                    .map(|p| &p.program.edits.annotations.comments);
                let old = comments
                    .and_then(|c| c.get(&address))
                    .cloned()
                    .unwrap_or_default();
                self.ask_for(Prompt::Comment(address), old);
            }
            Command::Bookmark => self.bookmark(cx),
            Command::Declare => self.ask_for(Prompt::Declare, String::new()),
            Command::ChangeBytes => self.ask_for_bytes(cx),
            Command::EraseInstruction => self.erase_instruction(cx),
            Command::SavePatched => self.save_patched(cx),
            Command::FindBytes => self.ask_for(Prompt::FindBytes, String::new()),
            Command::Undo => self.change(cx, |worker| worker.undo()),
            Command::Redo => self.change(cx, |worker| worker.redo()),
            Command::Refresh => {
                if let Some(open) = &self.open {
                    let function = open.function.address;
                    self.pending = None;
                    self.load_function(function, cx);
                }
            }
            Command::Ask => self.toggle_chat(cx),
            Command::PickModel => self.pick_model(cx),
            Command::DebugRun
            | Command::DebugAttach
            | Command::DebugConnect
            | Command::DebugPanel
            | Command::Breakpoint
            | Command::StepOver
            | Command::StepInto
            | Command::StepOut
            | Command::RunToCursor
            | Command::Pause
            | Command::StopDebugging => self.run_debug(command, cx),
            Command::CopyAddress => self.copy(format!("{:#x}", self.subject()), "the address", cx),
            Command::CopyName => {
                if let Some(project) = &self.project {
                    let name = match &self.selection {
                        Some(selection) if self.view == View::Code => selection.text.clone(),
                        _ => project.label(self.subject()),
                    };
                    self.copy(name, "the name", cx);
                }
            }
            Command::CopyCode => {
                if let Some(open) = &self.open {
                    self.copy(open.function.code.text(), "the C code", cx);
                }
            }
            Command::CopyListing => {
                if let Some(open) = &self.open {
                    self.copy(open.listing(), "the assembly", cx);
                }
            }
            Command::CopyGraph => {
                if let Some(open) = &self.open {
                    self.copy(open.graph().to_string(), "the graph", cx);
                }
            }
            Command::Show(View::Find) => self.show_find(cx),
            Command::Show(view) => self.show(view, cx),
            Command::ToggleGraph => {
                let view = if self.view == View::Graph {
                    View::Code
                } else {
                    View::Graph
                };
                self.show(view, cx);
            }
            Command::SwitchPane => self.switch_pane(),
            Command::CycleLayout => {
                self.layout = match self.layout {
                    Layout::Both => Layout::Code,
                    Layout::Code => Layout::Listing,
                    Layout::Listing => Layout::Both,
                };
                self.show(View::Code, cx);
            }
            Command::ToggleBytes => {
                self.settings.show_bytes ^= true;
                self.save_settings();
            }
            Command::ToggleSidebar => self.show_sidebar ^= true,
            Command::ToggleInspector => {
                self.side = if self.side == Side::Hidden {
                    Side::Details
                } else {
                    Side::Hidden
                };
            }
            Command::Proposals => {
                self.side = if self.side == Side::Proposals {
                    Side::Details
                } else {
                    Side::Proposals
                };
            }
            Command::Filter => {
                self.pane = match self.view {
                    View::Find => Pane::Find,
                    view if view.is_table() => Pane::TableFilter,
                    _ => {
                        self.show_sidebar = true;
                        Pane::FunctionFilter
                    }
                };
            }
            Command::Larger | Command::Smaller => {
                let step = if command == Command::Larger { 1. } else { -1. };
                self.settings.code_size = (self.settings.code_size + step).clamp(9., 24.);
                self.save_settings();
            }
            Command::Settings => {
                self.dialog = Some(Dialog::Settings { index: 0 });
                self.check_provider(self.settings.provider, cx);
            }
            Command::Shortcuts => self.dialog = Some(Dialog::Shortcuts),
            Command::Guide => self.dialog = Some(Dialog::Guide),
        }
        cx.notify();
    }

    fn switch_pane(&mut self) {
        self.pane = match (self.view, self.pane, self.layout) {
            (View::Code, Pane::Functions, Layout::Code) => Pane::Code,
            (View::Code, Pane::Functions, _) => Pane::Listing,
            (View::Code, Pane::Listing, Layout::Both) => Pane::Code,
            (_, Pane::Functions, _) => Pane::Main,
            _ => Pane::Functions,
        };
        if self.pane == Pane::Functions {
            self.show_sidebar = true;
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        if self.view.is_table() {
            return self.follow_row(cx);
        }
        if self.view == View::Find && self.pane != Pane::Functions {
            return self.follow_hit(cx);
        }
        let target = match self.selection.as_ref().and_then(|s| s.target) {
            Some(target) if matches!(self.pane, Pane::Code | Pane::Listing | Pane::Main) => {
                Some(target)
            }
            // Follow the instruction itself: a call, a jump or a reference to data.
            _ if self.pane != Pane::Functions => self.project.as_ref().and_then(|project| {
                let from = project
                    .program
                    .xrefs
                    .from_range(self.address, self.address + 1);
                from.first().map(|x| x.to)
            }),
            _ => None,
        };
        match target {
            Some(target) => self.go_to(target, cx),
            None if self.pane == Pane::Functions => self.switch_pane(),
            None => {}
        }
    }

    fn comment_address(&self) -> Address {
        match self.pane {
            Pane::Functions | Pane::FunctionFilter => self.subject(),
            _ => self.address,
        }
    }

    fn rename(&mut self) {
        if let Some(local) = self.local().filter(|_| self.pane == Pane::Code)
            && let Some(open) = &self.open
        {
            let prompt = Prompt::RenameLocal(open.function.address, local.original);
            return self.ask_for(prompt, local.name);
        }
        if self.pane == Pane::Code
            && self
                .selection
                .as_ref()
                .is_some_and(|s| matches!(s.kind, TokenKind::Field | TokenKind::Type))
        {
            return self.say("Types are changed by declaring them again in the Types view");
        }
        let Some(project) = &self.project else { return };
        let address = self.subject();
        let old = project
            .name(address)
            .map(|(name, _)| name)
            .filter(|name| !name.starts_with('"'));
        self.ask_for(Prompt::Rename(address), old.unwrap_or_default());
    }

    fn retype(&mut self) {
        let Some(open) = self.open.clone() else {
            return;
        };
        if let Some(local) = self.local().filter(|_| self.pane == Pane::Code) {
            let prompt = Prompt::RetypeLocal(open.function.address, local.original);
            return self.ask_for(prompt, local.ty);
        }
        let Some(project) = &self.project else { return };
        let address = match self.subject() {
            subject if project.function(subject).is_some() => subject,
            _ => open.function.address,
        };
        let Some(function) = project.function(address) else {
            return;
        };
        let shown =
            (address == open.function.address).then(|| open.function.code.signature.clone());
        let old = project.signature(function).or(shown);
        let name = project.function_name(function);
        self.ask_for(
            Prompt::Signature(address),
            old.unwrap_or_else(|| format!("void {name}(void)")),
        );
    }

    fn bookmark(&mut self, cx: &mut Context<Self>) {
        let address = match self.view {
            View::Code | View::Graph if self.pane != Pane::Functions => self.address,
            _ => self.subject(),
        };
        let Some(project) = &self.project else { return };
        let is_set = project.is_bookmarked(address);
        let note = if is_set {
            String::new()
        } else {
            project.label(address)
        };
        self.edit(address, EditKind::Bookmark, String::new(), note, cx);
        self.say(if is_set {
            "Removed the bookmark"
        } else {
            "Bookmarked"
        });
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.opening.is_some() {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.menu.take().is_some() && key == "escape" {
            return;
        }
        if self.dialog.is_some() {
            return self.dialog_key(event, cx);
        }
        if self.picker.is_some() {
            return self.picker_key(event, cx);
        }
        if self.palette.is_some() {
            return self.palette_key(event, cx);
        }
        if self.project.is_none() && self.start_key(event, cx) {
            return;
        }
        if self.pane == Pane::Chat && self.side != Side::Chat {
            self.leave_chat();
        }
        if self.pane == Pane::Chat {
            if self.side == Side::Chat && self.chat_key(event, cx) {
                return;
            }
        } else if self.pane == Pane::Find && self.view == View::Find {
            if self.find_key(event, cx) {
                return;
            }
        } else if self.pane == Pane::FunctionFilter || self.pane == Pane::TableFilter {
            if self.filter_key(event, cx) {
                return;
            }
        } else if self.vim_key(event, cx) || self.move_key(event, cx) {
            return;
        }
        if let Some(command) = command::for_key(&event.keystroke) {
            self.run(command, cx);
        } else if key == "escape" {
            self.selection = None;
        }
        let _ = window;
    }

    /// Typing in the filter of a list. The arrow keys move through the list meanwhile.
    fn filter_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let in_table = self.pane == Pane::TableFilter;
        let outside = if in_table {
            Pane::Main
        } else {
            Pane::Functions
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.pane = outside;
                self.filter(in_table).clear();
                self.filter_changed(in_table);
            }
            "enter" => {
                self.pane = outside;
                if in_table {
                    self.follow_row(cx);
                } else {
                    self.step(0, cx);
                }
            }
            "up" | "down" => {
                self.pane = outside;
                self.step(if event.keystroke.key == "up" { -1 } else { 1 }, cx);
                self.pane = if in_table {
                    Pane::TableFilter
                } else {
                    Pane::FunctionFilter
                };
            }
            _ => {
                let used = self.filter(in_table).key(event, cx);
                if used {
                    self.filter_changed(in_table);
                }
                return used;
            }
        }
        true
    }

    fn filter(&mut self, in_table: bool) -> &mut Input {
        if in_table {
            &mut self.tables.get(self.view, self.project.as_ref()).filter
        } else {
            &mut self.sidebar.filter
        }
    }

    fn filter_changed(&mut self, in_table: bool) {
        if in_table {
            self.tables.get(self.view, self.project.as_ref()).update();
        } else if let Some(project) = &self.project {
            self.sidebar.update(project);
        }
    }

    fn move_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let mods = &event.keystroke.modifiers;
        if mods.modified() && !mods.shift {
            return false;
        }
        match event.keystroke.key.as_str() {
            "down" => self.step(1, cx),
            "up" => self.step(-1, cx),
            "pagedown" => self.step(20, cx),
            "pageup" => self.step(-20, cx),
            "home" => self.step(isize::MIN / 2, cx),
            "end" => self.step(isize::MAX / 2, cx),
            "left" if self.pane == Pane::Code => self.step_token(-1),
            "right" if self.pane == Pane::Code => self.step_token(1),
            _ => return false,
        }
        true
    }

    /// Moves the selection of the active pane by some rows.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let moved = |at: usize, len: usize| at.saturating_add_signed(by).min(len.saturating_sub(1));
        match self.pane {
            Pane::Functions | Pane::FunctionFilter => {
                let Some(project) = &self.project else { return };
                let current = self.pending.map(|(address, _)| address);
                let current = current.or(self.open.as_ref().map(|open| open.function.address));
                if let Some(next) = self.sidebar.neighbor(current, by, project) {
                    self.show_function(next, next, cx);
                    if !self.view.is_function() {
                        self.view = View::Code;
                    }
                }
            }
            Pane::Code if self.view == View::Code => {
                let Some(open) = &self.open else { return };
                let line = moved(self.cursor.0, open.function.code.lines.len());
                self.set_cursor(line, 0, true);
                self.code_scroll
                    .scroll_to_item(line, ScrollStrategy::Center);
            }
            _ if self.view.is_table() => {
                let table = self.tables.get(self.view, self.project.as_ref());
                let row = moved(table.selected, table.visible.len());
                self.select_row(row, cx);
            }
            _ if self.view == View::Find => self.step_hit(by),
            _ if self.view == View::Hex => {
                let bytes = by.clamp(-0x1000_0000, 0x1000_0000) as i64 * 16;
                let address = self.address.saturating_add_signed(bytes);
                if let Some(project) = &self.project
                    && self.hex.has(address, project)
                {
                    self.address = address;
                    self.hex.reveal(address, project);
                }
            }
            _ => {
                let Some(open) = self.open.clone() else {
                    return;
                };
                let row = open.row_at(self.address).unwrap_or(0);
                let row = moved(row, open.rows.len());
                if let Some(next) = open.rows.get(row) {
                    self.selection = None;
                    self.select_instruction(next.address, true);
                    self.listing_scroll
                        .scroll_to_item(row, ScrollStrategy::Center);
                    if self.view == View::Graph
                        && let Some(row) = open.graph_row(next.address)
                    {
                        self.graph_scroll
                            .scroll_to_item(row, ScrollStrategy::Center);
                    }
                }
            }
        }
    }

    /// Moves to the next word of the C code that means something.
    fn step_token(&mut self, by: isize) {
        let Some(open) = self.open.clone() else {
            return;
        };
        let lines = &open.function.code.lines;
        let (mut line, mut token) = (self.cursor.0 as isize, self.cursor.1 as isize + by);
        loop {
            let Some(tokens) = usize::try_from(line)
                .ok()
                .and_then(|n| lines.get(n))
                .map(|l| &l.tokens)
            else {
                return;
            };
            match usize::try_from(token).ok().and_then(|n| tokens.get(n)) {
                Some(t) if !matches!(t.kind, TokenKind::Plain | TokenKind::Comment) => {
                    self.set_cursor(line as usize, token as usize, true);
                    self.code_scroll
                        .scroll_to_item(line as usize, ScrollStrategy::Center);
                    return;
                }
                Some(_) => token += by,
                None => {
                    line += by;
                    let len = usize::try_from(line)
                        .ok()
                        .and_then(|n| lines.get(n))
                        .map_or(0, |l| l.tokens.len());
                    token = if by > 0 { 0 } else { len as isize - 1 };
                    if len == 0 {
                        token = 0;
                    }
                }
            }
        }
    }

    fn open_menu(&mut self, at: Point<Pixels>, items: Vec<Command>) {
        self.menu = Some(Menu { at, items });
    }

    fn drag(&mut self, divider: Divider, x: Pixels, bounds: gpui::Bounds<Pixels>) {
        let (x, left, width) = (
            f32::from(x),
            f32::from(bounds.origin.x),
            f32::from(bounds.size.width),
        );
        match divider {
            Divider::Sidebar => self.sidebar_width = (x - left).clamp(180., 520.),
            Divider::Side => self.side_width = (left + width - x).clamp(220., 560.),
            Divider::Split => {
                let sidebar = if self.show_sidebar {
                    self.sidebar_width
                } else {
                    0.
                };
                let side = if self.side == Side::Hidden {
                    0.
                } else {
                    self.side_width
                };
                let room = (width - sidebar - side).max(1.);
                self.split = ((x - left - sidebar) / room).clamp(0.15, 0.85);
            }
        }
    }

    fn divider(&self, divider: Divider) -> impl IntoElement {
        div()
            .id(("divider", divider as usize))
            .flex_none()
            .w(gpui::px(if divider == Divider::Split {
                1.
            } else {
                glass::GAP
            }))
            .h_full()
            .when(divider == Divider::Split, |el| {
                el.bg(theme::border_subtle())
            })
            .child(
                // Easier to grab than the line looks.
                div()
                    .id("grip")
                    .relative()
                    .left(gpui::px(if divider == Divider::Split { -3. } else { 0. }))
                    .w(gpui::px(glass::GAP))
                    .h_full()
                    .rounded_full()
                    .cursor_col_resize()
                    .hover(|s| s.bg(theme::border_accent()).opacity(0.4))
                    .on_drag(divider, |_, _, _, cx| cx.new(|_| Empty)),
            )
    }
}

impl Open {
    pub fn row_at(&self, address: Address) -> Option<usize> {
        let row = self
            .rows
            .partition_point(|row| row.address <= address)
            .checked_sub(1)?;
        (address - self.rows[row].address < 16).then_some(row)
    }

    /// The first line of C code that came from an address, or the closest one before it.
    pub fn line_at(&self, address: Address) -> Option<usize> {
        let mut best: Option<(Address, usize)> = None;
        for (n, line) in self.function.code.lines.iter().enumerate() {
            for at in line.addresses() {
                if at <= address && best.is_none_or(|(known, _)| at > known) {
                    best = Some((at, n));
                }
            }
        }
        best.map(|(_, line)| line)
    }

    pub fn listing(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            let operands: String = row.operands.iter().map(|p| p.text.as_str()).collect();
            let note = row
                .note
                .as_ref()
                .map(|note| format!("  ; {note}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "{:x}  {} {:<8} {operands}{note}\n",
                row.address, row.arrows, row.mnemonic
            ));
        }
        out
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply(self.settings.appearance, window.appearance());
        theme::set_glass(self.settings.glass);
        if self.shown_glass != Some(self.settings.glass) {
            self.shown_glass = Some(self.settings.glass);
            window.set_background_appearance(match self.settings.glass {
                true => gpui::WindowBackgroundAppearance::Blurred,
                false => gpui::WindowBackgroundAppearance::Opaque,
            });
        }
        let has_project = self.project.is_some();
        div()
            .id("workspace")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text_primary())
            .font_family(theme::FONT_UI)
            .text_size(gpui::px(13.))
            .track_focus(&self.handle)
            .on_key_down(cx.listener(Self::key_down))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(path) = paths.paths().first() {
                    this.open_program(path.clone(), cx);
                }
            }))
            .child(self.render_titlebar(window, cx))
            .when(!has_project, |el| el.child(self.render_start(window, cx)))
            .when(has_project, |el| {
                el.child(self.render_tabs(cx))
                    .child(self.render_band(cx))
                    .child(self.render_body(window, cx))
                    .child(self.render_status(cx))
            })
            .children(self.render_menu(window, cx))
            .children(self.render_palette(cx))
            .children(self.render_model_dialog(cx))
            .children(self.render_dialog(window, cx))
            .children(self.render_opening())
    }
}

/// Used by the tables, which share the workspace's selection.
impl Workspace {
    fn table(&mut self) -> &mut Table {
        self.tables.get(self.view, self.project.as_ref())
    }
}
