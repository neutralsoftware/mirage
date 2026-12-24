//! Assembly and C side by side. Selecting in one marks where it came from in the other.

use std::rc::Rc;

use gpui::{
    Context, Div, ListHorizontalSizingBehavior, MouseButton, SharedString, Stateful, Window, div,
    prelude::*, px, uniform_list,
};
use mirage_core::TokenKind;

use super::text::{Line, name_color, token_color};
use super::{Divider, Layout, Open, Pane, Selection, Workspace};
use crate::command::Command;
use crate::listing::{Kind, Row, Tint};
use crate::project::NameKind;
use crate::theme;

const MENU: [Command; 13] = [
    Command::Follow,
    Command::References,
    Command::Rename,
    Command::Retype,
    Command::Comment,
    Command::Bookmark,
    Command::Breakpoint,
    Command::RunToCursor,
    Command::ChangeBytes,
    Command::EraseInstruction,
    Command::CopyName,
    Command::CopyAddress,
    Command::ToggleGraph,
];

impl Workspace {
    pub(super) fn row_height(&self) -> f32 {
        (self.settings.code_size * 1.6).round()
    }

    /// A column of code in the user's font size.
    pub(super) fn code_font(&self) -> Div {
        div()
            .font_family(theme::FONT_MONO)
            .text_size(px(self.settings.code_size))
            .line_height(px(self.row_height()))
    }

    pub(super) fn render_code(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(open) = self.open.clone() else {
            let text = if self.pending.is_some() {
                ""
            } else {
                "Choose a function"
            };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::bg_panel())
                .text_color(theme::text_muted())
                .child(text)
                .into_any_element();
        };
        let (listing, code) = (self.layout != Layout::Code, self.layout != Layout::Listing);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .bg(theme::bg_panel())
            .when(listing, |el| {
                let pane = self.render_listing(open.clone(), cx);
                el.child(match code {
                    true => pane.w(gpui::relative(self.split)).flex_none(),
                    false => pane.flex_1(),
                })
            })
            .when(listing && code, |el| el.child(self.divider(Divider::Split)))
            .when(code, |el| el.child(self.render_c(open, cx).flex_1()))
            .into_any_element()
    }

    /// The strip above a pane.
    fn pane_header(&self, title: &str, detail: String, focused: bool) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(28.))
            .px_3()
            .border_b_1()
            .border_color(theme::border_subtle())
            .text_size(px(11.5))
            .child(
                div()
                    .text_color(if focused {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .child(title.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_muted())
                    .child(detail),
            )
    }

    fn header_action(
        &self,
        id: &'static str,
        label: &'static str,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex_none()
            .cursor_pointer()
            .text_color(theme::text_muted())
            .hover(|s| s.text_color(theme::text_primary()))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
    }

    fn render_listing(&self, open: Rc<Open>, cx: &mut Context<Self>) -> Div {
        let focused = self.pane == Pane::Listing;
        let longest = longest(open.rows.iter().map(|row| {
            row.operands.iter().map(|p| p.text.len()).sum::<usize>()
                + row.note.as_ref().map_or(0, String::len)
        }));
        let convention = format!("{:?}", open.function.heuristics.calling_convention);
        let detail = format!("{} instructions  ·  {convention}", open.rows.len());
        let count = open.rows.len();
        div()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                self.pane_header("Assembly", detail, focused)
                    .child(self.header_action("bytes", "Bytes", Command::ToggleBytes, cx))
                    .child(self.header_action("as-graph", "Graph", Command::ToggleGraph, cx)),
            )
            .child(
                self.code_font().flex_1().min_h_0().child(
                    uniform_list(
                        "listing",
                        count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let marked = this.marked_addresses(&open);
                            range
                                .map(|n| this.render_row(&open, n, &marked, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.listing_scroll.clone())
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(Some(longest))
                    .size_full(),
                ),
            )
    }

    /// Instructions the selected line of C was made from.
    fn marked_addresses(&self, open: &Open) -> Vec<u64> {
        open.function
            .code
            .lines
            .get(self.cursor.0)
            .map(|line| line.addresses())
            .unwrap_or_default()
    }

    fn render_row(
        &self,
        open: &Rc<Open>,
        n: usize,
        marked: &[u64],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let row = &open.rows[n];
        let comment = self.comment(row.address);
        let mut line = Line::default();
        let is_current = self.debug.current() == Some(row.address);
        self.push_mark(&mut line, &[row.address], is_current);
        let end = row.address + row.size;
        let is_patched = self
            .project
            .as_ref()
            .is_some_and(|p| p.program.edits.annotations.is_patched(row.address..end));
        let color = match is_patched {
            true => theme::breakpoint(),
            false => theme::addr_color(),
        };
        line.push(&format!("{:x}  ", row.address), color);
        if self.settings.show_bytes {
            line.push(
                &format!("{:<24}", shorten(&row.bytes, 23)),
                theme::bytes_color(),
            );
        }
        line.push(&row.arrows, theme::border_accent());
        line.push(" ", theme::text_muted());
        line.push(&format!("{:<7} ", row.mnemonic), mnemonic_color(row.kind));
        let first = line.pieces();
        for piece in &row.operands {
            let color = match piece.tint {
                Tint::Plain => theme::text_muted(),
                Tint::Register => theme::operand_color(),
                Tint::Number => theme::c_number(),
                Tint::Name(kind) => name_color(kind),
            };
            line.push_marked(
                &piece.text,
                color,
                self.match_background(&piece.text, Pane::Listing),
            );
        }
        match (&comment, &row.note) {
            (Some(comment), _) => line.push(&format!("  ; {comment}"), theme::warn_fg()),
            (None, Some(note)) => line.push(&format!("  ; {note}"), theme::c_comment()),
            _ => {}
        }
        let selected = row.address == self.address;
        let (address, pieces) = (row.address, open.clone());
        line.row(("row", n), cx, move |this, piece, event, _, cx| {
            this.pane = Pane::Listing;
            if piece == Some(0) {
                return this.toggle_breakpoint(address, cx);
            }
            let operand = piece
                .and_then(|p| p.checked_sub(first))
                .and_then(|p| pieces.rows[n].operands.get(p));
            this.selection = operand
                .filter(|p| p.tint != Tint::Plain)
                .map(|p| Selection {
                    text: p.text.clone(),
                    kind: match p.tint {
                        Tint::Name(NameKind::Function | NameKind::Import) => TokenKind::Function,
                        Tint::Name(NameKind::Text) => TokenKind::Text,
                        Tint::Name(NameKind::Data) => TokenKind::Global,
                        Tint::Number => TokenKind::Number,
                        _ => TokenKind::Plain,
                    },
                    target: p.target,
                });
            this.select_instruction(address, true);
            this.pressed(event, cx);
        })
        .h(px(self.row_height()))
        .px_3()
        .min_w_full()
        .when(marked.contains(&address), |el| el.bg(theme::row_related()))
        .when(selected, |el| el.bg(theme::row_selected()))
        .when(is_current, |el| el.bg(theme::row_current()))
        .when(row.is_label && n > 0, |el| {
            el.border_t_1().border_color(theme::border_subtle())
        })
    }

    /// What follows a press on a word: a double click follows it, the right button opens the menu.
    pub(super) fn pressed(&mut self, event: &gpui::MouseDownEvent, cx: &mut Context<Self>) {
        if event.button == MouseButton::Right {
            let items = MENU
                .into_iter()
                .filter(|&command| self.can(command))
                .collect();
            self.open_menu(event.position, items);
        } else if event.click_count == 2 {
            self.follow(cx);
        }
    }

    /// The first piece of every line: a breakpoint, or where the program stands. A click here sets
    /// a breakpoint.
    fn push_mark(&self, line: &mut Line, addresses: &[u64], is_current: bool) {
        let has_breakpoint = addresses
            .iter()
            .any(|address| self.debug.breakpoints.contains(address));
        match (has_breakpoint, is_current) {
            (true, _) => line.push("● ", theme::breakpoint()),
            (false, true) => line.push("▶ ", theme::warn_fg()),
            (false, false) => line.push("  ", theme::text_muted()),
        }
    }

    fn comment(&self, address: u64) -> Option<String> {
        let comments = &self.project.as_ref()?.program.edits.annotations.comments;
        comments.get(&address).map(|text| text.replace('\n', " "))
    }

    /// Every other place where the selected word appears is marked too.
    fn match_background(&self, text: &str, pane: Pane) -> Option<gpui::Rgba> {
        let selection = self.selection.as_ref()?;
        let same = selection.text == text && text.trim().len() > 1
            || (selection.text == text && pane == self.pane);
        (same && selection.kind != TokenKind::Keyword && !text.trim().is_empty())
            .then(theme::token_match)
    }

    fn render_c(&self, open: Rc<Open>, cx: &mut Context<Self>) -> Div {
        let focused = self.pane == Pane::Code;
        let lines = &open.function.code.lines;
        let longest = longest(lines.iter().map(|line| line.indent + line.text().len()));
        let source = open
            .function
            .source
            .as_ref()
            .map(|s| format!("{}:{}", s.file, s.line));
        let count = lines.len();
        let note = self.comment(open.function.address);
        div()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                self.pane_header("C", source.unwrap_or_default(), focused)
                    .child(self.header_action("copy-c", "Copy", Command::CopyCode, cx)),
            )
            .children(note.map(|note| {
                div()
                    .flex_none()
                    .max_h(px(120.))
                    .overflow_hidden()
                    .m_2()
                    .mb_0()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(theme::bg_elevated())
                    .text_size(px(12.5))
                    .text_color(theme::text_secondary())
                    .child(note)
            }))
            .child(
                self.code_font().flex_1().min_h_0().child(
                    uniform_list(
                        "c",
                        count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|n| this.render_line(&open, n, cx))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(self.code_scroll.clone())
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(Some(longest))
                    .size_full()
                    .py_1(),
                ),
            )
    }

    fn render_line(&self, open: &Rc<Open>, n: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let source = &open.function.code.lines[n];
        let mut line = Line::default();
        let addresses = source.addresses();
        let current = self.debug.current();
        // The first instructions of a function belong to no line of C.
        let is_current = current
            .filter(|at| open.row_at(*at).is_some())
            .is_some_and(|at| open.line_at(at).unwrap_or(0) == n);
        self.push_mark(&mut line, &addresses, is_current);
        line.push(&format!("{:>4}  ", n + 1), theme::bytes_color());
        line.push(&" ".repeat(source.indent), theme::text_muted());
        for (at, token) in source.tokens.iter().enumerate() {
            let is_cursor = self.cursor == (n, at) && self.selection.is_some();
            let background = match is_cursor && self.pane == Pane::Code {
                true => Some(theme::selection()),
                false => self.match_background(&token.text, Pane::Code),
            };
            line.push_marked(&token.text, token_color(token.kind), background);
            if token.kind == TokenKind::Function {
                line.bold();
            }
        }
        // Comments of the instructions behind this line, shown once.
        for address in &addresses {
            let is_first = open.line_at(*address) == Some(n) && *address != open.function.address;
            if let Some(comment) = self.comment(*address).filter(|_| is_first) {
                line.push(&format!("  // {comment}"), theme::warn_fg());
            }
        }
        let selected = self.cursor.0 == n;
        let related = addresses.contains(&self.address);
        let breakpoint = addresses.iter().copied().min();
        line.row(("line", n), cx, move |this, piece, event, _, cx| {
            this.pane = Pane::Code;
            match piece {
                Some(0) => {
                    if let Some(address) = breakpoint {
                        this.toggle_breakpoint(address, cx);
                    }
                    return;
                }
                Some(piece) if piece >= 3 => this.set_cursor(n, piece - 3, true),
                _ => {
                    this.set_cursor(n, 0, true);
                    this.selection = None;
                }
            }
            this.pressed(event, cx);
        })
        .h(px(self.row_height()))
        .pl_1()
        .pr_4()
        .min_w_full()
        .when(related, |el| el.bg(theme::row_related()))
        .when(selected, |el| el.bg(theme::row_selected()))
        .when(is_current, |el| el.bg(theme::row_current()))
    }
}

/// The index of the largest value, which decides how far a list scrolls sideways.
fn longest(widths: impl Iterator<Item = usize>) -> usize {
    widths
        .enumerate()
        .max_by_key(|&(_, width)| width)
        .map_or(0, |(n, _)| n)
}

pub fn mnemonic_color(kind: Kind) -> gpui::Rgba {
    match kind {
        Kind::Plain => theme::mnem_default(),
        Kind::Control => theme::mnem_ctrl(),
        Kind::Stack => theme::mnem_stack(),
    }
}

pub fn shorten(text: &str, limit: usize) -> SharedString {
    if text.chars().count() <= limit {
        return text.to_string().into();
    }
    let kept: String = text.chars().take(limit - 1).collect();
    format!("{}…", kept.trim_end()).into()
}

/// The parts of a row that are shown in a node of the graph.
pub fn graph_line(row: &Row) -> String {
    let operands: String = row.operands.iter().map(|p| p.text.as_str()).collect();
    let note = row
        .note
        .as_ref()
        .map(|note| format!("  ; {}", shorten(note, 40)))
        .unwrap_or_default();
    format!("{:<7} {}{note}", row.mnemonic, shorten(&operands, 60))
}
