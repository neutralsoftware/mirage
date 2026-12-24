//! The control flow of a function, drawn with box characters.

use std::rc::Rc;

use gpui::{Context, ListHorizontalSizingBehavior, Window, div, prelude::*, px, uniform_list};
use mirage_core::{Address, EdgeKind, Ink, TextGraph};

use super::code::{graph_line, mnemonic_color};
use super::text::Line;
use super::{Open, Pane, Workspace};
use crate::command::Command;
use crate::theme;

/// Longer blocks are cut, so that one of them does not push everything else out of sight.
const BLOCK_ROWS: usize = 40;

impl Open {
    pub fn graph(&self) -> &TextGraph {
        self.graph.get_or_init(|| {
            let blocks = &self.function.flow.blocks;
            let texts: Vec<Vec<String>> = blocks
                .iter()
                .map(|block| {
                    let rows = &self.rows[block.instructions.clone()];
                    let mut lines = vec![format!("{:x}", block.start)];
                    lines.extend(rows.iter().take(BLOCK_ROWS).map(graph_line));
                    if rows.len() > BLOCK_ROWS {
                        lines.push(format!("… {} more", rows.len() - BLOCK_ROWS));
                    }
                    lines
                })
                .collect();
            let edges: Vec<(usize, usize, EdgeKind)> = blocks
                .iter()
                .enumerate()
                .flat_map(|(from, b)| b.successors.iter().map(move |&(to, kind)| (from, to, kind)))
                .collect();
            TextGraph::draw(&texts, &edges)
        })
    }

    /// The instruction drawn in a row of a node. The first row holds the block's address.
    fn drawn_at(&self, node: usize, row: usize) -> Option<usize> {
        let block = self.function.flow.blocks.get(node)?;
        let line = row.checked_sub(self.graph().nodes.get(node)?.y + 1)?;
        let instruction = block.instructions.start + line.saturating_sub(1);
        block
            .instructions
            .contains(&instruction)
            .then_some(instruction)
    }

    fn node_at(&self, address: Address) -> Option<usize> {
        let at = self.row_at(address)?;
        self.function
            .flow
            .blocks
            .iter()
            .position(|b| b.instructions.contains(&at))
    }

    pub fn graph_row(&self, address: Address) -> Option<usize> {
        let at = self.row_at(address)?;
        let blocks = &self.function.flow.blocks;
        let node = self.node_at(address)?;
        let line = (at - blocks[node].instructions.start).min(BLOCK_ROWS);
        Some(self.graph().nodes.get(node)?.y + 2 + line)
    }
}

impl Workspace {
    /// Scrolls sideways when the selected block is out of sight. Large graphs are very wide.
    fn center_node(&mut self, open: &Open, window: &mut Window) {
        let node = open.node_at(self.address).unwrap_or(0);
        let wanted = Some((open.function.address, node));
        let Some(place) = open
            .graph()
            .nodes
            .get(node)
            .filter(|_| self.graph_shown != wanted)
        else {
            return;
        };
        let handle = self.graph_scroll.0.borrow().base_handle.clone();
        let view = handle.bounds().size.width;
        if view <= px(0.) {
            // Its size is known after the first frame.
            return window.on_next_frame(|window, _| window.refresh());
        }
        let text = window.text_system();
        let font = text.resolve_font(&gpui::font(theme::FONT_MONO));
        let Ok(letter) = text.advance(font, px(self.settings.code_size), '0') else {
            return;
        };
        let (left, width) = (
            letter.width * place.x as f32,
            letter.width * place.width as f32,
        );
        let mut offset = handle.offset();
        let is_visible = left + offset.x >= px(0.) && left + width + offset.x <= view;
        if !is_visible
            || self
                .graph_shown
                .is_none_or(|(function, _)| function != open.function.address)
        {
            offset.x = ((view - width) / 2. - left).min(px(0.));
            handle.set_offset(offset);
        }
        self.graph_shown = wanted;
    }

    pub(super) fn render_graph(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(open) = self.open.clone() else {
            return div().into_any_element();
        };
        self.center_node(&open, window);
        let graph = open.graph();
        let rows = graph.rows.len();
        let key = |color, text| {
            div()
                .flex()
                .gap_1p5()
                .items_center()
                .child(div().w(px(14.)).h(px(2.)).bg(color))
                .child(text)
        };
        let blocks = open.function.flow.blocks.len();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::bg_panel())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_4()
                    .h(px(28.))
                    .px_3()
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(format!(
                        "{blocks} block{}",
                        if blocks == 1 { "" } else { "s" }
                    ))
                    .child(key(theme::edge_taken(), "taken"))
                    .child(key(theme::edge_not_taken(), "not taken"))
                    .child(key(theme::text_muted(), "always"))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("copy-graph")
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme::text_primary()))
                            .child("Copy as text")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.run(Command::CopyGraph, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(self.settings.code_size))
                    // Box characters only join up when the lines touch.
                    .line_height(px(self.graph_row_height()))
                    .child(
                        uniform_list(
                            "graph",
                            rows,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .map(|n| this.render_graph_row(&open, n, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(self.graph_scroll.clone())
                        .with_horizontal_sizing_behavior(
                            ListHorizontalSizingBehavior::Unconstrained,
                        )
                        .size_full()
                        .p_4(),
                    ),
            )
            .into_any_element()
    }

    fn graph_row_height(&self) -> f32 {
        (self.settings.code_size * 1.3).floor()
    }

    fn render_graph_row(
        &self,
        open: &Rc<Open>,
        n: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row = &open.graph().rows[n];
        let selected = open.row_at(self.address);
        let mut line = Line::default();
        // Node behind each piece of the line.
        let mut owners = Vec::new();
        let mut at = 0;
        while at < row.len() {
            let ink = row[at].1;
            let len = row[at..]
                .iter()
                .take_while(|(_, other)| *other == ink)
                .count();
            let text: String = row[at..at + len].iter().map(|(c, _)| c).collect();
            at += len;
            match ink {
                Ink::Blank => {
                    line.push(&text, theme::text_muted());
                    owners.push(None);
                }
                Ink::Edge(kind) => {
                    let color = match kind {
                        EdgeKind::Taken => theme::edge_taken(),
                        EdgeKind::NotTaken => theme::edge_not_taken(),
                        EdgeKind::Always => theme::text_muted(),
                    };
                    line.push(&text, color);
                    owners.push(None);
                }
                Ink::Border(node) => {
                    let is_active = selected.is_some_and(|at| {
                        open.function.flow.blocks[node].instructions.contains(&at)
                    });
                    let color = if is_active {
                        theme::text_primary()
                    } else {
                        theme::border_accent()
                    };
                    line.push(&text, color);
                    owners.push(Some(node));
                }
                Ink::Text(node) => {
                    let instruction = open.drawn_at(node, n);
                    let is_title = n == open.graph().nodes[node].y + 1;
                    let background =
                        (instruction.is_some() && instruction == selected && !is_title)
                            .then(theme::selection);
                    if is_title {
                        line.push(&text, theme::addr_color());
                        owners.push(Some(node));
                        continue;
                    }
                    let (mnemonic, rest) = text.split_at(text.find(' ').unwrap_or(text.len()));
                    let color = instruction
                        .map_or(theme::text_muted(), |i| mnemonic_color(open.rows[i].kind));
                    line.push_marked(mnemonic, color, background);
                    let (operands, note) = rest.split_at(rest.find("  ; ").unwrap_or(rest.len()));
                    line.push_marked(operands, theme::operand_color(), background);
                    line.push_marked(note, theme::c_comment(), background);
                    owners.extend([Some(node); 3]);
                }
            }
        }
        let open = open.clone();
        line.row(("graph-row", n), cx, move |this, piece, event, _, cx| {
            this.pane = Pane::Main;
            let node = piece.and_then(|p| owners.get(p).copied().flatten());
            if let Some(at) = node.and_then(|node| open.drawn_at(node, n)) {
                this.selection = None;
                this.select_instruction(open.rows[at].address, true);
                this.pressed(event, cx);
            }
        })
        .h(px(self.graph_row_height()))
    }
}
