#[cfg(debug_assertions)]
mod script;
mod tools;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Context, FocusHandle, FontWeight, KeyDownEvent, PathPromptOptions, ScrollHandle,
    ScrollStrategy, UniformListScrollHandle, Window, div, prelude::*, px,
};
use mirage_core::{BinaryInfo, CallGraph, EditEntry, FunctionInfo, ProjectAnnotations};

use crate::fuzzy::fuzzy_match;
use crate::theme;
use crate::views::{
    command_palette::render_command_palette, decompile_pane::render_decompile_pane,
    disasm_pane::render_disasm_pane, proposal_drawer::render_proposal_drawer,
    sidebar::render_sidebar, titlebar,
};
use crate::worker::{FunctionAnalysisSnapshot, WorkerHandle};

const DEFAULT_DISASM_LIMIT: usize = 256;
const UNBOUNDED_DISASM_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputFocus {
    Workspace,
    SidebarFilter,
    CommandPalette,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecompileMode {
    Raw,
    Annotated,
}

#[derive(Clone, Debug)]
pub enum PaletteAction {
    JumpToAddress(u64),
    ToggleDecompileMode,
    ReDecompile,
    OpenBinary,
    ToggleProposalsDrawer,
    ToggleUnboundedDisasm,
    Undo,
    Redo,
    RefreshDb,
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    pub action: PaletteAction,
}

pub struct MirageWorkspace {
    tools: tools::Tools,
    worker: WorkerHandle,
    focus_handle: FocusHandle,
    input_focus: InputFocus,

    pub sidebar_scroll: UniformListScrollHandle,
    pub disasm_scroll: UniformListScrollHandle,
    pub decompile_scroll: ScrollHandle,

    pub binary_info: Option<BinaryInfo>,
    pub db_path: Option<PathBuf>,
    pub functions: Vec<FunctionInfo>,
    pub filtered_functions: Vec<usize>,
    pub call_graph: CallGraph,
    pub annotations: ProjectAnnotations,
    pub pending_proposals: Vec<EditEntry>,
    pub edit_log_count: usize,

    pub selected_addr: Option<u64>,
    pub selected_insn_addr: Option<u64>,
    pub active_analysis: Option<FunctionAnalysisSnapshot>,
    pub decompile_mode: DecompileMode,
    pub show_proposals_drawer: bool,
    pub show_heuristics: bool,
    pub unbounded_disasm: bool,

    pub sidebar_query: String,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_selected: usize,

    pub loading_label: Option<String>,
    pub status_banner: Option<String>,

    analysis_generation: u64,
    initial_db_path: Option<PathBuf>,
}

impl MirageWorkspace {
    pub fn new(
        worker: WorkerHandle,
        initial_binary: Option<PathBuf>,
        initial_db: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        let mut ws = Self {
            tools: tools::Tools::new(),
            worker,
            focus_handle,
            input_focus: InputFocus::Workspace,
            sidebar_scroll: UniformListScrollHandle::new(),
            disasm_scroll: UniformListScrollHandle::new(),
            decompile_scroll: ScrollHandle::new(),
            binary_info: None,
            db_path: initial_db.clone(),
            functions: Vec::new(),
            filtered_functions: Vec::new(),
            call_graph: CallGraph::default(),
            annotations: ProjectAnnotations::default(),
            pending_proposals: Vec::new(),
            edit_log_count: 0,
            selected_addr: None,
            selected_insn_addr: None,
            active_analysis: None,
            decompile_mode: DecompileMode::Annotated,
            show_proposals_drawer: false,
            show_heuristics: true,
            unbounded_disasm: false,
            sidebar_query: String::new(),
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            loading_label: None,
            status_banner: None,
            analysis_generation: 0,
            initial_db_path: initial_db,
        };

        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        #[cfg(debug_assertions)]
        script::start(window, cx);
        ws.start_db_poll_loop(cx);
        if let Some(path) = initial_binary {
            ws.open_binary_path(path, cx);
        }
        ws
    }

    pub fn is_sidebar_filter_focused(&self) -> bool {
        self.input_focus == InputFocus::SidebarFilter
    }

    fn start_db_poll_loop(&mut self, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let project = this.update(cx, |view, _cx| {
                    (view.binary_info.is_some() && !view.tools.opening)
                        .then_some(view.tools.project)
                });
                let Ok(project) = project else { break };
                let Some(project) = project else {
                    continue;
                };
                let worker_ref = worker.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { worker_ref.refresh_db() })
                    .await;
                let Ok(snapshot) = res else {
                    continue;
                };
                let keep_going = this
                    .update(cx, |view, cx| {
                        if project != view.tools.project {
                            return;
                        }
                        let changed = view.pending_proposals != snapshot.pending_proposals
                            || view.annotations != snapshot.annotations
                            || view.edit_log_count != snapshot.edit_log_count;
                        if changed {
                            let prev_pending = view.pending_proposals.len();
                            view.annotations = snapshot.annotations;
                            view.pending_proposals = snapshot.pending_proposals;
                            view.edit_log_count = snapshot.edit_log_count;
                            if view.pending_proposals.len() > prev_pending {
                                view.show_proposals_drawer = true;
                                view.status_banner = Some(format!(
                                    "{} pending agent proposal(s)",
                                    view.pending_proposals.len()
                                ));
                            }
                            view.recompute_filtered_functions();
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn open_binary_dialog(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.open_binary_path(path, cx);
            });
        })
        .detach();
    }

    pub fn open_binary_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        if self.tools.opening {
            return;
        }
        self.tools.opening = true;
        self.tools.prefix.clear();
        self.tools.project += 1;
        self.tools.panel = None;
        self.close_palette(cx);
        self.analysis_generation += 1;
        let db_path = self.initial_db_path.take();
        let file_label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        self.loading_label = Some(format!("Loading {file_label}..."));
        self.status_banner = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.load_binary(path, db_path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.tools.opening = false;
                view.loading_label = None;
                match result {
                    Ok(snapshot) => {
                        let first_addr = snapshot
                            .functions
                            .iter()
                            .find(|f| f.name.contains("main"))
                            .or_else(|| snapshot.functions.first())
                            .map(|f| f.address);
                        view.tools.history.clear();
                        view.tools.forward.clear();
                        view.tools.marks.clear();
                        view.tools.instruction_mode = false;
                        view.tools.split = 0;
                        view.show_proposals_drawer = false;
                        view.binary_info = Some(snapshot.info);
                        view.db_path = Some(snapshot.db_path);
                        view.functions = snapshot.functions;
                        view.call_graph = snapshot.call_graph;
                        view.annotations = snapshot.annotations;
                        view.pending_proposals = snapshot.pending_proposals;
                        view.edit_log_count = snapshot.edit_log_count;
                        if !view.pending_proposals.is_empty() {
                            view.show_proposals_drawer = true;
                        }
                        view.sidebar_query.clear();
                        view.recompute_filtered_functions();
                        view.selected_addr = None;
                        view.selected_insn_addr = None;
                        view.active_analysis = None;
                        if let Some(addr) = first_addr {
                            view.select_function(addr, cx);
                        }
                    }
                    Err(err) => {
                        view.binary_info = None;
                        view.selected_addr = None;
                        view.active_analysis = None;
                        view.selected_insn_addr = None;
                        view.functions.clear();
                        view.filtered_functions.clear();
                        view.pending_proposals.clear();
                        view.call_graph = Default::default();
                        view.annotations = Default::default();
                        view.tools.history.clear();
                        view.tools.forward.clear();
                        view.tools.marks.clear();
                        view.edit_log_count = 0;
                        view.db_path = None;
                        view.error(format!("Load error: {err}"), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn recompute_filtered_functions(&mut self) {
        let query = self.sidebar_query.trim();
        if query.is_empty() {
            self.filtered_functions = (0..self.functions.len()).collect();
            return;
        }
        let mut ranked: Vec<(i32, usize)> = self
            .functions
            .iter()
            .enumerate()
            .filter_map(|(ix, func)| {
                let alias = self
                    .annotations
                    .renames
                    .get(&func.address)
                    .map(String::as_str);
                let addr_str = format!("{:#x}", func.address);
                let best = [
                    fuzzy_match(query, &func.name),
                    alias.and_then(|a| fuzzy_match(query, a)),
                    fuzzy_match(query, &addr_str),
                ]
                .into_iter()
                .flatten()
                .map(|m| m.score)
                .max()?;
                Some((best, ix))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        self.filtered_functions = ranked.into_iter().map(|(_, ix)| ix).collect();
    }

    pub fn select_function(&mut self, addr: u64, cx: &mut Context<Self>) {
        if self.tools.opening {
            return;
        }
        if let Some(old) = self.selected_addr
            && old != addr
        {
            self.tools.history.push(old);
            self.tools.forward.clear()
        }
        self.active_analysis = None;
        self.decompile_scroll.set_offset(Default::default());
        self.selected_addr = Some(addr);
        self.selected_insn_addr = Some(addr);
        self.analysis_generation = self.analysis_generation.wrapping_add(1);
        let generation = self.analysis_generation;
        let limit = if self.unbounded_disasm {
            UNBOUNDED_DISASM_LIMIT
        } else {
            DEFAULT_DISASM_LIMIT
        };
        let unbounded = self.unbounded_disasm;
        let worker = self.worker.clone();
        self.loading_label = Some(format!("Analyzing {addr:#x}..."));

        if let Some(pos) = self
            .filtered_functions
            .iter()
            .position(|&ix| self.functions.get(ix).is_some_and(|f| f.address == addr))
        {
            self.sidebar_scroll
                .scroll_to_item(pos, ScrollStrategy::Center);
        }
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.inspect_function(addr, limit, unbounded) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.analysis_generation != generation {
                    return;
                }
                view.loading_label = None;
                match result {
                    Ok(snapshot) => {
                        view.selected_insn_addr = snapshot.instructions.first().map(|i| i.address);
                        view.active_analysis = Some(snapshot);
                        view.disasm_scroll.scroll_to_item(0, ScrollStrategy::Top);
                    }
                    Err(err) => {
                        view.status_banner = Some(format!("Analysis error @ {addr:#x}: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_instruction(&mut self, addr: u64, cx: &mut Context<Self>) {
        self.tools.instruction_mode = true;
        self.selected_insn_addr = Some(addr);
        cx.notify();
    }

    pub fn set_decompile_mode(&mut self, mode: DecompileMode, cx: &mut Context<Self>) {
        self.decompile_mode = mode;
        cx.notify();
    }

    pub fn toggle_decompile_mode(&mut self, cx: &mut Context<Self>) {
        self.decompile_mode = match self.decompile_mode {
            DecompileMode::Raw => DecompileMode::Annotated,
            DecompileMode::Annotated => DecompileMode::Raw,
        };
        cx.notify();
    }

    pub fn toggle_heuristics(&mut self, cx: &mut Context<Self>) {
        self.show_heuristics = !self.show_heuristics;
        cx.notify();
    }

    pub fn toggle_unbounded_disasm(&mut self, cx: &mut Context<Self>) {
        self.unbounded_disasm = !self.unbounded_disasm;
        if let Some(addr) = self.selected_addr {
            self.select_function(addr, cx);
        } else {
            cx.notify();
        }
    }

    pub fn re_decompile_active(&mut self, cx: &mut Context<Self>) {
        let Some(addr) = self.selected_addr else {
            return;
        };
        self.analysis_generation = self.analysis_generation.wrapping_add(1);
        let generation = self.analysis_generation;
        let worker = self.worker.clone();
        self.loading_label = Some(format!("Re-decompiling {addr:#x}..."));
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.re_decompile(addr) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.analysis_generation != generation {
                    return;
                }
                view.loading_label = None;
                match result {
                    Ok(snapshot) => {
                        view.active_analysis = Some(snapshot);
                        view.status_banner = Some(format!("Re-decompiled {addr:#x}"));
                    }
                    Err(err) => {
                        view.status_banner = Some(format!("Decompile failed: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_proposals_drawer(&mut self, cx: &mut Context<Self>) {
        self.show_proposals_drawer = !self.show_proposals_drawer;
        cx.notify();
    }

    pub fn accept_proposal(&mut self, edit_id: i64, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        let active = self.selected_addr;
        self.loading_label = Some("Applying proposal...".to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.accept_proposal(edit_id, active) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading_label = None;
                match result {
                    Ok(snap) => view.apply_mutation_snapshot(snap),
                    Err(err) => view.status_banner = Some(format!("Accept failed: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reject_proposal(&mut self, edit_id: i64, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.reject_proposal(edit_id) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(db) => {
                        view.annotations = db.annotations;
                        view.pending_proposals = db.pending_proposals;
                        view.edit_log_count = db.edit_log_count;
                        view.status_banner = Some("Rejected proposal".to_string());
                    }
                    Err(err) => view.status_banner = Some(format!("Reject failed: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn undo_last_edit(&mut self, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        let active = self.selected_addr;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.undo(active) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(snap) => view.apply_mutation_snapshot(snap),
                    Err(err) => view.status_banner = Some(format!("Undo failed: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn redo_last_edit(&mut self, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        let active = self.selected_addr;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.redo(active) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(snap) => view.apply_mutation_snapshot(snap),
                    Err(err) => view.status_banner = Some(format!("Redo failed: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_db_now(&mut self, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.refresh_db() })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(db) => {
                        view.annotations = db.annotations;
                        view.pending_proposals = db.pending_proposals;
                        view.edit_log_count = db.edit_log_count;
                        view.recompute_filtered_functions();
                        view.status_banner = Some(format!(
                            "Refreshed SQLite ({} pending)",
                            view.pending_proposals.len()
                        ));
                    }
                    Err(err) => view.status_banner = Some(format!("Refresh failed: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_mutation_snapshot(&mut self, snap: crate::worker::ProposalMutationSnapshot) {
        self.annotations = snap.db_state.annotations;
        self.pending_proposals = snap.db_state.pending_proposals;
        self.edit_log_count = snap.db_state.edit_log_count;
        self.functions = snap.functions;
        self.recompute_filtered_functions();
        if let Some(analysis) = snap.refreshed_analysis
            && self.selected_addr == Some(analysis.addr)
        {
            self.active_analysis = Some(analysis);
        }
        self.status_banner = Some(snap.status_message);
    }

    pub fn focus_sidebar_filter(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.input_focus = InputFocus::SidebarFilter;
        cx.notify();
    }

    pub fn clear_sidebar_filter(&mut self, cx: &mut Context<Self>) {
        self.sidebar_query.clear();
        self.recompute_filtered_functions();
        cx.notify();
    }

    pub fn open_palette(&mut self, cx: &mut Context<Self>) {
        self.tools.panel = None;
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.input_focus = InputFocus::CommandPalette;
        cx.notify();
    }

    pub fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette_open = false;
        self.input_focus = InputFocus::Workspace;
        cx.notify();
    }

    pub fn palette_items(&self) -> Vec<PaletteItem> {
        let q = self.palette_query.trim();
        let mut items = Vec::new();

        if let Some(addr) = parse_hex_or_addr(q) {
            items.push(PaletteItem {
                label: format!("Jump to address {addr:#x}"),
                detail: "hex".to_string(),
                action: PaletteAction::JumpToAddress(addr),
            });
        }

        let commands = [
            (
                "Toggle Raw / Annotated C",
                "Cmd+Shift+A",
                PaletteAction::ToggleDecompileMode,
            ),
            (
                "Re-decompile Current Function",
                "Cmd+Shift+R",
                PaletteAction::ReDecompile,
            ),
            ("Open Binary...", "Cmd+O", PaletteAction::OpenBinary),
            (
                "Toggle Proposals Drawer",
                "Cmd+J",
                PaletteAction::ToggleProposalsDrawer,
            ),
            (
                "Toggle Linear Disasm Expansion",
                "expand",
                PaletteAction::ToggleUnboundedDisasm,
            ),
            ("Undo Last Edit", "Cmd+Z", PaletteAction::Undo),
            ("Redo Last Edit", "Cmd+Shift+Z", PaletteAction::Redo),
            (
                "Refresh Proposals from SQLite",
                "poll",
                PaletteAction::RefreshDb,
            ),
        ];

        for (label, detail, action) in commands {
            if fuzzy_match(q, label).is_some() || fuzzy_match(q, detail).is_some() {
                items.push(PaletteItem {
                    label: label.to_string(),
                    detail: detail.to_string(),
                    action,
                });
            }
        }

        let mut fn_hits: Vec<(i32, PaletteItem)> = self
            .functions
            .iter()
            .filter_map(|func| {
                let display = self
                    .annotations
                    .renames
                    .get(&func.address)
                    .cloned()
                    .unwrap_or_else(|| func.name.clone());
                let addr_str = format!("{:#x}", func.address);
                let best = [
                    fuzzy_match(q, &display),
                    fuzzy_match(q, &func.name),
                    fuzzy_match(q, &addr_str),
                ]
                .into_iter()
                .flatten()
                .map(|m| m.score)
                .max()?;
                Some((
                    best,
                    PaletteItem {
                        label: display,
                        detail: addr_str,
                        action: PaletteAction::JumpToAddress(func.address),
                    },
                ))
            })
            .collect();
        fn_hits.sort_by(|a, b| b.0.cmp(&a.0));
        items.extend(fn_hits.into_iter().take(24).map(|(_, item)| item));
        items
    }

    pub fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(cx);
        match action {
            PaletteAction::JumpToAddress(addr) => self.select_function(addr, cx),
            PaletteAction::ToggleDecompileMode => self.toggle_decompile_mode(cx),
            PaletteAction::ReDecompile => self.re_decompile_active(cx),
            PaletteAction::OpenBinary => self.open_binary_dialog(cx),
            PaletteAction::ToggleProposalsDrawer => self.toggle_proposals_drawer(cx),
            PaletteAction::ToggleUnboundedDisasm => self.toggle_unbounded_disasm(cx),
            PaletteAction::Undo => self.undo_last_edit(cx),
            PaletteAction::Redo => self.redo_last_edit(cx),
            PaletteAction::RefreshDb => self.refresh_db_now(cx),
        }
    }

    fn step_selected_function(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered_functions.is_empty() {
            return;
        }
        let current = self
            .selected_addr
            .and_then(|addr| {
                self.filtered_functions
                    .iter()
                    .position(|&ix| self.functions.get(ix).is_some_and(|f| f.address == addr))
            })
            .unwrap_or(0);
        let next = (current as isize)
            .saturating_add(delta)
            .clamp(0, (self.filtered_functions.len() - 1) as isize) as usize;
        if let Some(&fn_ix) = self.filtered_functions.get(next)
            && let Some(func) = self.functions.get(fn_ix)
        {
            self.select_function(func.address, cx);
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.opening || self.tools_key(event, cx) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let cmd_or_ctrl = mods.platform || mods.control;

        if cmd_or_ctrl && key.eq_ignore_ascii_case("k") {
            if self.palette_open {
                self.close_palette(cx);
            } else {
                self.open_palette(cx);
            }
            return;
        }
        if cmd_or_ctrl && key.eq_ignore_ascii_case("o") {
            self.open_binary_dialog(cx);
            return;
        }
        if cmd_or_ctrl && mods.shift && key.eq_ignore_ascii_case("a") {
            self.toggle_decompile_mode(cx);
            return;
        }
        if cmd_or_ctrl && mods.shift && key.eq_ignore_ascii_case("r") {
            self.re_decompile_active(cx);
            return;
        }
        if cmd_or_ctrl && key.eq_ignore_ascii_case("j") {
            self.toggle_proposals_drawer(cx);
            return;
        }
        if cmd_or_ctrl && mods.shift && key.eq_ignore_ascii_case("z") {
            self.redo_last_edit(cx);
            return;
        }
        if cmd_or_ctrl && key.eq_ignore_ascii_case("z") {
            self.undo_last_edit(cx);
            return;
        }
        if cmd_or_ctrl && key.eq_ignore_ascii_case("p") {
            self.focus_sidebar_filter(cx);
            return;
        }

        match self.input_focus {
            InputFocus::CommandPalette => match key {
                "escape" => self.close_palette(cx),
                "backspace" => {
                    self.palette_query.pop();
                    self.palette_selected = 0;
                    cx.notify();
                }
                "up" => {
                    self.palette_selected = self.palette_selected.saturating_sub(1);
                    cx.notify();
                }
                "down" => {
                    let max_ix = self.palette_items().len().saturating_sub(1);
                    self.palette_selected = (self.palette_selected + 1).min(max_ix);
                    cx.notify();
                }
                "enter" => {
                    let items = self.palette_items();
                    if let Some(item) = items
                        .get(self.palette_selected.min(items.len().saturating_sub(1)))
                        .cloned()
                    {
                        self.execute_palette_action(item.action, window, cx);
                    }
                }
                _ if !cmd_or_ctrl && !mods.alt => {
                    if let Some(ch) = &event.keystroke.key_char {
                        self.palette_query.push_str(ch);
                        self.palette_selected = 0;
                        cx.notify();
                    }
                }
                _ => {}
            },
            InputFocus::SidebarFilter => match key {
                "enter" => {
                    self.input_focus = InputFocus::Workspace;
                    if let Some(&ix) = self.filtered_functions.first() {
                        self.select_function(self.functions[ix].address, cx)
                    }
                    cx.notify()
                }
                "escape" => {
                    self.input_focus = InputFocus::Workspace;
                    cx.notify();
                }
                "backspace" => {
                    self.sidebar_query.pop();
                    self.recompute_filtered_functions();
                    cx.notify();
                }
                "up" => self.step_selected_function(-1, cx),
                "down" => self.step_selected_function(1, cx),
                _ if !cmd_or_ctrl && !mods.alt => {
                    if let Some(ch) = &event.keystroke.key_char {
                        self.sidebar_query.push_str(ch);
                        self.recompute_filtered_functions();
                        cx.notify();
                    }
                }
                _ => {}
            },
            InputFocus::Workspace => match key {
                "/" if !cmd_or_ctrl && !mods.alt => self.focus_sidebar_filter(cx),

                "escape" => {
                    if self.show_proposals_drawer {
                        self.show_proposals_drawer = false;
                        cx.notify();
                    }
                }
                _ => {}
            },
        }
    }

    fn render_top_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let binary_name = self
            .binary_info
            .as_ref()
            .and_then(|info| {
                std::path::Path::new(&info.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "No binary".to_string());

        let active_fn_label = self.selected_addr.map(|addr| {
            self.annotations
                .renames
                .get(&addr)
                .cloned()
                .or_else(|| {
                    self.functions
                        .iter()
                        .find(|f| f.address == addr)
                        .map(|f| f.name.clone())
                })
                .unwrap_or_else(|| format!("{addr:#x}"))
        });

        let badge_text = self
            .binary_info
            .as_ref()
            .map(|info| format!("{:?} · {:?}", info.format, info.arch));
        let pending_count = self.pending_proposals.len();

        titlebar::draggable(div().id("titlebar"))
            .h(px(titlebar::HEIGHT))
            .w_full()
            .flex_none()
            .bg(theme::bg_titlebar())
            .border_b_1()
            .border_color(theme::border_subtle())
            .pl(titlebar::leading_inset(window))
            .when(cfg!(target_os = "macos"), |el| el.pr_3())
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            // Breadcrumb
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(crate::art::orb(18., 1.5, 0.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child("Mirage"),
                    )
                    .child(div().text_xs().text_color(theme::text_muted()).child("/"))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_secondary())
                            .child(binary_name),
                    )
                    .when_some(active_fn_label, |el, label| {
                        el.child(div().text_xs().text_color(theme::text_muted()).child("/"))
                            .child(
                                div()
                                    .truncate()
                                    .font_family(theme::FONT_MONO)
                                    .text_xs()
                                    .text_color(theme::text_primary())
                                    .child(label),
                            )
                    })
                    .when_some(badge_text, |el, text| {
                        el.child(
                            div()
                                .flex_none()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(theme::bg_elevated())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child(text),
                        )
                    }),
            )
            // Right action pills
            .child(
                div()
                    .flex()
                    .h_full()
                    .items_center()
                    .gap_1p5()
                    .flex_none()
                    .when_some(self.loading_label.clone(), |el, msg| {
                        el.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(theme::accent_soft())
                                .text_xs()
                                .text_color(theme::accent())
                                .child(msg),
                        )
                    })
                    .when_some(self.status_banner.clone(), |el, msg| {
                        if self.loading_label.is_some() {
                            el
                        } else {
                            el.child(
                                div()
                                    .max_w(px(220.0))
                                    .truncate()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(theme::bg_elevated())
                                    .text_xs()
                                    .text_color(theme::text_secondary())
                                    .child(msg),
                            )
                        }
                    })
                    .child(
                        div()
                            .id("topbar-open")
                            .occlude()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .hover(|s| s.bg(theme::bg_hover()))
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.open_binary_dialog(cx);
                            }))
                            .child("Open"),
                    )
                    .child(
                        div()
                            .id("topbar-proposals")
                            .occlude()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if self.show_proposals_drawer || pending_count > 0 {
                                theme::accent_soft()
                            } else {
                                theme::bg_elevated()
                            })
                            .border_1()
                            .border_color(if pending_count > 0 {
                                theme::border_accent()
                            } else {
                                theme::border_subtle()
                            })
                            .hover(|s| s.bg(theme::bg_hover()))
                            .text_xs()
                            .text_color(if pending_count > 0 {
                                theme::accent()
                            } else {
                                theme::text_secondary()
                            })
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.toggle_proposals_drawer(cx);
                            }))
                            .child(format!("Proposals ({pending_count})")),
                    )
                    .child(
                        div()
                            .id("topbar-palette")
                            .occlude()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .hover(|s| s.bg(theme::bg_hover()))
                            .text_xs()
                            .font_family(theme::FONT_MONO)
                            .text_color(theme::text_secondary())
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.open_palette(cx);
                            }))
                            .child(shortcut("K")),
                    )
                    .children(titlebar::window_controls(window, cx)),
            )
    }

    pub fn focus_functions(&mut self) {
        self.tools.instruction_mode = false;
        self.input_focus = InputFocus::Workspace;
    }
    fn sample(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let source = crate::paths::bundled_sample()
                        .ok_or_else(|| std::io::Error::other("The sample is not installed"))?;
                    let dir = crate::paths::data_dir().join("Examples");
                    std::fs::create_dir_all(&dir)?;
                    let dest = dir.join("series");
                    if !dest.exists() {
                        std::fs::copy(source, &dest)?;
                    }
                    Ok::<_, std::io::Error>(dest)
                })
                .await;
            let _ = this.update(cx, |v, cx| match result {
                Ok(path) => v.open_binary_path(path, cx),
                Err(e) => v.error(e.to_string(), cx),
            });
        })
        .detach()
    }
    fn render_empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let packaged = crate::paths::bundled_sample().is_some();
        let vim = self.tools.settings.vim;
        div()
            .flex_1()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(crate::art::orb(144., 3., 0.))
            .child(
                div()
                    .mt_2()
                    .text_size(px(36.))
                    .font_weight(FontWeight::BOLD)
                    .child("Mirage"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme::text_secondary())
                    .child("Inspect a Mach-O, ELF or PE binary without running it."),
            )
            .child(
                div()
                    .mt_4()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .id("open")
                            .px_4()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(theme::accent())
                            .text_color(theme::accent_ink())
                            .hover(|s| s.opacity(0.88))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Open binary     {}", shortcut("O")))
                            .on_click(cx.listener(|v, _, _, cx| v.open_binary_dialog(cx))),
                    )
                    .when(packaged, |el| {
                        el.child(
                            div()
                                .id("example")
                                .px_4()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(theme::bg_elevated())
                                .hover(|s| s.bg(theme::bg_hover()))
                                .text_sm()
                                .child("Explore sample   →")
                                .on_click(cx.listener(|v, _, _, cx| v.sample(cx))),
                        )
                    }),
            )
            .child(
                div()
                    .mt_5()
                    .w(px(340.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .border_t_1()
                    .border_color(theme::border_subtle())
                    .pt_4()
                    .children(
                        [
                            (
                                "Find files",
                                if vim { "Space  f  f" } else { "Files" },
                                tools::Panel::Files,
                            ),
                            ("Keyboard shortcuts", "?", tools::Panel::Help),
                            ("Settings and AI models", "⌘ ,", tools::Panel::Settings),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (label, key, p))| {
                            div()
                                .id(("start", i))
                                .flex()
                                .items_center()
                                .justify_between()
                                .cursor_pointer()
                                .text_sm()
                                .text_color(theme::text_secondary())
                                .hover(|s| s.text_color(theme::accent()))
                                .child(label)
                                .child(
                                    div()
                                        .rounded_sm()
                                        .bg(theme::bg_elevated())
                                        .px_2()
                                        .py_0p5()
                                        .font_family(theme::FONT_MONO)
                                        .text_xs()
                                        .text_color(theme::accent())
                                        .child(key),
                                )
                                .on_click(cx.listener(move |v, _, _, cx| v.panel(p, cx)))
                        }),
                    ),
            )
    }
}

impl Render for MirageWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::apply(self.tools.settings.appearance, window.appearance());
        let has_binary = self.binary_info.is_some();
        let show_drawer = self.show_proposals_drawer;
        let palette_open = self.palette_open;

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg_app())
            .text_color(theme::text_primary())
            .font_family(theme::FONT_UI)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(self.render_top_bar(window, cx))
            .when(has_binary, |el| el.child(self.toolbar(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(if !has_binary {
                        self.render_empty_state(cx).into_any_element()
                    } else {
                        div()
                            .size_full()
                            .flex()
                            .child(render_sidebar(self, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h_0()
                                            .w_full()
                                            .flex()
                                            .overflow_hidden()
                                            .when(self.tools.split == 3, |el| {
                                                el.child(self.graph(cx))
                                            })
                                            .when(self.tools.split == 4, |el| {
                                                el.child(self.hex_view(cx))
                                            })
                                            .when(matches!(self.tools.split, 0 | 2), |el| {
                                                el.child(render_disasm_pane(self, cx))
                                            })
                                            .when(matches!(self.tools.split, 0 | 1), |el| {
                                                el.child(render_decompile_pane(self, cx))
                                            }),
                                    )
                                    .when(show_drawer, |el| {
                                        el.child(render_proposal_drawer(self, cx))
                                    }),
                            )
                            .into_any_element()
                    }),
            )
            .when(self.tools.opening, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(theme::palette_backdrop())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.loading_label.clone().unwrap_or_default()),
                )
            })
            .child(self.status())
            .when(self.tools.panel.is_some(), |el| el.child(self.dialog(cx)))
            .when(palette_open, |el| {
                el.child(render_command_palette(self, cx))
            })
    }
}

fn parse_hex_or_addr(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        && !hex.is_empty()
    {
        return u64::from_str_radix(hex, 16).ok();
    }
    None
}

/// A platform shortcut as the user would press it: `⌘K` on macOS, `Ctrl K` elsewhere.
pub fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl {key}")
    }
}
