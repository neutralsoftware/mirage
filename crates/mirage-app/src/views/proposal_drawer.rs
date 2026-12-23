use gpui::{Context, FontWeight, div, prelude::*, px};
use mirage_core::EditKind;

use crate::theme;
use crate::views::workspace::MirageWorkspace;

pub fn render_proposal_drawer(
    ws: &mut MirageWorkspace,
    cx: &mut Context<MirageWorkspace>,
) -> impl IntoElement {
    let pending = ws.pending_proposals.clone();
    let count = pending.len();

    div()
        .h(px(236.0))
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::BG_PANEL)
        .border_t_1()
        .border_color(theme::BORDER_SUBTLE)
        // Drawer header
        .child(
            div()
                .h(px(36.0))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme::BORDER_SUBTLE)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT_PRIMARY)
                                .child("Pending AI Proposals"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_full()
                                .bg(if count > 0 {
                                    theme::ACCENT_SOFT
                                } else {
                                    theme::BG_ELEVATED
                                })
                                .text_xs()
                                .text_color(if count > 0 {
                                    theme::ACCENT
                                } else {
                                    theme::TEXT_MUTED
                                })
                                .child(format!("{count}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(drawer_button("drawer-undo", "Undo", cx.listener(|this, _ev, _w, cx| {
                            this.undo_last_edit(cx);
                        })))
                        .child(drawer_button("drawer-redo", "Redo", cx.listener(|this, _ev, _w, cx| {
                            this.redo_last_edit(cx);
                        })))
                        .child(drawer_button("drawer-refresh", "Refresh", cx.listener(|this, _ev, _w, cx| {
                            this.refresh_db_now(cx);
                        })))
                        .child(drawer_button("drawer-close", "×", cx.listener(|this, _ev, _w, cx| {
                            this.toggle_proposals_drawer(cx);
                        }))),
                ),
        )
        // Proposal cards list
        .child(
            div()
                .id("proposal-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(if pending.is_empty() {
                    div()
                        .py_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::TEXT_SECONDARY)
                                .child("No pending agent proposals"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::TEXT_MUTED)
                                .child("Proposals staged via mirage-mcp appear here automatically as git-style diffs."),
                        )
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(pending.into_iter().map(|entry| {
                            let edit_id = entry.id;
                            let addr = entry.address;
                            let kind_label = match entry.kind {
                                EditKind::Rename => "Rename".to_string(),
                                EditKind::Comment => "Comment".to_string(),
                                EditKind::FunctionSignature => "Signature".to_string(),
                                EditKind::RecoveredType => {
                                    if entry.slot.is_empty() {
                                        "Type".to_string()
                                    } else {
                                        format!("Type · {}", entry.slot)
                                    }
                                }
                            };
                            let prev_text = entry
                                .previous_value
                                .unwrap_or_else(|| "(none)".to_string());
                            let rationale = entry.rationale.clone();
                            let confidence = entry
                                .confidence
                                .map(|c| format!("{}%", (c * 100.0).round() as i32));

                            div()
                                .w_full()
                                .rounded_lg()
                                .bg(theme::BG_ELEVATED)
                                .border_1()
                                .border_color(theme::BORDER_SUBTLE)
                                .p_2p5()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                // Meta header row
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(theme::ACCENT_SOFT)
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::ACCENT)
                                                        .child("Agent"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::TEXT_PRIMARY)
                                                        .child(kind_label),
                                                )
                                                .child(
                                                    div()
                                                        .id(("prop-jump", edit_id as usize))
                                                        .cursor_pointer()
                                                        .font_family(theme::FONT_MONO)
                                                        .text_xs()
                                                        .text_color(theme::ADDR_COLOR)
                                                        .hover(|s| s.text_color(theme::ACCENT))
                                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                            this.select_function(addr, cx);
                                                        }))
                                                        .child(format!("{addr:#x}")),
                                                )
                                                .when_some(confidence, |el, pct| {
                                                    el.child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded_sm()
                                                            .bg(theme::WARN_BG)
                                                            .text_xs()
                                                            .text_color(theme::WARN_FG)
                                                            .child(pct),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    div()
                                                        .id(("prop-accept", edit_id as usize))
                                                        .px_2p5()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .bg(theme::DIFF_ADD_BG)
                                                        .border_1()
                                                        .border_color(theme::BORDER_SUBTLE)
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::DIFF_ADD_FG)
                                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                            this.accept_proposal(edit_id, cx);
                                                        }))
                                                        .child("Accept"),
                                                )
                                                .child(
                                                    div()
                                                        .id(("prop-reject", edit_id as usize))
                                                        .px_2p5()
                                                        .py_0p5()
                                                        .rounded_md()
                                                        .cursor_pointer()
                                                        .bg(theme::DIFF_DEL_BG)
                                                        .border_1()
                                                        .border_color(theme::BORDER_SUBTLE)
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::DIFF_DEL_FG)
                                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                            this.reject_proposal(edit_id, cx);
                                                        }))
                                                        .child("Reject"),
                                                ),
                                        ),
                                )
                                // Git-style diff block
                                .child(
                                    div()
                                        .rounded_md()
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(theme::BORDER_SUBTLE)
                                        .font_family(theme::FONT_MONO)
                                        .text_xs()
                                        .child(
                                            div()
                                                .px_2p5()
                                                .py_0p5()
                                                .bg(theme::DIFF_DEL_BG)
                                                .text_color(theme::DIFF_DEL_FG)
                                                .child(format!("- {prev_text}")),
                                        )
                                        .child(
                                            div()
                                                .px_2p5()
                                                .py_0p5()
                                                .bg(theme::DIFF_ADD_BG)
                                                .text_color(theme::DIFF_ADD_FG)
                                                .child(format!("+ {}", entry.new_value)),
                                        ),
                                )
                                .when_some(rationale, |el, text| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::TEXT_MUTED)
                                            .child(format!("Rationale: {text}")),
                                    )
                                })
                        }))
                        .into_any_element()
                }),
        )
}

fn drawer_button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded_md()
        .cursor_pointer()
        .bg(theme::BG_ELEVATED)
        .border_1()
        .border_color(theme::BORDER_SUBTLE)
        .hover(|s| s.bg(theme::BG_HOVER))
        .text_xs()
        .text_color(theme::TEXT_SECONDARY)
        .on_click(on_click)
        .child(label)
}
