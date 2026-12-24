//! The panel on the right: details about the selection, or the proposals of an agent.

use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px};
use mirage_core::{Address, EditEntry, EditKind, FunctionOrigin, TokenKind};

use super::text::{caption, shorten};
use super::{Pane, Side, View, Workspace};
use crate::command::Command;
use crate::project::{NameKind, Project};
use crate::theme;

const SHOWN: usize = 40;

fn section(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .px_3()
        .py_2p5()
        .border_t_1()
        .border_color(theme::border_subtle())
        .child(caption(title).mb_1p5())
}

fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(theme::FONT_MONO)
        .text_size(px(11.5))
        .line_height(px(18.))
        .child(text.into())
}

fn origin(origin: FunctionOrigin) -> &'static str {
    match origin {
        FunctionOrigin::DebugInfo => "Named by debug information",
        FunctionOrigin::SymbolTable => "Named by the symbol table",
        FunctionOrigin::DynamicSymbol => "Dynamic symbol",
        FunctionOrigin::ImportStub => "Imported",
        FunctionOrigin::ExportTable => "Exported",
        FunctionOrigin::Library => "Library signature",
        FunctionOrigin::EntryFallback => "Entry point",
        FunctionOrigin::Discovered | FunctionOrigin::Requested => "Found by analysis",
    }
}

/// A C definition with the offsets of its fields in front, where they line up.
fn definition_lines(definition: &str) -> Vec<Div> {
    definition
        .lines()
        .take(400)
        .map(|line| {
            let (code, offset) = match line.split_once("// ") {
                Some((code, offset)) => (code.trim_end(), offset),
                None => (line, ""),
            };
            let indent = code.len() - code.trim_start().len();
            div()
                .flex()
                .gap_2()
                .when(indent > 0 && !offset.is_empty(), |el| {
                    el.child(
                        mono(offset.to_string())
                            .w(px(40.))
                            .flex_none()
                            .text_color(theme::text_muted()),
                    )
                })
                .when(indent > 0 && offset.is_empty(), |el| {
                    el.child(div().w(px(12.)).flex_none())
                })
                .child(mono(code.trim_start().to_string()).flex_1().min_w_0())
                .when(indent == 0 && !offset.is_empty(), |el| {
                    el.child(
                        mono(offset.to_string())
                            .flex_none()
                            .text_color(theme::text_muted()),
                    )
                })
        })
        .collect()
}

impl Workspace {
    pub(super) fn render_side(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .id("side")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(self.side_width))
            .h_full()
            .overflow_y_scroll()
            .bg(theme::bg_sidebar());
        match self.side {
            Side::Chat => panel.child(self.render_chat(cx)),
            Side::Debug => panel.child(self.render_debug(cx)),
            Side::Proposals => panel.child(self.render_proposals(cx)),
            _ => panel.child(self.render_details(cx)),
        }
    }

    fn render_details(&self, cx: &mut Context<Self>) -> Div {
        let Some(project) = &self.project else {
            return div();
        };
        if self.view == View::Types {
            let Some(definition) = self.selected_type() else {
                return div();
            };
            return div().p_3().children(definition_lines(&definition));
        }
        let subject = self.subject();
        let name = project.label(subject);
        let kind = match project.name(subject) {
            Some((_, NameKind::Function)) => "Function",
            Some((_, NameKind::Import)) => "Imported function",
            Some((_, NameKind::Text)) => "String",
            Some((_, NameKind::Data)) => "Data",
            None if project.function_around(subject).is_some() => "Instruction",
            None => "Address",
        };
        let place = project
            .section(subject)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let function = project.function(subject);
        let references = project.references(subject);
        let count = references.len();
        let is_open = self
            .open
            .as_ref()
            .is_some_and(|open| open.function.address == subject);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        mono(name)
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .max_h(px(76.))
                            .overflow_hidden(),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::text_muted())
                            .child(format!("{kind}  ·  {subject:#x}  ·  {place}")),
                    )
                    .children(function.map(|f| {
                        let size = f
                            .size_hint
                            .map(|size| format!("  ·  {size} bytes"))
                            .unwrap_or_default();
                        let library = f
                            .library
                            .as_ref()
                            .map(|l| format!("  ·  {l}"))
                            .unwrap_or_default();
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::text_muted())
                            .child(format!("{}{size}{library}", origin(f.origin)))
                    }))
                    .children(
                        function
                            .and_then(|f| project.signature(f))
                            .map(|signature| {
                                mono(signature).mt_1().text_color(theme::text_secondary())
                            }),
                    )
                    .child(
                        div().flex().flex_wrap().gap_1().mt_2().children(
                            [
                                Command::Rename,
                                Command::Retype,
                                Command::Comment,
                                Command::References,
                            ]
                            .into_iter()
                            .filter(|c| *c != Command::Retype || function.is_some())
                            .map(|command| self.chip(command, cx)),
                        ),
                    ),
            )
            .children(self.render_variable(project))
            .child(
                section(format!("USED BY {count}"))
                    .when(count == 0, |el| {
                        el.child(
                            div()
                                .text_color(theme::text_muted())
                                .child("Nothing points here"),
                        )
                    })
                    .children(references.iter().take(SHOWN).enumerate().map(|(n, x)| {
                        let from = x.from;
                        self.link(
                            ("used-by", n),
                            project.label(from),
                            x.kind.label(),
                            from,
                            cx,
                        )
                    }))
                    .when(count > SHOWN, |el| {
                        el.child(
                            div()
                                .id("all-references")
                                .mt_1()
                                .cursor_pointer()
                                .text_color(theme::text_secondary())
                                .hover(|s| s.text_color(theme::text_primary()))
                                .child(format!("Show all {count}"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.run(Command::References, cx)),
                                ),
                        )
                    }),
            )
            .when(is_open, |el| {
                el.children(self.render_function_details(project, cx))
            })
    }

    fn chip(&self, command: Command, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = match command {
            Command::Retype => "Type",
            Command::References => "References",
            other => other.entry().title,
        };
        div()
            .id(label)
            .flex()
            .gap_1p5()
            .px_2()
            .py_0p5()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .text_size(px(11.5))
            .hover(|s| s.bg(theme::bg_active_pill()))
            .child(label)
            .child(div().text_color(theme::text_muted()).child(command.keys()))
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
    }

    fn link(
        &self,
        id: (&'static str, usize),
        text: String,
        detail: &'static str,
        to: Address,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .gap_2()
            .px_1()
            .mx(px(-4.))
            .rounded_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()))
            .child(
                mono(shorten(
                    &text,
                    ((self.side_width - 36.) / 6.9) as usize - detail.len(),
                ))
                .flex_1()
                .min_w_0()
                .truncate(),
            )
            .child(mono(detail).flex_none().text_color(theme::text_muted()))
            .on_click(cx.listener(move |this, _, _, cx| this.go_to(to, cx)))
    }

    /// The selected variable, with the definition of its type.
    fn render_variable(&self, project: &Project) -> Option<Div> {
        let selection = self.selection.as_ref()?;
        let (title, ty) = match selection.kind {
            TokenKind::Variable | TokenKind::Param => {
                let local = self
                    .open
                    .as_ref()?
                    .function
                    .code
                    .locals
                    .iter()
                    .find(|l| l.name == selection.text)?;
                (
                    format!("{}  ·  {}", local.name, local.storage),
                    local.ty.clone(),
                )
            }
            TokenKind::Type => (selection.text.clone(), selection.text.clone()),
            _ => return None,
        };
        let words = ty.split(|c: char| !c.is_alphanumeric() && c != '_');
        let definition = words
            .filter_map(|word| project.program.types.types.get(word))
            .next();
        Some(
            section("SELECTED")
                .child(mono(title).font_weight(FontWeight::MEDIUM))
                .when(selection.kind != TokenKind::Type, |el| {
                    el.child(mono(ty).text_color(theme::c_type()))
                })
                .children(definition.map(|definition| {
                    div()
                        .mt_2()
                        .p_2()
                        .rounded_md()
                        .bg(theme::bg_panel())
                        .children(definition_lines(&definition.definition()))
                })),
        )
    }

    fn render_function_details(&self, project: &Project, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let locals = &open.function.code.locals;
        if !locals.is_empty() {
            out.push(section(format!("VARIABLES {}", locals.len())).children(
                locals.iter().take(SHOWN).enumerate().map(|(n, local)| {
                    let name = local.name.clone();
                    div()
                        .id(("local", n))
                        .flex()
                        .gap_2()
                        .px_1()
                        .mx(px(-4.))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::bg_hover()))
                        .child(
                            mono(local.name.clone())
                                .flex_none()
                                .max_w(px(150.))
                                .truncate()
                                .text_color(if local.is_param {
                                    theme::c_param()
                                } else {
                                    theme::text_primary()
                                }),
                        )
                        .child(
                            mono(local.ty.clone())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text_muted()),
                        )
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            this.pane = Pane::Code;
                            this.select_variable(&name);
                            if event.click_count() == 2 {
                                this.run(Command::Rename, cx);
                            }
                            cx.notify();
                        }))
                }),
            ));
        }
        let end = open
            .function
            .instructions
            .last()
            .map_or(open.function.address, |i| i.address + 1);
        let mut uses: Vec<Address> = Vec::new();
        for x in project.program.xrefs.from_range(open.function.address, end) {
            let is_inside = (open.function.address..end).contains(&x.to);
            if !is_inside && !uses.contains(&x.to) && project.name(x.to).is_some() {
                uses.push(x.to);
            }
        }
        if !uses.is_empty() {
            let title = format!("USES {}", uses.len());
            out.push(
                section(title).children(uses.into_iter().take(SHOWN).enumerate().map(|(n, to)| {
                    let kind = match project.name(to) {
                        Some((_, NameKind::Text)) => "text",
                        Some((_, NameKind::Data)) => "data",
                        _ => "call",
                    };
                    self.link(("uses", n), project.label(to), kind, to, cx)
                })),
            );
        }
        let overlays = &open.function.heuristics.overlays;
        if !overlays.is_empty() {
            out.push(
                section("OBSERVATIONS").children(overlays.iter().take(8).enumerate().map(
                    |(n, o)| {
                        self.link(
                            ("overlay", n),
                            format!("{}  {}", o.label, o.detail),
                            "",
                            o.address,
                            cx,
                        )
                    },
                )),
            );
        }
        out
    }

    /// Puts the cursor on the first use of a variable.
    fn select_variable(&mut self, name: &str) {
        let Some(open) = self.open.clone() else {
            return;
        };
        for (n, line) in open.function.code.lines.iter().enumerate() {
            let is_it = |t: &mirage_core::CodeToken| {
                t.text == name && matches!(t.kind, TokenKind::Variable | TokenKind::Param)
            };
            if let Some(token) = line.tokens.iter().position(is_it) {
                self.set_cursor(n, token, true);
                self.code_scroll
                    .scroll_to_item(n, gpui::ScrollStrategy::Center);
                return;
            }
        }
    }

    fn render_proposals(&self, cx: &mut Context<Self>) -> Div {
        let Some(project) = &self.project else {
            return div();
        };
        let proposals = &project.program.edits.proposals;
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Proposals"))
                    .when(proposals.len() > 1, |el| {
                        el.child(
                            div()
                                .id("accept-all")
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(theme::text_secondary())
                                .hover(|s| s.text_color(theme::text_primary()))
                                .child("Accept all")
                                .on_click(cx.listener(|this, _, _, cx| this.accept_all(cx))),
                        )
                    }),
            )
            .when(proposals.is_empty(), |el| {
                el.child(
                    div()
                        .px_3()
                        .text_color(theme::text_secondary())
                        .child(format!(
                            "Changes suggested by an AI wait here for you. Press {} to ask about the \
                             open function, or connect an agent through mirage-mcp.",
                            Command::Ask.keys()
                        )),
                )
            })
            .children(proposals.iter().map(|entry| self.render_proposal(project, entry, cx)))
    }

    fn render_proposal(&self, project: &Project, entry: &EditEntry, cx: &mut Context<Self>) -> Div {
        let (id, address) = (entry.id, entry.address);
        let title = match entry.kind {
            EditKind::Rename => "Rename function",
            EditKind::Comment => "Comment",
            EditKind::FunctionSignature => "Signature",
            EditKind::RecoveredType => "Type of variable",
            EditKind::LocalRename => "Rename variable",
            EditKind::TypeHeader => "C declarations",
            EditKind::Bookmark => "Bookmark",
            EditKind::Patch => "Change bytes",
        };
        let old = match entry.kind {
            EditKind::Rename => Some(project.label(address)),
            _ if !entry.slot.is_empty() => Some(entry.slot.clone()),
            _ => entry.previous_value.clone(),
        };
        let button = |name: &'static str, primary: bool| {
            div()
                .id((name, id as usize))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(12.))
                .when(primary, |el| {
                    el.bg(theme::accent()).text_color(theme::accent_ink())
                })
                .when(!primary, |el| el.bg(theme::bg_elevated()))
                .hover(|s| s.opacity(0.85))
                .child(name)
        };
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .mx_2()
            .mb_2()
            .p_3()
            .rounded_lg()
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .id(("where", id as usize))
                    .flex()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .hover(|s| s.text_color(theme::text_primary()))
                    .child(title)
                    .child(mono(project.label(address)).truncate())
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(address, cx))),
            )
            .children(old.map(|old| {
                mono(old)
                    .truncate()
                    .when(entry.kind != EditKind::RecoveredType, |el| {
                        el.line_through()
                    })
                    .text_color(theme::text_muted())
            }))
            .child(mono(entry.new_value.clone()))
            .children(entry.rationale.clone().map(|why| {
                div()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .child(why)
            }))
            .child(
                div()
                    .flex()
                    .gap_1p5()
                    .mt_1()
                    .child(
                        button("Accept", true).on_click(cx.listener(move |this, _, _, cx| {
                            this.change(cx, move |worker| worker.accept(id));
                        })),
                    )
                    .child(
                        button("Reject", false).on_click(cx.listener(move |this, _, _, cx| {
                            this.change(cx, move |worker| worker.reject(id));
                        })),
                    ),
            )
    }

    pub(super) fn accept_all(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let ids: Vec<i64> = project
            .program
            .edits
            .proposals
            .iter()
            .map(|entry| entry.id)
            .collect();
        self.change(cx, move |worker| {
            let mut last = Err("There are no proposals".to_string());
            for id in ids {
                last = Ok(worker.accept(id)?);
            }
            last
        });
    }
}
