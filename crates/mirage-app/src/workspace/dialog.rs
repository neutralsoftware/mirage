//! Questions, lists of references, the settings and the guide.

use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, SharedString, Window, div, prelude::*, px,
};
use mirage_core::{Address, EditKind, Pattern, Xref};

use super::Workspace;
use super::processor::Chooser;
use super::text::{caption, key_cap};
use mirage_debug::Start;

use crate::agent::{Provider, Status};
use crate::command::ENTRIES;
use crate::input::Input;
use crate::project::parse_address;
use crate::theme;

/// What the text the user types is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Prompt {
    Goto,
    Rename(Address),
    RenameLocal(Address, String),
    RetypeLocal(Address, String),
    Signature(Address),
    Comment(Address),
    Declare,
    Model,
    /// The arguments of the program.
    Run,
    /// The number of a process.
    Attach,
    /// `host:port` of a debug server.
    Connect,
    Register(String),
    FindBytes,
    /// Bytes to put at an address.
    Bytes(Address),
}

pub enum Dialog {
    Prompt {
        prompt: Prompt,
        input: Input,
        problem: Option<String>,
    },
    References {
        to: Address,
        rows: Vec<Xref>,
        index: usize,
    },
    /// Where bytes were found.
    Found {
        title: String,
        rows: Vec<Address>,
        index: usize,
    },
    Settings {
        index: usize,
    },
    Processor(Chooser),
    Shortcuts,
    Guide,
    Message {
        title: String,
        text: String,
    },
}

const SETTINGS: usize = 6;

impl Workspace {
    pub(super) fn ask_for(&mut self, prompt: Prompt, text: String) {
        self.dialog = Some(Dialog::Prompt {
            prompt,
            input: Input::new(text),
            problem: None,
        });
    }

    pub(super) fn show_references(&mut self, to: Address) {
        let Some(project) = &self.project else { return };
        let rows = project.references(to);
        if rows.is_empty() {
            return self.say(format!("Nothing refers to {}", project.label(to)));
        }
        self.dialog = Some(Dialog::References { to, rows, index: 0 });
    }

    pub(super) fn dialog_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.dialog = None;
            return;
        }
        match &mut self.dialog {
            Some(Dialog::Prompt { input, problem, .. }) => {
                if key == "enter" {
                    self.submit(cx);
                } else if input.key(event, cx) {
                    *problem = None;
                }
            }
            Some(Dialog::Found { rows, index, .. }) => {
                let last = rows.len() - 1;
                match key {
                    "down" | "j" | "tab" => *index = (*index + 1).min(last),
                    "up" | "k" => *index = index.saturating_sub(1),
                    "pagedown" => *index = (*index + 10).min(last),
                    "pageup" => *index = index.saturating_sub(10),
                    "enter" => {
                        let address = rows[*index];
                        self.dialog = None;
                        self.go_to(address, cx);
                    }
                    _ => {}
                }
            }
            Some(Dialog::References { rows, index, .. }) => match key {
                "down" | "j" | "tab" => *index = (*index + 1).min(rows.len() - 1),
                "up" | "k" => *index = index.saturating_sub(1),
                "pagedown" => *index = (*index + 10).min(rows.len() - 1),
                "pageup" => *index = index.saturating_sub(10),
                "enter" => {
                    let from = rows[*index].from;
                    self.dialog = None;
                    self.go_to(from, cx);
                }
                _ => {}
            },
            Some(Dialog::Settings { index }) => match key {
                "down" | "j" | "tab" => *index = (*index + 1) % SETTINGS,
                "up" | "k" => *index = (*index + SETTINGS - 1) % SETTINGS,
                "left" | "right" | "enter" | "space" | "h" | "l" => {
                    let row = *index;
                    self.change_setting(row, if matches!(key, "left" | "h") { -1 } else { 1 });
                }
                _ => {}
            },
            Some(Dialog::Processor(_)) => self.processor_key(event, cx),
            Some(Dialog::Message { .. }) if key == "enter" => self.dialog = None,
            _ => {}
        }
    }

    fn change_setting(&mut self, row: usize, by: isize) {
        let turn = |at: usize, count: usize| (at as isize + by).rem_euclid(count as isize) as usize;
        let settings = &mut self.settings;
        match row {
            0 => {
                let all = theme::Appearance::ALL;
                let at = all
                    .iter()
                    .position(|a| *a == settings.appearance)
                    .unwrap_or(0);
                settings.appearance = all[turn(at, all.len())];
            }
            1 => settings.code_size = (settings.code_size + by as f32).clamp(9., 24.),
            2 => settings.show_bytes ^= true,
            3 => settings.vim ^= true,
            4 => settings.provider = turn(settings.provider, Provider::ALL.len()),
            _ => {
                let model = settings.models[settings.provider].clone();
                return self.ask_for(Prompt::Model, model);
            }
        }
        self.save_settings();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Prompt { prompt, input, .. }) = &self.dialog else {
            return;
        };
        let (prompt, value) = (prompt.clone(), input.text().trim().to_string());
        let refuse = |this: &mut Self, text: &str| {
            if let Some(Dialog::Prompt { problem, .. }) = &mut this.dialog {
                *problem = Some(text.to_string());
            }
        };
        let is_name = |name: &str| {
            name.len() <= 512 && !name.chars().any(|c| c.is_whitespace() || c.is_control())
        };
        let (address, kind, slot) = match prompt {
            Prompt::Goto => {
                let Some(project) = &self.project else { return };
                let target = parse_address(&value)
                    .filter(|&a| project.section(a).is_some())
                    .or_else(|| project.find(&value));
                return match target {
                    Some(target) => {
                        self.dialog = None;
                        self.go_to(target, cx);
                    }
                    None => refuse(self, "There is no such address or name"),
                };
            }
            Prompt::Model => {
                self.settings.models[self.settings.provider] = value;
                self.save_settings();
                self.dialog = Some(Dialog::Settings { index: 5 });
                return;
            }
            Prompt::Run => {
                self.dialog = None;
                self.debug.arguments = value.clone();
                let arguments = mirage_debug::split_arguments(&value);
                return self.start_debugging(Start::Launch { arguments }, cx);
            }
            Prompt::Attach => {
                return match value.parse() {
                    Ok(process) => {
                        self.dialog = None;
                        self.start_debugging(Start::Attach { process }, cx);
                    }
                    Err(_) => refuse(self, "Type the number of the process"),
                };
            }
            Prompt::Connect if value.is_empty() => {
                return refuse(
                    self,
                    "Type where the server listens, such as localhost:1234",
                );
            }
            Prompt::Connect => {
                self.dialog = None;
                return self.start_debugging(Start::Connect { address: value }, cx);
            }
            Prompt::Register(name) => {
                return match parse_number(&value) {
                    Some(number) => {
                        self.dialog = None;
                        self.set_register(name, number);
                    }
                    None => refuse(self, "Type a number such as 42 or 0x2a"),
                };
            }
            Prompt::FindBytes => {
                // Words without quotes are meant as text.
                let pattern = Pattern::parse(&value)
                    .or_else(|| Pattern::parse(&format!("\"{}\"", value.trim_matches('"'))));
                return match pattern {
                    Some(pattern) => self.find_bytes(value, pattern, cx),
                    None => refuse(self, "Type bytes such as 48 8b ?? 05, or text"),
                };
            }
            Prompt::Bytes(address) => {
                let bytes = Pattern::parse(&value).and_then(|pattern| pattern.exact());
                return match bytes {
                    Some(bytes) => self.change_bytes(address, bytes, cx),
                    None if value.is_empty() => self.restore_bytes(address, cx),
                    None => refuse(self, "Type bytes such as 90 90, or text in quotes"),
                };
            }
            Prompt::Rename(address) if is_name(&value) => {
                (address, EditKind::Rename, String::new())
            }
            Prompt::RenameLocal(address, local) if is_name(&value) => {
                (address, EditKind::LocalRename, local)
            }
            Prompt::Rename(_) | Prompt::RenameLocal(..) => {
                return refuse(self, "Names cannot contain spaces");
            }
            Prompt::RetypeLocal(address, local) => (address, EditKind::RecoveredType, local),
            Prompt::Signature(address) => (address, EditKind::FunctionSignature, String::new()),
            Prompt::Comment(address) => (address, EditKind::Comment, String::new()),
            Prompt::Declare => {
                if value.is_empty() {
                    return refuse(
                        self,
                        "Write a declaration such as struct Point { int x, y; };",
                    );
                }
                // Declaring something again replaces the earlier declaration.
                let title: String = value
                    .split(['{', ';'])
                    .next()
                    .unwrap_or(&value)
                    .trim()
                    .into();
                (0, EditKind::TypeHeader, title)
            }
        };
        // The dialog stays open until the engine has agreed, so that mistakes can be corrected.
        self.background(
            cx,
            move |worker| worker.edit(address, kind, slot, value),
            move |this, result, cx| match result {
                Ok(change) => {
                    this.dialog = None;
                    this.apply(change, cx);
                }
                Err(err) => refuse(this, &err),
            },
        );
    }

    pub(super) fn render_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let (width, content) = match dialog {
            Dialog::Prompt {
                prompt,
                input,
                problem,
            } => (
                560.,
                self.render_prompt(prompt, input, problem.as_deref(), cx),
            ),
            Dialog::References { to, rows, index } => {
                let title = self.project.as_ref().map(|p| p.label(*to));
                let title = format!("References to {}", title.unwrap_or_default());
                let rows = rows.iter().map(|x| (x.from, x.kind.label()));
                (680., self.render_places(title, rows, *index, cx))
            }
            Dialog::Found { title, rows, index } => {
                let rows = rows.iter().map(|&address| (address, ""));
                (680., self.render_places(title.clone(), rows, *index, cx))
            }
            Dialog::Settings { index } => (560., self.render_settings(*index, cx)),
            Dialog::Processor(chooser) => (680., self.render_processor(chooser, cx)),
            Dialog::Shortcuts => (820., self.render_shortcuts(window)),
            Dialog::Guide => (760., render_guide(window)),
            Dialog::Message { title, text } => (
                480.,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .child(heading(title.clone()))
                    .child(
                        div()
                            .text_color(theme::text_secondary())
                            .child(text.clone()),
                    )
                    .into_any_element(),
            ),
        };
        let card = div()
            .id("dialog")
            .w(px(width))
            .rounded_xl()
            .overflow_hidden()
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_accent())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(content);
        Some(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::palette_backdrop())
                .flex()
                .justify_center()
                .items_start()
                .pt(px(if width > 700. { 60. } else { 130. }))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dialog = None;
                    cx.notify();
                }))
                .child(card)
                .into_any_element(),
        )
    }

    fn render_prompt(
        &self,
        prompt: &Prompt,
        input: &Input,
        problem: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = |address: Address| {
            self.project
                .as_ref()
                .map(|p| p.label(address))
                .unwrap_or_default()
        };
        let provider = self.settings.provider().name();
        let (title, hint, placeholder) = match prompt {
            Prompt::Goto => ("Go to".to_string(), String::new(), "main, 0x401000"),
            Prompt::Rename(address) => (
                format!("Rename {}", label(*address)),
                "Leave empty to bring back the original name.".into(),
                "parse_header",
            ),
            Prompt::RenameLocal(_, local) => (
                "Rename variable".into(),
                format!("Leave empty to go back to {local}."),
                "buffer",
            ),
            Prompt::RetypeLocal(..) => (
                "Type of variable".into(),
                "Any C type, including the ones in the Types view.".into(),
                "struct Item *",
            ),
            Prompt::Signature(address) => (
                format!("Signature of {}", label(*address)),
                "Callers use the new types too. Leave empty to let Mirage decide.".into(),
                "int parse(const char *text, size_t length)",
            ),
            Prompt::Comment(address) => (
                format!("Comment at {}", label(*address)),
                "Leave empty to remove it.".into(),
                "",
            ),
            Prompt::Declare => (
                "Declare a C type".into(),
                "Structures, unions, enums, typedefs and prototypes.".into(),
                "struct Point { int x; int y; };",
            ),
            Prompt::Run => {
                let file = self.project.as_ref().map(|p| p.file_name());
                let system = match cfg!(target_os = "macos") {
                    true => " macOS may ask for your password first.",
                    false => "",
                };
                (
                    format!("Run {}", file.unwrap_or_default()),
                    format!(
                        "This really runs the program on this computer. Only do that if you \
                         trust it.{system}"
                    ),
                    "arguments, if it takes any",
                )
            }
            Prompt::Attach => (
                "Attach to a running program".into(),
                "It stops until you continue, and goes on when you stop debugging.".into(),
                "process number",
            ),
            Prompt::Connect => {
                let info = self.project.as_ref().map(|p| &p.program.info);
                let cannot = info.and_then(|info| mirage_debug::can_run(info).err());
                (
                    "Connect to a debug server".into(),
                    cannot.unwrap_or_else(|| {
                        "gdbserver, lldb-server, QEMU with -s, OpenOCD and others.".into()
                    }),
                    "localhost:1234",
                )
            }
            Prompt::Register(name) => (
                format!("Change {name}"),
                "The program goes on with the new value.".into(),
                "0x2a",
            ),
            Prompt::FindBytes => (
                "Find bytes or text".into(),
                "Hexadecimal bytes with ?? for unknown ones, or text.".into(),
                "48 8b ?? 05",
            ),
            Prompt::Bytes(address) => (
                format!("Bytes at {}", label(*address)),
                match self.debug.reader() {
                    Some(_) => "Changes the running program only.".into(),
                    None => "The file stays as it is until you save a patched copy. Leave empty \
                             to bring back the original."
                        .into(),
                },
                "90 90",
            ),
            Prompt::Model => (
                format!("Model for {provider}"),
                "Leave empty for the default.".into(),
                "model name",
            ),
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .m_3()
                    .mb_2()
                    .h(px(38.))
                    .px_3()
                    .rounded_md()
                    .bg(theme::bg_field())
                    .border_1()
                    .border_color(if problem.is_some() {
                        theme::diff_del_fg()
                    } else {
                        theme::border_accent()
                    })
                    .font_family(theme::FONT_MONO)
                    .child(input.render(placeholder, true)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .pb_4()
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .text_color(match problem {
                                Some(_) => theme::diff_del_fg(),
                                None => theme::text_muted(),
                            })
                            .child(problem.map_or(hint, str::to_string)),
                    )
                    .child(
                        div()
                            .id("submit")
                            .flex_none()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(theme::accent())
                            .text_color(theme::accent_ink())
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.86))
                            .child(match prompt {
                                Prompt::Run => "Run",
                                Prompt::Attach => "Attach",
                                Prompt::Connect => "Connect",
                                Prompt::FindBytes => "Find",
                                _ => "Done",
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.submit(cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// A list of addresses, each with a word about it.
    fn render_places(
        &self,
        title: String,
        rows: impl ExactSizeIterator<Item = (Address, &'static str)>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const ROWS: usize = 14;
        let Some(project) = &self.project else {
            return div().into_any_element();
        };
        let count = rows.len();
        let skip = (index + 1)
            .saturating_sub(ROWS - 2)
            .min(count.saturating_sub(ROWS));
        div()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_3()
                    .p_4()
                    .pb_2()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme::text_muted())
                            .child(count.to_string()),
                    ),
            )
            .child(
                div()
                    .p_1p5()
                    .children(
                        rows.enumerate()
                            .skip(skip)
                            .take(ROWS)
                            .map(|(n, (from, kind))| {
                                let place = match project.function_around(from) {
                                    Some(f) => project.function_name(f),
                                    None => project
                                        .section(from)
                                        .map(|s| s.name.clone())
                                        .unwrap_or_default(),
                                };
                                let column = |text: String| {
                                    div()
                                        .flex_none()
                                        .text_color(theme::text_muted())
                                        .child(text)
                                };
                                div()
                                    .id(("reference", n))
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .h(px(27.))
                                    .px_2p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(12.))
                                    .when(n == index, |el| el.bg(theme::bg_active_pill()))
                                    .hover(|s| s.bg(theme::bg_hover()))
                                    .child(column(format!("{from:#x}")).w(px(110.)))
                                    .when(!kind.is_empty(), |el| {
                                        el.child(column(kind.into()).w(px(60.)))
                                    })
                                    .child(div().flex_1().min_w_0().truncate().child(place))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.dialog = None;
                                        this.go_to(from, cx);
                                    }))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_settings(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.settings;
        let on = |value: bool| if value { "On" } else { "Off" }.to_string();
        let model = &s.models[s.provider];
        let rows: [(&str, &str, String); SETTINGS] = [
            (
                "Appearance",
                "Follows the system unless you choose",
                s.appearance.label().into(),
            ),
            (
                "Code size",
                "Also with the zoom keys",
                format!("{} px", s.code_size),
            ),
            ("Instruction bytes", "In the assembly", on(s.show_bytes)),
            ("Vim keys", "Motions, counts and a Space leader", on(s.vim)),
            (
                "AI provider",
                match self.chat.status[s.provider] {
                    Some(Status::Missing) => "Not installed on this computer",
                    Some(Status::SignedOut) => "Not signed in yet",
                    Some(Status::Ready) => "Installed and signed in",
                    None => "Uses its command line tool, with your account",
                },
                s.provider().name().into(),
            ),
            (
                "Model",
                "",
                if model.is_empty() {
                    "Default".into()
                } else {
                    model.clone()
                },
            ),
        ];
        div()
            .p_3()
            .child(heading("Settings").p_2())
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(n, (title, detail, value))| {
                        let arrow = |id: &'static str, text: &'static str, by: isize| {
                            div()
                                .id((id, n))
                                .px_1p5()
                                .cursor_pointer()
                                .text_color(theme::text_muted())
                                .hover(|s| s.text_color(theme::text_primary()))
                                .child(text)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dialog = Some(Dialog::Settings { index: n });
                                    this.change_setting(n, by);
                                    cx.stop_propagation();
                                    cx.notify();
                                }))
                        };
                        div()
                            .id(("setting", n))
                            .flex()
                            .items_center()
                            .h(px(46.))
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .when(n == index, |el| el.bg(theme::bg_elevated()))
                            .child(div().flex_1().child(title).when(!detail.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme::text_muted())
                                        .child(detail),
                                )
                            }))
                            .child(arrow("less", "←", -1))
                            .child(div().w(px(150.)).truncate().text_center().child(value))
                            .child(arrow("more", "→", 1))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dialog = Some(Dialog::Settings { index: n });
                                this.change_setting(n, 1);
                                cx.notify();
                            }))
                    }),
            )
            .into_any_element()
    }

    fn render_shortcuts(&self, window: &Window) -> AnyElement {
        let line = |title: SharedString, keys: Vec<String>| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(24.))
                .text_size(px(12.5))
                .child(title)
                .child(div().flex().gap_1().children(keys.into_iter().map(key_cap)))
        };
        let group = |name: &'static str| {
            let entries = ENTRIES
                .iter()
                .filter(move |e| e.group == name && !e.keys.is_empty());
            div()
                .flex()
                .flex_col()
                .mb_4()
                .child(caption(name.to_uppercase()).mb_1())
                .children(entries.map(|e| line(e.title.into(), e.command.all_keys())))
        };
        let vim = [
            ("Move, with counts such as 10j", "h j k l"),
            ("First and last", "gg  G"),
            ("Half a page", "Ctrl d  u"),
            ("Back and forward", "Ctrl o  i"),
            ("Next and previous word", "w  b"),
            ("Follow, references", "gd  gr"),
            ("Undo and redo", "u  Ctrl r"),
            ("Copy address", "yy"),
            ("Bookmark", "m"),
            ("Search everything", "Space Space"),
            ("Functions, strings", "Space f b  f s"),
            ("Layout", "Space v l"),
        ];
        let column = || div().flex_1().min_w_0();
        scroller("shortcuts", window)
            .child(heading("Keyboard shortcuts").mb_4())
            .child(
                div()
                    .flex()
                    .gap_10()
                    .child(
                        column()
                            .child(group("Navigate"))
                            .child(group("Edit"))
                            .child(group("Analyze"))
                            .child(group("File")),
                    )
                    .child(
                        column()
                            .child(group("Debug"))
                            .child(group("View"))
                            .child(group("Help"))
                            .when(self.settings.vim, |el| {
                                el.child(caption("VIM").mb_1()).children(
                                    vim.map(|(title, keys)| line(title.into(), vec![keys.into()])),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn parse_number(text: &str) -> Option<u128> {
    let (text, is_negative) = match text.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let number = match text.strip_prefix("0x") {
        Some(digits) => u128::from_str_radix(digits, 16).ok()?,
        None => text.parse().ok()?,
    };
    Some(if is_negative {
        number.wrapping_neg()
    } else {
        number
    })
}

fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn scroller(id: &'static str, window: &Window) -> gpui::Stateful<gpui::Div> {
    let height = (window.viewport_size().height - px(130.)).max(px(200.));
    div().id(id).max_h(height).overflow_y_scroll().p_6()
}

/// The guide in `docs/`, so that what is on the web and what is in the app never disagree.
fn render_guide(window: &Window) -> AnyElement {
    let text = include_str!("../../../../docs/getting-started.md");
    let mut blocks: Vec<AnyElement> = Vec::new();
    for block in text.split("\n\n").map(str::trim).filter(|b| !b.is_empty()) {
        let block = match block {
            b if b.starts_with("<!--") || b.starts_with("![") => continue,
            b if b.starts_with("# ") => div()
                .font_family(theme::FONT_DISPLAY)
                .text_size(px(28.))
                .line_height(px(36.))
                .child(b[2..].to_string()),
            b if b.starts_with("## ") => div()
                .mt_3()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(b[3..].to_string()),
            b if b.starts_with("```") => div()
                .p_3()
                .rounded_md()
                .bg(theme::bg_elevated())
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .children(b.lines().filter(|l| !l.starts_with("```")).map(|l| {
                    div().whitespace_nowrap().child(if l.is_empty() {
                        " ".into()
                    } else {
                        l.to_string()
                    })
                })),
            b if b.starts_with("| ") => {
                let rows = b
                    .lines()
                    .filter(|l| !l.starts_with("| -") && !l.starts_with("|-"));
                div()
                    .flex()
                    .flex_col()
                    .children(rows.enumerate().map(|(n, row)| {
                        let mut cells = row.trim_matches('|').split('|').map(|c| plain(c.trim()));
                        let first = cells.next().unwrap_or_default();
                        div()
                            .flex()
                            .gap_4()
                            .py_1()
                            .border_b_1()
                            .border_color(theme::border_subtle())
                            .when(n == 0, |el| el.text_color(theme::text_muted()))
                            .child(div().flex_none().w(px(170.)).child(first))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(cells.collect::<Vec<_>>().join("  ")),
                            )
                    }))
            }
            b if b.starts_with("- ") || b.starts_with("1. ") => {
                let mut items: Vec<String> = Vec::new();
                for line in b.lines() {
                    let is_item = line.starts_with("- ")
                        || line.split_once(". ").is_some_and(|(n, _)| {
                            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                        });
                    match items.last_mut() {
                        Some(last) if !is_item => {
                            last.push(' ');
                            last.push_str(line.trim());
                        }
                        _ => items.push(line.to_string()),
                    }
                }
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(items.into_iter().map(|item| {
                        let (mark, text) = item.split_once(' ').unwrap_or(("-", ""));
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(18.))
                                    .text_color(theme::text_muted())
                                    .child(if mark == "-" {
                                        "·".to_string()
                                    } else {
                                        mark.to_string()
                                    }),
                            )
                            .child(div().flex_1().min_w_0().child(plain(text)))
                    }))
            }
            b => div().child(plain(&b.replace('\n', " "))),
        };
        blocks.push(block.text_color(theme::text_primary()).into_any_element());
    }
    scroller("guide", window)
        .flex()
        .flex_col()
        .gap_3()
        .line_height(px(21.))
        .children(blocks)
        .into_any_element()
}

/// Markdown without its marks. The keys of this platform replace `Cmd`.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        out.push_str(&rest[..at]);
        match rest[at..]
            .split_once("](")
            .and_then(|(label, tail)| Some((label, tail.split_once(')')?)))
        {
            Some((label, (_, tail))) => {
                out.push_str(&label[1..]);
                rest = tail;
            }
            None => {
                out.push('[');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    let out = out.replace("**", "").replace('`', "");
    if cfg!(target_os = "macos") {
        out.replace("Cmd Shift ", "⇧⌘").replace("Cmd ", "⌘")
    } else {
        out.replace("Cmd ", "Ctrl ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markdown() {
        assert_eq!(
            plain("See **the** [guide](x.md) and `main`"),
            "See the guide and main"
        );
        assert_eq!(plain("a[0] is fine"), "a[0] is fine");
    }
}
