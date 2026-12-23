use super::*;
use crate::assistant::{NAMES, Settings};
use gpui::ClipboardItem;
use mirage_core::EditKind;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Settings,
    Model,
    Rename,
    Comment,
    Signature,
    Ask,
    Refs,
    Strings,
    Sections,
    Marks,
    Files,
    Find,
    Help,
    Error,
}
use Panel::*;

#[derive(Clone)]
enum Target {
    Function(u64),
    Instruction(u64),
    File(PathBuf),
    Copy(String),
}

#[derive(Default)]
pub(super) struct Tools {
    pub settings: Settings,
    pub panel: Option<Panel>,
    pub prefix: String,
    pub history: Vec<u64>,
    pub forward: Vec<u64>,
    pub marks: Vec<u64>,
    pub busy: bool,
    pub project: u64,
    pub opening: bool,
    pub split: u8,
    query: String,
    rows: Vec<(String, Target)>,
    index: usize,
    message: String,
    pub instruction_mode: bool,
}

fn index_files(path: PathBuf, strings: bool) -> std::io::Result<Vec<(String, Target)>> {
    let mut rows = Vec::new();
    if strings {
        use std::io::{BufReader, Read};
        let reader = BufReader::new(std::fs::File::open(path)?);
        let mut word = String::new();
        let mut start = 0;
        for (i, b) in reader.bytes().chain(std::iter::once(Ok(0))).enumerate() {
            let b = b?;
            if b.is_ascii_graphic() || b == 32 {
                if word.is_empty() {
                    start = i
                }
                if word.len() < 256 {
                    word.push(b as char)
                }
            } else {
                if word.len() >= 5 {
                    rows.push((
                        format!("{start:08x}   {word}"),
                        Target::Copy(std::mem::take(&mut word)),
                    ));
                    if rows.len() == 25000 {
                        break;
                    }
                }
                word.clear()
            }
        }
    } else {
        for entry in std::fs::read_dir(path)?.flatten().take(25000) {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with('.') && !name.contains(".mirage.sqlite") && entry.path().is_file()
            {
                rows.push((name, Target::File(entry.path())))
            }
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
    }
    Ok(rows)
}

impl MirageWorkspace {
    fn label(&self, a: u64) -> String {
        let name = self.annotations.renames.get(&a).or_else(|| {
            self.functions
                .iter()
                .find(|f| f.address == a)
                .map(|f| &f.name)
        });
        format!("{a:#012x}   {}", name.map(String::as_str).unwrap_or(""))
    }
    pub(super) fn error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.tools.message = msg;
        self.panel(Error, cx);
    }
    pub(super) fn panel(&mut self, p: Panel, cx: &mut Context<Self>) {
        self.tools.prefix.clear();
        self.input_focus = InputFocus::Workspace;
        self.palette_open = false;
        self.tools.query.clear();
        self.tools.index = 0;
        self.tools.rows.clear();
        self.tools.panel = Some(p);
        cx.notify();
        if matches!(p, Settings | Help | Error) {
            return;
        }
        if p == Model {
            self.tools.query = self.tools.settings.models[self.tools.settings.provider].clone();
            return;
        }
        if p == Files || p == Strings {
            let path = self.binary_info.as_ref().map(|b| PathBuf::from(&b.path));
            let root = if p == Files {
                path.and_then(|f| f.parent().map(|v| v.to_path_buf()))
                    .unwrap_or_else(|| {
                        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                            .join("Downloads")
                    })
            } else if let Some(path) = path {
                path
            } else {
                self.tools.panel = None;
                self.open_binary_dialog(cx);
                return;
            };
            self.tools.message = format!("Searching {}", root.display());
            let project = self.tools.project;
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { index_files(root, p == Strings) })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if v.tools.project != project || v.tools.panel != Some(p) {
                        return;
                    }
                    match result {
                        Ok(rows) => {
                            v.tools.message = format!("{} entries", rows.len());
                            v.tools.rows = rows;
                        }
                        Err(e) => v.tools.message = e.to_string(),
                    }
                    cx.notify()
                });
            })
            .detach();
            return;
        }
        let Some(a) = self.selected_addr else {
            self.tools.panel = None;
            self.status_banner = Some("Open a binary first".into());
            return;
        };
        self.tools.rows = match p {
            Refs => self
                .call_graph
                .edges
                .iter()
                .filter(|e| e.caller == a || e.callee == a)
                .map(|e| {
                    let (direction, addr) = if e.caller == a {
                        ("To  ", e.callee)
                    } else {
                        ("From", e.caller)
                    };
                    (
                        format!("{direction}  {}    at {:#x}", self.label(addr), e.call_site),
                        Target::Function(addr),
                    )
                })
                .collect(),
            Marks => self
                .tools
                .marks
                .iter()
                .map(|&a| (self.label(a), Target::Function(a)))
                .collect(),
            Sections => self
                .binary_info
                .iter()
                .flat_map(|b| &b.sections)
                .map(|s| {
                    let label = format!(
                        "{:#012x}    {}{}{}    {:>9} B    {}",
                        s.address,
                        if s.is_readable { "r" } else { "-" },
                        if s.is_writable { "w" } else { "-" },
                        if s.is_executable { "x" } else { "-" },
                        s.size,
                        s.name
                    );
                    (
                        label,
                        if s.is_executable {
                            Target::Function(s.address)
                        } else {
                            Target::Copy(format!("{:#x}", s.address))
                        },
                    )
                })
                .collect(),
            Find => self
                .active_analysis
                .iter()
                .flat_map(|a| &a.instructions)
                .map(|i| {
                    (
                        format!("{:#012x}   {}   {}", i.address, i.mnemonic, i.operands),
                        Target::Instruction(i.address),
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
    }
    fn results(&self) -> Vec<usize> {
        if self.tools.query.is_empty() {
            return (0..self.tools.rows.len()).collect();
        }
        let mut hits: Vec<_> = self
            .tools
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, (s, _))| fuzzy_match(&self.tools.query, s).map(|m| (-m.score, i)))
            .collect();
        hits.sort_unstable();
        hits.into_iter().map(|(_, i)| i).collect()
    }
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.tools.panel else { return };
        let q = self.tools.query.trim().to_owned();
        if matches!(p, Rename | Comment | Signature) && q.is_empty() {
            return;
        }
        if p == Rename && (q.contains(char::is_whitespace) || q.len() > 256) {
            self.error("Choose a name without spaces, up to 256 bytes.".into(), cx);
            return;
        }
        self.tools.panel = None;
        cx.notify();
        if p == Model {
            self.tools.settings.models[self.tools.settings.provider] = q;
            self.save_settings(cx);
            self.panel(Settings, cx);
            return;
        }
        if matches!(p, Files | Strings | Sections | Refs | Find | Marks) {
            let Some(&ix) = self.results().get(self.tools.index) else {
                self.tools.panel = Some(p);
                return;
            };
            match self.tools.rows[ix].1.clone() {
                Target::Function(a) => self.select_function(a, cx),
                Target::Instruction(a) => self.goto_line(ix, a, cx),
                Target::File(path) => self.open_binary_path(path, cx),
                Target::Copy(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.status_banner = Some("Copied".into());
                }
            }
            return;
        }
        let Some(addr) = self.selected_addr else {
            return;
        };
        let project = self.tools.project;
        if p == Ask {
            if self.tools.busy {
                return;
            }
            let (Some(db), Some(info), Some(analysis)) = (
                &self.db_path,
                &self.binary_info,
                self.active_analysis.as_ref().filter(|a| a.addr == addr),
            ) else {
                self.error("Wait for analysis to finish.".into(), cx);
                return;
            };
            let (db, hash, code) = (db.clone(), info.binary_hash.clone(), analysis.raw_c.clone());
            let settings = self.tools.settings.clone();
            self.tools.busy = true;
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        settings.propose(
                            db,
                            hash,
                            addr,
                            code,
                            if q.is_empty() {
                                "Summarize behavior and parameters".to_string()
                            } else {
                                q
                            },
                        )
                    })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    v.tools.busy = false;
                    if project != v.tools.project {
                        cx.notify();
                        return;
                    }
                    match result {
                        Ok(()) => {
                            v.show_proposals_drawer = true;
                            v.refresh_db_now(cx)
                        }
                        Err(e) => v.error(format!("{e:#}"), cx),
                    }
                });
            })
            .detach();
        } else if matches!(p, Rename | Comment | Signature) {
            let (kind, target) = match p {
                Rename => (EditKind::Rename, addr),
                Signature => (EditKind::FunctionSignature, addr),
                _ => (EditKind::Comment, self.selected_insn_addr.unwrap_or(addr)),
            };
            let worker = self.worker.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { worker.human_edit(target, kind, q) })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if project != v.tools.project {
                        return;
                    }
                    match result {
                        Ok(s) => v.apply_mutation_snapshot(s),
                        Err(e) => v.error(e, cx),
                    }
                    cx.notify()
                });
            })
            .detach()
        }
    }
    fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.tools.settings.save() {
            self.error(e.to_string(), cx)
        }
        cx.notify()
    }
    fn configure(&mut self, i: usize, cx: &mut Context<Self>) {
        match i {
            0 => self.tools.settings.vim = !self.tools.settings.vim,
            1..=3 => self.tools.settings.provider = i - 1,
            4 => {
                self.panel(Model, cx);
                return;
            }
            _ => {
                self.panel(Help, cx);
                return;
            }
        }
        self.save_settings(cx);
    }
    fn goto_line(&mut self, i: usize, a: u64, cx: &mut Context<Self>) {
        self.tools.instruction_mode = true;
        self.select_instruction(a, cx);
        self.disasm_scroll.scroll_to_item(i, ScrollStrategy::Center);
    }
    fn move_by(&mut self, d: isize, cx: &mut Context<Self>) {
        if !self.tools.instruction_mode {
            self.step_selected_function(d, cx);
            return;
        }
        if let Some(a) = &self.active_analysis
            && !a.instructions.is_empty()
        {
            let i = a
                .instructions
                .iter()
                .position(|i| Some(i.address) == self.selected_insn_addr)
                .unwrap_or(0);
            let j = i.saturating_add_signed(d).min(a.instructions.len() - 1);
            self.goto_line(j, a.instructions[j].address, cx)
        }
    }
    fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        let dest = if forward {
            self.tools.forward.pop()
        } else {
            self.tools.history.pop()
        };
        if let Some(a) = dest {
            if let Some(old) = self.selected_addr.take() {
                if forward {
                    self.tools.history.push(old)
                } else {
                    self.tools.forward.push(old)
                }
            }
            self.select_function(a, cx)
        }
    }
    fn mark(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = self.selected_addr {
            if let Some(i) = self.tools.marks.iter().position(|x| *x == a) {
                self.tools.marks.remove(i);
                self.status_banner = Some("Bookmark removed".into())
            } else {
                self.tools.marks.push(a);
                self.status_banner = Some("Bookmarked".into())
            }
            cx.notify()
        }
    }
    pub(super) fn tools_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = e.keystroke.key.as_str();
        let m = &e.keystroke.modifiers;
        let cmd = m.platform || m.control;
        if let Some(p) = self.tools.panel {
            match k {
                "escape" => self.tools.panel = None,
                "enter" if p == Settings => self.configure(self.tools.index, cx),
                "enter" => self.submit(cx),
                "up" => self.tools.index = self.tools.index.saturating_sub(1),
                "down" => {
                    self.tools.index = (self.tools.index + 1).min(if p == Settings {
                        5
                    } else {
                        self.results().len().saturating_sub(1)
                    })
                }
                _ if matches!(p, Settings | Help | Error) => {}
                _ => {
                    self.tools.index = 0;
                    match k {
                        "backspace" if cmd => self.tools.query.clear(),
                        "backspace" => {
                            self.tools.query.pop();
                        }
                        "v" if cmd => {
                            if let Some(s) = cx.read_from_clipboard().and_then(|i| i.text()) {
                                self.tools
                                    .query
                                    .extend(s.chars().filter(|c| !c.is_control()).take(2000))
                            }
                        }
                        "space" => self.tools.query.push(' '),
                        _ if !cmd => {
                            if let Some(ch) = &e.keystroke.key_char {
                                self.tools.query.push_str(ch)
                            }
                        }
                        _ => {}
                    }
                }
            }
            cx.notify();
            return true;
        }
        if cmd && k == "," {
            self.panel(Settings, cx);
            return true;
        }
        if self.input_focus != InputFocus::Workspace {
            return false;
        }
        let vim = self.tools.settings.vim;
        if vim
            && !cmd
            && !m.alt
            && self.tools.prefix.bytes().all(|b| b.is_ascii_digit())
            && k.len() == 1
            && k.as_bytes()[0].is_ascii_digit()
        {
            if self.tools.prefix.len() < 6 {
                self.tools.prefix.push_str(k)
            }
            cx.notify();
            return true;
        }
        if vim && !self.tools.prefix.is_empty() {
            let prefix = std::mem::take(&mut self.tools.prefix);
            match (prefix.as_str(), k) {
                (digits, "j" | "k") if digits.parse::<isize>().is_ok() => self.move_by(
                    digits.parse::<isize>().unwrap_or(1) * if k == "j" { 1 } else { -1 },
                    cx,
                ),
                ("Space", "f" | "r" | "a" | "b") => self.tools.prefix = format!("Space {k}"),
                ("Space f", "f") => self.panel(Files, cx),
                ("Space f", "s") => self.panel(Strings, cx),
                ("Space f", "g") => self.panel(Find, cx),
                ("Space f", "b") => self.focus_sidebar_filter(cx),
                ("Space r", "r") => self.panel(Rename, cx),
                ("Space a", "a") => self.panel(Ask, cx),
                ("Space b", "b") => self.panel(Marks, cx),
                ("Space", ",") => self.panel(Settings, cx),
                ("g", "g") => self.move_by(-isize::MAX, cx),
                ("y", "y") => {
                    if let Some(a) = self.selected_insn_addr {
                        cx.write_to_clipboard(ClipboardItem::new_string(format!("{a:#x}")));
                        self.status_banner = Some("Address copied".into())
                    }
                }
                _ => {}
            }
            cx.notify();
            return true;
        }
        if m.control && vim {
            match k {
                "d" => self.move_by(15, cx),
                "u" => self.move_by(-15, cx),
                "o" => self.navigate(false, cx),
                "i" => self.navigate(true, cx),
                "r" => self.redo_last_edit(cx),
                _ => return false,
            }
            return true;
        }
        if cmd || m.alt {
            return false;
        }
        match k {
            "space" if vim => self.tools.prefix = "Space".into(),
            "g" | "G" if vim && (m.shift || k == "G") => self.move_by(isize::MAX, cx),
            "g" | "y" if vim => self.tools.prefix = k.into(),
            "j" if vim => self.move_by(1, cx),
            "k" if vim => self.move_by(-1, cx),
            "h" if vim => self.tools.instruction_mode = false,
            "l" if vim => self.tools.instruction_mode = true,
            "u" if vim => self.undo_last_edit(cx),
            "m" if vim => self.mark(cx),
            "down" => self.move_by(1, cx),
            "up" => self.move_by(-1, cx),
            "n" => self.panel(Rename, cx),
            ";" => self.panel(Comment, cx),
            "y" => self.panel(Signature, cx),
            "g" => self.open_palette(cx),
            "x" => self.panel(Refs, cx),
            "a" => self.panel(Ask, cx),
            "f2" => self.layout(3, cx),
            "f4" => self.layout(4, cx),
            "f5" => self.re_decompile_active(cx),
            "tab" => self.tools.split = (self.tools.split + 1) % 3,
            "enter" => {
                if let Some(edge) = self
                    .call_graph
                    .edges
                    .iter()
                    .find(|e| Some(e.call_site) == self.selected_insn_addr)
                {
                    self.select_function(edge.callee, cx)
                } else {
                    self.panel(Refs, cx)
                }
            }
            "escape" if !self.show_proposals_drawer => self.navigate(false, cx),
            "?" => self.panel(Help, cx),
            _ => return false,
        }
        cx.notify();
        true
    }
    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut bar = div()
            .id("tool-strip")
            .overflow_x_scroll()
            .flex()
            .flex_none()
            .items_center()
            .h(px(36.))
            .px_2()
            .gap_1()
            .bg(theme::BG_SIDEBAR)
            .border_b_1()
            .border_color(theme::BORDER_SUBTLE)
            .text_xs();
        for (i, (label, p)) in [
            ("←", Help),
            ("→", Help),
            ("Files", Files),
            ("Jump", Help),
            ("Xrefs", Refs),
            ("Strings", Strings),
            ("Sections", Sections),
            ("★  Marks", Marks),
            ("Find", Find),
            ("Rename", Rename),
            ("Comment", Comment),
            ("Signature", Signature),
            ("Layout", Help),
            (
                if self.tools.busy {
                    "Thinking…"
                } else {
                    "✦  Ask AI"
                },
                Ask,
            ),
            ("Graph", Help),
            ("Hex", Help),
            ("Copy C", Help),
            ("Settings", Settings),
            ("?", Help),
        ]
        .into_iter()
        .enumerate()
        {
            if self.binary_info.is_none() && !matches!(i, 2 | 17 | 18) {
                continue;
            }
            if matches!(i, 4 | 9 | 12 | 14 | 17) {
                bar = bar.child(
                    div()
                        .flex_none()
                        .mx_1()
                        .w(px(1.))
                        .h(px(14.))
                        .bg(theme::BORDER_SUBTLE),
                )
            }
            let active = matches!((i, self.tools.split), (14, 3) | (15, 4) | (12, 1 | 2));
            bar = bar.child(
                div()
                    .id(("tool", i))
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if p == Ask {
                        theme::BLUE
                    } else if active {
                        theme::BG_ACTIVE_PILL
                    } else {
                        theme::BG_SIDEBAR
                    })
                    .text_color(if p == Ask || active {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_SECONDARY
                    })
                    .hover(|s| s.bg(theme::BG_HOVER).text_color(theme::TEXT_PRIMARY))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| match i {
                        0 => v.navigate(false, cx),
                        1 => v.navigate(true, cx),
                        3 => v.open_palette(cx),
                        14 => v.layout(3, cx),
                        15 => v.layout(4, cx),
                        16 => {
                            if let Some(a) = &v.active_analysis {
                                cx.write_to_clipboard(ClipboardItem::new_string(a.raw_c.clone()));
                                v.status_banner = Some("Copied C".into());
                                cx.notify()
                            }
                        }
                        12 => {
                            v.tools.split = (v.tools.split + 1) % 3;
                            cx.notify()
                        }
                        _ => v.panel(p, cx),
                    })),
            );
        }
        bar
    }
    pub(super) fn status(&self) -> impl IntoElement {
        let mode = if !self.tools.prefix.is_empty() {
            self.tools.prefix.as_str()
        } else if !self.tools.settings.vim {
            "Standard"
        } else if self.tools.instruction_mode {
            "NORMAL   •   Instructions"
        } else {
            "NORMAL   •   Functions"
        };
        let addr = self
            .selected_insn_addr
            .map(|a| format!("{a:#x}"))
            .unwrap_or_default();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px_3()
            .h(px(25.))
            .bg(theme::BG_SIDEBAR)
            .border_t_1()
            .border_color(theme::BORDER_SUBTLE)
            .text_xs()
            .text_color(theme::TEXT_SECONDARY)
            .child(
                div()
                    .text_color(theme::ACCENT)
                    .child(format!("{mode}     {addr}")),
            )
            .child(format!(
                "{} functions     {} calls     {} bookmarks     {} edits     {}",
                self.functions.len(),
                self.call_graph.edges.len(),
                self.tools.marks.len(),
                self.edit_log_count,
                NAMES[self.tools.settings.provider]
            ))
    }
    pub(super) fn dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.tools.panel.unwrap();
        let settings = &self.tools.settings;
        let provider = NAMES[settings.provider];
        let title = match p {
            Settings => "Settings",
            Model => "Model ID   ·   Leave empty for provider default",
            Ask => "Ask AI   ·   Draft a function comment",
            Rename => "Rename function",
            Signature => "Set function signature",
            Comment => "Comment on instruction",
            Files => "Find files   ·   Current folder or Downloads",
            Strings => "ASCII strings   ·   File offset   /   Enter copies",
            Sections => "Sections   ·   Jump to code or copy data address",
            Find => "Find instruction",
            Refs => "Cross-references   ·   Callers and callees",
            Marks => "Bookmarks   ·   M toggles current function",
            Help => "Keyboard shortcuts",
            Error => "Mirage",
        };
        let mut card = div()
            .id("tool-card")
            .w(px(620.))
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme::BORDER_ACCENT)
            .bg(theme::BG_PANEL)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div().flex().justify_between().child(title).child(
                    div()
                        .text_xs()
                        .text_color(theme::TEXT_MUTED)
                        .child("Esc   Close"),
                ),
            );
        if matches!(p, Help | Error) {
            card=card.child(if p==Help{"⌘O   Open binary     ⌘K   Jump or command     ⌘,   Settings\nN   Rename     ;   Comment     X   References     F5   Decompile\nF2   Calls     F4   Hex     Tab   Layout     Enter   Follow call     Esc   Back\n\nVim mode\nSpace ff   Files     Space fs   Strings     Space fg   Instructions\nSpace rr   Rename     Space aa   Ask AI     Space bb   Bookmarks\nh / l   Functions / instructions     j / k   Next / previous (10j)\ngg / G   First / last     Ctrl-d / Ctrl-u   Half page     /   Filter\nCtrl-o / Ctrl-i   Back / forward     yy   Copy address\nm   Bookmark     u / Ctrl-r   Undo / redo".to_owned()}else{self.tools.message.clone()});
        } else if p == Settings {
            let model = &settings.models[settings.provider];
            for (i, s) in [
                format!(
                    "Vim keybindings     {}",
                    if settings.vim { "On" } else { "Off" }
                ),
                NAMES[0].into(),
                NAMES[1].into(),
                NAMES[2].into(),
                format!(
                    "Model     {}",
                    if model.is_empty() {
                        "Provider default"
                    } else {
                        model
                    }
                ),
                "Keyboard shortcuts".into(),
            ]
            .into_iter()
            .enumerate()
            {
                card = card.child(
                    div()
                        .id(("pref", i))
                        .rounded_md()
                        .p_2()
                        .cursor_pointer()
                        .bg(if self.tools.index == i {
                            theme::BG_ACTIVE_PILL
                        } else {
                            theme::BG_PANEL
                        })
                        .hover(|s| s.bg(theme::BG_HOVER))
                        .child(if i == settings.provider + 1 {
                            format!("✓   {s}")
                        } else {
                            s
                        })
                        .on_click(cx.listener(move |v, _, _, cx| v.configure(i, cx))),
                );
            }
        } else {
            if p == Ask {
                card=card.child(format!("Enter sends your prompt and up to 16,000 characters of decompiled C to {provider}. Leave blank for a summary. Review the result in Proposals."))
            }
            if matches!(p, Rename | Comment | Signature | Ask)
                && let Some(a) = self.selected_addr
            {
                card = card.child(self.label(if p == Comment {
                    self.selected_insn_addr.unwrap_or(a)
                } else {
                    a
                }))
            }
            card = card.child(
                div()
                    .p_2()
                    .bg(theme::BG_APP)
                    .rounded_md()
                    .font_family(theme::FONT_MONO)
                    .truncate()
                    .child(format!("{}▏", self.tools.query)),
            );
            if matches!(p, Files | Strings) {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(theme::TEXT_MUTED)
                        .child(self.tools.message.clone()),
                );
                if p == Files {
                    card = card.child(
                        div()
                            .id("elsewhere")
                            .cursor_pointer()
                            .text_color(theme::ACCENT)
                            .child("Browse other folders…")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tools.panel = None;
                                v.open_binary_dialog(cx);
                                cx.notify()
                            })),
                    )
                }
            }
            let results = self.results();
            if results.is_empty() && matches!(p, Refs | Find | Sections | Marks | Files | Strings) {
                card = card.child("No matches")
            }
            for (i, ix) in results
                .into_iter()
                .enumerate()
                .skip(self.tools.index.saturating_sub(8))
                .take(10)
            {
                card = card.child(
                    div()
                        .id(("hit", i))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .truncate()
                        .font_family(theme::FONT_MONO)
                        .text_xs()
                        .bg(if self.tools.index == i {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_PANEL
                        })
                        .hover(|s| s.bg(theme::BG_HOVER))
                        .child(self.tools.rows[ix].0.clone())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.tools.index = i;
                            v.submit(cx)
                        })),
                )
            }
            card = card.child(
                div()
                    .id("submit")
                    .cursor_pointer()
                    .text_color(theme::ACCENT)
                    .child(if p == Ask {
                        "Send to provider   ↵"
                    } else {
                        "Confirm   ↵"
                    })
                    .on_click(cx.listener(|v, _, _, cx| v.submit(cx))),
            );
        }
        div()
            .id("tools-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::palette_backdrop())
            .flex()
            .items_start()
            .justify_center()
            .pt(px(82.))
            .on_click(cx.listener(|v, _, _, cx| {
                v.tools.panel = None;
                cx.notify()
            }))
            .child(card)
    }
}
impl Tools {
    pub(super) fn new() -> Self {
        Self {
            settings: Settings::load(),
            ..Default::default()
        }
    }
}

impl MirageWorkspace {
    fn layout(&mut self, mode: u8, cx: &mut Context<Self>) {
        self.tools.split = if self.tools.split == mode { 0 } else { mode };
        cx.notify()
    }
    pub(super) fn graph(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let addr = self.selected_addr.unwrap_or_default();
        let mut graph = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .p_4()
            .gap_3()
            .bg(theme::BG_APP);
        for (i, (title, nodes)) in [
            ("Callers", self.call_graph.callers_of(addr)),
            ("Selected function", vec![addr]),
            ("Callees", self.call_graph.callees_of(addr)),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                graph = graph.child(div().text_color(theme::ACCENT).child("→"))
            }
            let mut column = div()
                .id(("nodes", i))
                .flex_1()
                .min_w_0()
                .max_h_full()
                .overflow_y_scroll()
                .text_xs()
                .child(
                    div()
                        .mb_2()
                        .text_color(theme::TEXT_MUTED)
                        .child(format!("{title}   {}", nodes.len())),
                );
            for (j, a) in nodes.into_iter().enumerate() {
                column = column.child(
                    div()
                        .id(("node", j))
                        .mb_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(if i == 1 {
                            theme::ACCENT
                        } else {
                            theme::BORDER_ACCENT
                        })
                        .bg(if i == 1 {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_PANEL
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::BG_HOVER))
                        .font_family(theme::FONT_MONO)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if i == 1 {
                                v.layout(3, cx)
                            } else {
                                v.select_function(a, cx)
                            }
                        }))
                        .child(self.label(a)),
                );
            }
            graph = graph.child(column);
        }
        graph
    }
    pub(super) fn hex_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let bytes: Vec<_> = self
            .active_analysis
            .iter()
            .flat_map(|a| &a.instructions)
            .flat_map(|ins| {
                ins.bytes.iter().enumerate().map(move |(offset, b)| {
                    (ins.address.wrapping_add(offset as u64), *b, ins.address)
                })
            })
            .collect();
        let mut body = div()
            .id("function-hex")
            .flex_1()
            .overflow_y_scroll()
            .bg(theme::BG_PANEL)
            .p_4()
            .text_xs()
            .font_family(theme::FONT_MONO)
            .child(
                div()
                    .mb_3()
                    .text_color(theme::TEXT_SECONDARY)
                    .child(format!(
                        "Decoded bytes   ·   {} B    /    Click a row to show its instruction",
                        bytes.len()
                    )),
            );
        for (i, chunk) in bytes.chunks(16).enumerate() {
            let addr = chunk[0].2;
            let hex = chunk
                .iter()
                .map(|(_, b, _)| format!("{b:02x} "))
                .collect::<String>();
            let ascii = chunk
                .iter()
                .map(|(_, b, _)| {
                    if b.is_ascii_graphic() {
                        *b as char
                    } else {
                        '.'
                    }
                })
                .collect::<String>();
            let selected = chunk.iter().any(|b| Some(b.2) == self.selected_insn_addr);
            body =
                body.child(
                    div()
                        .id(("hex", i))
                        .flex()
                        .py_1()
                        .gap_4()
                        .cursor_pointer()
                        .bg(if selected {
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_PANEL
                        })
                        .hover(|s| s.bg(theme::BG_HOVER))
                        .child(
                            div()
                                .w(px(150.))
                                .text_color(theme::ADDR_COLOR)
                                .child(format!("{:#x}", chunk[0].0)),
                        )
                        .child(div().w(px(380.)).child(hex))
                        .child(div().text_color(theme::C_STRING).child(ascii))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Some(ix) = v.active_analysis.as_ref().and_then(|a| {
                                a.instructions.iter().position(|ins| ins.address == addr)
                            }) {
                                v.tools.split = 0;
                                v.goto_line(ix, addr, cx)
                            }
                        })),
                );
        }
        body
    }
}
