//! Runs the program under control, and shows where it stands and what is in its registers.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px};
use mirage_core::Address;
use mirage_debug::{Event, Group, ProgramCode, Reason, Register, Session, Snapshot, Start};

use super::dialog::Prompt;
use super::text::{caption, shorten};
use super::{Pane, Side, View, Workspace};
use crate::command::Command;
use crate::project::{NameKind, Project, quoted};
use crate::theme;

const STACK_WORDS: usize = 32;
/// Registers with the outcome of the last comparison, by the names debug servers give them.
const FLAGS: [&str; 7] = ["eflags", "rflags", "cpsr", "xpsr", "ps", "psr", "sr"];
const OUTPUT_LIMIT: usize = 64 << 10;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Off,
    /// The program is being started, or runs.
    Running,
    Stopped,
}

#[derive(Default)]
pub struct Debug {
    session: Option<Session>,
    pub state: State,
    /// Where the program stood last.
    pub stop: Option<Arc<Snapshot>>,
    /// Registers at the stop before that, to show what changed.
    before: HashMap<String, u128>,
    /// Addresses of the file.
    pub breakpoints: BTreeSet<Address>,
    /// What the program was last started with.
    pub arguments: String,
    output: String,
    stack: Vec<u64>,
    /// What the values in registers and on the stack point to.
    notes: HashMap<u64, String>,
    frame: usize,
    show_all: bool,
}

/// Kept with the project.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Kept {
    breakpoints: BTreeSet<Address>,
    arguments: String,
}

impl Debug {
    pub fn is_active(&self) -> bool {
        self.session.is_some()
    }

    fn stopped(&self) -> Option<&Arc<Snapshot>> {
        self.stop.as_ref().filter(|_| self.state == State::Stopped)
    }

    /// The instruction that runs next, as an address of the file.
    pub fn current(&self) -> Option<Address> {
        self.stopped().map(|stop| stop.pc.wrapping_sub(stop.slide))
    }

    /// Memory of the program, while it can be read.
    pub fn reader(&self) -> Option<mirage_debug::Reader> {
        self.stopped()?;
        self.session.as_ref().map(Session::reader)
    }
}

fn reason(reason: &Reason) -> String {
    match reason {
        Reason::Attached => "Attached".into(),
        Reason::Breakpoint => "Stopped at a breakpoint".into(),
        Reason::Step => "Stopped".into(),
        Reason::Paused => "Paused".into(),
        Reason::Signal(name) => name.clone(),
    }
}

fn word(bytes: &[u8], big_endian: bool) -> u64 {
    let add = |value: u64, byte: &u8| value << 8 | u64::from(*byte);
    match big_endian {
        true => bytes.iter().fold(0, add),
        false => bytes.iter().rev().fold(0, add),
    }
}

/// Text at the beginning of some bytes, if it looks like text.
fn text_in(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    let is_text = text.len() > 3
        && text
            .chars()
            .all(|c| !c.is_control() || "\n\t\r".contains(c));
    is_text.then(|| quoted(text, 40))
}

fn section(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .px_3()
        .py_2p5()
        .border_t_1()
        .border_color(theme::border_subtle())
        .child(caption(title).mb_1())
}

fn line() -> Div {
    div()
        .flex()
        .gap_2()
        .px_1()
        .mx(px(-4.))
        .rounded_sm()
        .font_family(theme::FONT_MONO)
        .text_size(px(11.5))
        .line_height(px(18.))
        .whitespace_nowrap()
}

impl Workspace {
    /// Reads back the breakpoints of a program that was just opened.
    pub(super) fn restore_debug(&mut self, cx: &mut Context<Self>) {
        self.debug = Debug::default();
        self.background(
            cx,
            |worker| worker.setting::<Kept>("debug"),
            |this, kept, _| {
                if let Ok(Some(kept)) = kept {
                    this.debug.breakpoints = kept.breakpoints;
                    this.debug.arguments = kept.arguments;
                }
            },
        );
    }

    fn keep_debug(&mut self, cx: &mut Context<Self>) {
        let kept = Kept {
            breakpoints: self.debug.breakpoints.clone(),
            arguments: self.debug.arguments.clone(),
        };
        self.background(
            cx,
            move |worker| worker.set_setting("debug", kept),
            |_, _, _| {},
        );
    }

    /// Whether a command of the debugger makes sense right now.
    pub(super) fn can_debug(&self, command: Command) -> bool {
        let Some(project) = &self.project else {
            return false;
        };
        let state = self.debug.state;
        match command {
            Command::DebugRun => state != State::Running,
            Command::DebugAttach | Command::DebugConnect => state == State::Off,
            Command::StepOver | Command::StepInto | Command::StepOut => state == State::Stopped,
            Command::RunToCursor => {
                state == State::Stopped && project.function_around(self.address).is_some()
            }
            Command::Pause => state == State::Running && self.debug.is_active(),
            Command::StopDebugging => state != State::Off,
            _ => true,
        }
    }

    pub(super) fn run_debug(&mut self, command: Command, cx: &mut Context<Self>) {
        if command == Command::Breakpoint {
            return self.toggle_breakpoint(self.break_address(), cx);
        }
        if command == Command::DebugPanel {
            self.side = match self.side {
                Side::Debug => Side::Details,
                _ => Side::Debug,
            };
            return;
        }
        let Some(session) = &self.debug.session else {
            return self.ask_to_run(command);
        };
        match command {
            Command::DebugRun => session.go(),
            Command::StepOver => session.step_over(),
            Command::StepInto => session.step_into(),
            Command::StepOut => session.step_out(),
            Command::RunToCursor => session.run_to(self.address),
            Command::Pause => session.pause(),
            Command::StopDebugging => session.stop(),
            _ => {}
        }
    }

    fn ask_to_run(&mut self, command: Command) {
        let Some(project) = &self.project else { return };
        let info = &project.program.info;
        match command {
            Command::DebugRun if mirage_debug::can_run(info).is_ok() => {
                self.ask_for(Prompt::Run, self.debug.arguments.clone());
            }
            Command::DebugAttach => {
                let running = mirage_debug::attachable(std::path::Path::new(&info.path));
                let first = running.first().map(u32::to_string);
                self.ask_for(Prompt::Attach, first.unwrap_or_default());
            }
            Command::DebugRun | Command::DebugConnect => {
                self.ask_for(Prompt::Connect, "localhost:1234".into());
            }
            _ => {}
        }
    }

    pub(super) fn start_debugging(&mut self, start: Start, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let worker = self.worker.clone();
        let decode = Box::new(move |address, count| worker.decode(address, count));
        let code = ProgramCode::new(&project.program.info, &project.program.functions, decode);
        let first_stop = match self.debug.breakpoints.is_empty() {
            true => project.find("main").or(project.program.info.entry_point),
            false => None,
        };
        let session = Session::start(
            &project.program.info,
            start,
            self.debug.breakpoints.iter().copied().collect(),
            first_stop,
            Box::new(code),
        );
        self.debug.session = Some(session);
        self.debug.state = State::Running;
        self.debug.stop = None;
        self.debug.output.clear();
        self.debug.before.clear();
        self.side = Side::Debug;
        self.watch_debug(cx);
        cx.notify();
    }

    /// Takes in what the session reports, until it is over.
    fn watch_debug(&mut self, cx: &mut Context<Self>) {
        let opened = self.session;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
                let goes_on = this.update(cx, |this, cx| {
                    if this.session != opened {
                        return false;
                    }
                    while let Some(event) = this.debug.session.as_ref().and_then(Session::next) {
                        this.debug_event(event, cx);
                        cx.notify();
                    }
                    this.debug.session.is_some()
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn debug_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Running => self.debug.state = State::Running,
            Event::Stopped(stop) => self.show_stop(stop, cx),
            Event::Output(text) => {
                let output = &mut self.debug.output;
                output.push_str(&text);
                if output.len() > OUTPUT_LIMIT {
                    let mut cut = output.len() - OUTPUT_LIMIT / 2;
                    while !output.is_char_boundary(cut) {
                        cut += 1;
                    }
                    output.drain(..cut);
                }
            }
            Event::Refused(problem) => self.say(problem),
            Event::Ended(how) => {
                let has_run = self.debug.stop.is_some() || !self.debug.output.is_empty();
                self.debug.session = None;
                self.debug.state = State::Off;
                self.debug.stop = None;
                self.hex.forget();
                match has_run || how.starts_with("The program") {
                    true => self.say(how),
                    false => self.fail(how),
                }
            }
        }
    }

    fn show_stop(&mut self, stop: Arc<Snapshot>, cx: &mut Context<Self>) {
        if let Some(last) = &self.debug.stop {
            let registers = last.registers.iter();
            self.debug.before = registers.map(|r| (r.name.clone(), r.value)).collect();
        }
        self.debug.state = State::Stopped;
        self.debug.frame = 0;
        self.debug.stop = Some(stop.clone());
        self.hex.refresh();
        self.side = match self.side {
            Side::Chat => Side::Chat,
            _ => Side::Debug,
        };
        let Some(project) = &self.project else { return };
        let place = stop.pc.wrapping_sub(stop.slide);
        if let Some(function) = project.function_around(place).map(|f| f.address) {
            if !self.view.is_function() && self.view != View::Hex {
                self.view = View::Code;
            }
            self.show_function(function, place, cx);
        }
        self.read_around(stop, cx);
    }

    /// Reads the stack and what the registers point to.
    fn read_around(&mut self, stop: Arc<Snapshot>, cx: &mut Context<Self>) {
        let (Some(project), Some(reader)) = (&self.project, self.debug.reader()) else {
            return;
        };
        let info = &project.program.info;
        let size = info.pointer_size.clamp(2, 8) as usize;
        let big_endian = info.big_endian;
        let wanted = stop.clone();
        self.background(
            cx,
            move |_| {
                let bytes = reader.read(stop.sp, STACK_WORDS * size).unwrap_or_default();
                let stack: Vec<u64> = bytes
                    .chunks_exact(size)
                    .map(|b| word(b, big_endian))
                    .collect();
                let general = stop.registers.iter().filter(|r| r.group == Group::General);
                let mut values: Vec<u64> = general.map(|r| r.value as u64).collect();
                values.extend(&stack);
                values.sort_unstable();
                values.dedup();
                let mut notes = HashMap::new();
                for value in values.into_iter().filter(|v| *v > 0xfff) {
                    let bytes = reader.read(value, 64).unwrap_or_default();
                    if let Some(text) = text_in(&bytes) {
                        notes.insert(value, text);
                    }
                }
                (stack, notes)
            },
            move |this, (stack, notes), _| {
                let is_current = this
                    .debug
                    .stopped()
                    .is_some_and(|s| Arc::ptr_eq(s, &wanted));
                if is_current {
                    this.debug.stack = stack;
                    this.debug.notes = notes;
                }
            },
        );
    }

    /// Where a breakpoint would go: the selected instruction, or the start of the selected function.
    fn break_address(&self) -> Address {
        match self.pane {
            Pane::Functions | Pane::FunctionFilter => self.subject(),
            _ => self.address,
        }
    }

    pub(super) fn toggle_breakpoint(&mut self, address: Address, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let is_code = project.section(address).is_some_and(|s| s.is_executable);
        if !self.debug.breakpoints.remove(&address) {
            if !is_code {
                return self.say("Select an instruction first");
            }
            self.debug.breakpoints.insert(address);
        }
        if let Some(session) = &self.debug.session {
            session.set_breakpoints(self.debug.breakpoints.iter().copied().collect());
        }
        self.keep_debug(cx);
    }

    /// Follows a value into the code, the data or the memory of the running program.
    pub(super) fn go_to_memory(&mut self, value: u64, cx: &mut Context<Self>) {
        let (Some(project), Some(stop)) = (&self.project, &self.debug.stop) else {
            return;
        };
        let place = value.wrapping_sub(stop.slide);
        if project.section(place).is_some() {
            return self.go_to(place, cx);
        }
        let sp = stop.sp & !0xf;
        let region = match value.wrapping_sub(sp) < 0x8000 {
            true => ("stack", sp, 0x8000),
            false => ("memory", value & !0xfff, 0x2000),
        };
        self.hex.visit(region);
        self.hex.reveal(value, project);
        self.remember();
        self.view = View::Hex;
        self.pane = Pane::Main;
        self.address = value;
        self.selection = None;
    }

    pub(super) fn set_register(&mut self, name: String, value: u128) {
        if let Some(session) = &self.debug.session {
            session.set_register(name, value);
        }
    }

    // The panel.

    /// What a value of the running program stands for.
    fn describe(&self, project: &Project, stop: &Snapshot, value: u64) -> Option<(String, Tone)> {
        if value < 0x1000 {
            return None;
        }
        let place = value.wrapping_sub(stop.slide);
        let is_near_name =
            project.name(place).is_some() || project.function_around(place).is_some();
        if is_near_name {
            let tone = match project.name(place) {
                Some((_, NameKind::Text)) => Tone::Text,
                Some((_, NameKind::Data)) => Tone::Data,
                _ => Tone::Code,
            };
            return Some((project.label(place), tone));
        }
        if let Some(text) = self.debug.notes.get(&value) {
            return Some((text.clone(), Tone::Text));
        }
        if value.wrapping_sub(stop.sp) < 0x10000 {
            return Some((format!("stack+{:#x}", value - stop.sp), Tone::Quiet));
        }
        let module = module_around(stop, value)?;
        Some((module, Tone::Quiet))
    }

    fn debug_button(
        &self,
        label: &'static str,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let enabled = self.can(command);
        div()
            .id(label)
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(24.))
            .px_2()
            .rounded_full()
            .bg(theme::bg_elevated())
            .text_size(px(11.5))
            .child(label)
            .child(div().text_color(theme::text_muted()).child(command.keys()))
            .map(|el| match enabled {
                true => el
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_active_pill()))
                    .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx))),
                false => el.opacity(0.4),
            })
    }

    pub(super) fn render_debug(&self, cx: &mut Context<Self>) -> Div {
        let Some(project) = &self.project else {
            return div();
        };
        let stop = self.debug.stopped().cloned();
        let (title, detail) = match (&stop, self.debug.state) {
            (Some(stop), _) => {
                let place = stop.pc.wrapping_sub(stop.slide);
                let at = match project.section(place) {
                    Some(_) => project.label(place),
                    None => module_around(stop, stop.pc).unwrap_or(format!("{:#x}", stop.pc)),
                };
                (reason(&stop.reason), at)
            }
            (None, State::Off) => ("Debugger".into(), "Nothing is running".into()),
            _ => ("Running".into(), project.file_name()),
        };
        let is_problem = matches!(stop.as_ref().map(|s| &s.reason), Some(Reason::Signal(_)));
        let buttons: &[(&'static str, Command)] = match self.debug.state {
            State::Off => &[
                ("Run", Command::DebugRun),
                ("Attach", Command::DebugAttach),
                ("Connect", Command::DebugConnect),
            ],
            State::Running => &[("Pause", Command::Pause), ("Stop", Command::StopDebugging)],
            State::Stopped => &[
                ("Continue", Command::DebugRun),
                ("Over", Command::StepOver),
                ("Into", Command::StepInto),
                ("Out", Command::StepOut),
                ("Stop", Command::StopDebugging),
            ],
        };
        let buttons: Vec<_> = buttons
            .iter()
            .map(|&(label, command)| self.debug_button(label, command, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(is_problem, |el| el.text_color(theme::warn_fg()))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(theme::text_secondary())
                            .child(detail),
                    )
                    .child(div().flex().flex_wrap().gap_1().mt_2p5().children(buttons)),
            )
            .children(
                stop.as_ref()
                    .map(|stop| self.render_calls_in(project, stop, cx)),
            )
            .children(
                stop.as_ref()
                    .map(|stop| self.render_registers(project, stop, cx)),
            )
            .child(self.render_breakpoints(project, cx))
            .children(
                stop.as_ref()
                    .map(|stop| self.render_stack(project, stop, cx)),
            )
            .children(self.render_output())
            .children(stop.as_ref().and_then(|stop| self.render_threads(stop, cx)))
            .children(stop.as_ref().and_then(|stop| self.render_modules(stop)))
    }

    /// Characters that fit next to a column of the panel.
    fn room(&self, used: usize) -> usize {
        (((self.side_width - 32.) / 6.95) as usize)
            .saturating_sub(used)
            .max(4)
    }

    fn render_calls_in(
        &self,
        project: &Project,
        stop: &Arc<Snapshot>,
        cx: &mut Context<Self>,
    ) -> Div {
        let frames = stop.frames.iter().take(64).enumerate().map(|(n, frame)| {
            let pc = frame.pc;
            let place = pc.wrapping_sub(stop.slide);
            // A return address may already belong to the next function.
            let call = place.wrapping_sub(u64::from(n > 0));
            let function = project.function_around(call);
            let (name, offset) = match function {
                Some(f) => (
                    project.function_name(f),
                    format!("+{:#x}", place - f.address),
                ),
                None => (
                    module_around(stop, pc).unwrap_or_else(|| "?".into()),
                    format!("{pc:#x}"),
                ),
            };
            let name = shorten(&name, self.room(offset.len() + 4));
            line()
                .id(("frame", n))
                .cursor_pointer()
                .hover(|s| s.bg(theme::bg_hover()))
                .when(n == self.debug.frame, |el| el.bg(theme::bg_elevated()))
                .when(frame.is_guess, |el| el.opacity(0.6))
                .child(
                    div()
                        .flex_1()
                        .text_color(match function {
                            Some(_) => theme::text_primary(),
                            None => theme::text_muted(),
                        })
                        .child(name),
                )
                .child(div().text_color(theme::text_muted()).child(offset))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.debug.frame = n;
                    this.go_to_memory(pc.wrapping_sub(u64::from(n > 0)), cx);
                    cx.notify();
                }))
        });
        section("CALL STACK").children(frames)
    }

    fn render_registers(
        &self,
        project: &Project,
        stop: &Arc<Snapshot>,
        cx: &mut Context<Self>,
    ) -> Div {
        // Boards report hundreds of registers that only their own system uses.
        let is_shown = |r: &&Register| {
            self.debug.show_all || r.group == Group::General || FLAGS.contains(&r.name.as_str())
        };
        let hidden = stop.registers.iter().filter(|r| !is_shown(r)).count();
        let widest = stop
            .registers
            .iter()
            .filter(is_shown)
            .map(|r| r.name.len())
            .max();
        let widest = widest.unwrap_or(3).min(14);
        let rows = stop
            .registers
            .iter()
            .filter(is_shown)
            .enumerate()
            .map(|(n, register)| {
                let value = register.value;
                let is_new = self
                    .debug
                    .before
                    .get(&register.name)
                    .is_some_and(|old| *old != value);
                let shown = format!("{value:x}");
                let known = match register.group {
                    Group::General => self.describe(project, stop, value as u64),
                    _ => None,
                };
                let room = self.room(widest + shown.len() + 3);
                let name = register.name.clone();
                // Short values share a line.
                let is_short = known.is_none() && widest + shown.len() + 3 < self.room(0) / 2;
                line()
                    .id(("register", n))
                    .flex_none()
                    .mx_0()
                    .overflow_hidden()
                    .w(gpui::relative(if is_short { 0.5 } else { 1. }))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_hover()))
                    .child(
                        div()
                            .flex_none()
                            .w(px(widest as f32 * 7.))
                            .text_color(theme::text_muted())
                            .child(register.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(match is_new {
                                true => theme::warn_fg(),
                                false => theme::text_primary(),
                            })
                            .child(shown),
                    )
                    .children(known.filter(|_| room > 5).map(|(text, tone)| {
                        div().text_color(tone.color()).child(shorten(&text, room))
                    }))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        match event.click_count() {
                            2 => {
                                let prompt = Prompt::Register(name.clone());
                                this.ask_for(prompt, format!("{value:#x}"));
                            }
                            _ => {
                                let stop = this.debug.stopped().cloned();
                                let known = this.project.as_ref().zip(stop);
                                let known = known.is_some_and(|(p, stop)| {
                                    this.describe(p, &stop, value as u64).is_some()
                                });
                                if known {
                                    this.go_to_memory(value as u64, cx);
                                }
                            }
                        }
                        cx.notify();
                    }))
            });
        let rows = div().flex().flex_wrap().mx(px(-4.)).children(rows);
        section("REGISTERS")
            .child(rows)
            .when(hidden > 0 || self.debug.show_all, |el| {
                el.child(
                    line()
                        .id("vectors")
                        .cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|s| s.text_color(theme::text_primary()))
                        .child(match self.debug.show_all {
                            true => "Show fewer".to_string(),
                            false => format!("{hidden} more registers"),
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.debug.show_all ^= true;
                            cx.notify();
                        })),
                )
            })
    }

    fn render_breakpoints(&self, project: &Project, cx: &mut Context<Self>) -> Div {
        let breakpoints = &self.debug.breakpoints;
        section("BREAKPOINTS")
            .when(breakpoints.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(format!(
                            "Press {} on an instruction or a line of C. Without any, the program \
                             stops where it begins.",
                            Command::Breakpoint.keys()
                        )),
                )
            })
            .children(breakpoints.iter().enumerate().map(|(n, &address)| {
                line()
                    .id(("breakpoint", n))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_hover()))
                    .child(div().text_color(theme::breakpoint()).child("●"))
                    .child(
                        div()
                            .flex_1()
                            .child(shorten(&project.label(address), self.room(6))),
                    )
                    .child(
                        div()
                            .id("remove")
                            .px_1()
                            .text_color(theme::text_muted())
                            .hover(|s| s.text_color(theme::text_primary()))
                            .child("×")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_breakpoint(address, cx);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(address, cx)))
            }))
    }

    fn render_stack(&self, project: &Project, stop: &Arc<Snapshot>, cx: &mut Context<Self>) -> Div {
        let size = u64::from(project.program.info.pointer_size.clamp(2, 8));
        let rows = self.debug.stack.iter().enumerate().map(|(n, &value)| {
            let at = stop.sp + n as u64 * size;
            let is_frame = stop.frames.iter().skip(1).any(|f| f.sp == at);
            let shown = format!("{value:x}");
            let room = self.room(shown.len() + 8);
            line()
                .id(("word", n))
                .cursor_pointer()
                .hover(|s| s.bg(theme::bg_hover()))
                .when(is_frame, |el| {
                    el.border_t_1().border_color(theme::border_subtle())
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(36.))
                        .text_color(theme::text_muted())
                        .child(format!("+{:x}", n as u64 * size)),
                )
                .child(div().flex_none().child(shown))
                .children(
                    self.describe(project, stop, value)
                        .filter(|_| room > 5)
                        .map(|(text, tone)| {
                            div().text_color(tone.color()).child(shorten(&text, room))
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.go_to_memory(at, cx);
                    cx.notify();
                }))
        });
        section("STACK").children(rows)
    }

    fn render_output(&self) -> Option<Div> {
        let output = self.debug.output.trim_end();
        if output.is_empty() {
            return None;
        }
        let lines: Vec<&str> = output.lines().collect();
        let last = &lines[lines.len().saturating_sub(40)..];
        Some(
            section("OUTPUT").child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(theme::bg_panel())
                    .font_family(theme::FONT_MONO)
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .children(last.iter().map(|text| match text.is_empty() {
                        true => div().child(" "),
                        false => div().child(text.to_string()),
                    })),
            ),
        )
    }

    fn render_threads(&self, stop: &Arc<Snapshot>, cx: &mut Context<Self>) -> Option<Div> {
        if stop.threads.len() < 2 {
            return None;
        }
        let rows = stop.threads.iter().take(64).enumerate().map(|(n, thread)| {
            let id = thread.id;
            line()
                .id(("thread", n))
                .cursor_pointer()
                .hover(|s| s.bg(theme::bg_hover()))
                .when(id == stop.thread, |el| el.bg(theme::bg_elevated()))
                .child(
                    div()
                        .flex_1()
                        .child(thread.name.clone().unwrap_or_default()),
                )
                .child(div().text_color(theme::text_muted()).child(id.to_string()))
                .on_click(cx.listener(move |this, _, _, _| {
                    if let Some(session) = &this.debug.session {
                        session.select_thread(id);
                    }
                }))
        });
        Some(section(format!("THREADS {}", stop.threads.len())).children(rows))
    }

    fn render_modules(&self, stop: &Arc<Snapshot>) -> Option<Div> {
        if stop.modules.len() < 2 {
            return None;
        }
        let rows = stop.modules.iter().take(60).map(|module| {
            let base = format!("{:x}", module.base);
            let name = crate::recents::file_name(std::path::Path::new(&module.path));
            line()
                .child(
                    div()
                        .flex_1()
                        .child(shorten(&name, self.room(base.len() + 2))),
                )
                .child(div().text_color(theme::text_muted()).child(base))
        });
        Some(section(format!("LIBRARIES {}", stop.modules.len())).children(rows))
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Code,
    Data,
    Text,
    Quiet,
}

impl Tone {
    fn color(self) -> gpui::Rgba {
        match self {
            Tone::Code => theme::text_secondary(),
            Tone::Data => theme::c_global(),
            Tone::Text => theme::c_string(),
            Tone::Quiet => theme::text_muted(),
        }
    }
}

/// The library around an address in memory, with the offset into it.
fn module_around(stop: &Snapshot, address: u64) -> Option<String> {
    let before = stop.modules.iter().filter(|m| m.base <= address);
    let module = before.max_by_key(|m| m.base)?;
    let offset = address - module.base;
    // Without a size, only what is near can be told to belong to it.
    if offset >= module.size.unwrap_or(32 << 20) {
        return None;
    }
    let name = module.path.rsplit(['/', '\\']).next().unwrap_or_default();
    Some(format!("{name}+{offset:#x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_words_and_text() {
        assert_eq!(word(&[1, 2, 0, 0], false), 0x201);
        assert_eq!(word(&[1, 2, 0, 0], true), 0x1020000);
        assert_eq!(text_in(b"hello\0junk"), Some("\"hello\"".into()));
        assert_eq!(text_in(&[7, 8, 9, 10, 0]), None);
        assert_eq!(text_in(b"ab\0"), None);
    }
}
