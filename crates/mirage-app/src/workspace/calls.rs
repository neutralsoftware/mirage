//! Who calls whom, as a tree.

use std::rc::Rc;

use gpui::{Context, UniformListScrollHandle, div, prelude::*, px, uniform_list};
use mirage_core::{Address, Branch, XrefKind, call_tree};

use super::text::Line;
use super::{Pane, Workspace};
use crate::project::{NameKind, Project, short_name};
use crate::theme;

const DEPTH: usize = 6;
const LIMIT: usize = 3000;

#[derive(Default)]
pub struct Calls {
    /// Follow callers instead of callees.
    upwards: bool,
    tree: Option<Rc<Vec<Branch>>>,
    scroll: UniformListScrollHandle,
}

impl Calls {
    pub fn forget(&mut self) {
        self.tree = None;
    }

    fn tree(&mut self, root: Address, project: &Project) -> Rc<Vec<Branch>> {
        let upwards = self.upwards;
        let make = || {
            let callers = |at: Address| {
                let mut out: Vec<Address> = project
                    .references(at)
                    .iter()
                    .filter(|x| matches!(x.kind, XrefKind::Call | XrefKind::Jump))
                    .filter_map(|x| project.function_around(x.from).map(|f| f.address))
                    .filter(|&caller| caller != at)
                    .collect();
                out.sort_unstable();
                out.dedup();
                out
            };
            let callees = |at: Address| project.program.call_graph.callees_of(at);
            Rc::new(match upwards {
                true => call_tree(&callers, root, DEPTH, LIMIT),
                false => call_tree(&callees, root, DEPTH, LIMIT),
            })
        };
        self.tree.get_or_insert_with(make).clone()
    }
}

impl Workspace {
    pub(super) fn render_calls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (Some(open), Some(project)) = (&self.open, &self.project) else {
            return div().into_any_element();
        };
        let tree = self.calls.tree(open.function.address, project);
        let choice =
            |id: &'static str, label: &'static str, upwards: bool, cx: &mut Context<Self>| {
                let active = self.calls.upwards == upwards;
                div()
                    .id(id)
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::text_muted())
                    .when(active, |el| {
                        el.bg(theme::bg_elevated())
                            .text_color(theme::text_primary())
                    })
                    .hover(|s| s.text_color(theme::text_primary()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.calls.upwards = upwards;
                        this.calls.forget();
                        cx.notify();
                    }))
            };
        let count = tree.len() - 1;
        let more = if tree.len() >= LIMIT { "+" } else { "" };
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
                    .gap_1()
                    .h(px(32.))
                    .px_2()
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .text_size(px(11.5))
                    .child(choice("callees", "Calls", false, cx))
                    .child(choice("callers", "Called by", true, cx))
                    .child(
                        div()
                            .ml_2()
                            .text_color(theme::text_muted())
                            .child(format!("{count}{more} functions")),
                    ),
            )
            .child(
                self.code_font()
                    .line_height(px((self.settings.code_size * 1.5).floor()))
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list(
                            "calls",
                            tree.len(),
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .map(|n| this.render_branch(&tree, n, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(self.calls.scroll.clone())
                        .size_full()
                        .p_4(),
                    ),
            )
            .into_any_element()
    }

    fn render_branch(
        &self,
        tree: &[Branch],
        n: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let branch = &tree[n];
        let address = branch.address;
        let mut line = Line::default();
        line.push(&branch.prefix, theme::border_accent());
        if let Some(project) = &self.project {
            let color = match project.name(address) {
                Some((_, NameKind::Import)) => theme::c_keyword(),
                _ => theme::text_primary(),
            };
            line.push(&short_name(&project.label(address)), color);
            if n == 0 {
                line.bold();
            }
            let hint = project
                .function(address)
                .filter(|f| f.is_auto_named())
                .and_then(|f| f.hint.clone());
            if let Some(hint) = hint {
                line.push(&format!("  {hint}"), theme::text_muted());
            }
        }
        if branch.repeated {
            line.push("  ↑", theme::text_muted());
        }
        line.row(("branch", n), cx, move |this, _, event, _, cx| {
            this.pane = Pane::Main;
            if event.click_count == 2 || n > 0 {
                this.go_to(address, cx);
            }
        })
        .h(px((self.settings.code_size * 1.5).floor()))
        .px_1()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme::bg_hover()))
    }
}
