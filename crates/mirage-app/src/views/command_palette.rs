use gpui::{Context, FontWeight, div, prelude::*, px};

use crate::theme;
use crate::views::workspace::{MirageWorkspace, PaletteAction};

pub fn render_command_palette(
    ws: &mut MirageWorkspace,
    cx: &mut Context<MirageWorkspace>,
) -> impl IntoElement {
    let items = ws.palette_items();
    let selected = ws.palette_selected.min(items.len().saturating_sub(1));
    let query_text = if ws.palette_query.is_empty() {
        "Jump to symbol/0xaddr, or run a command...".to_string()
    } else {
        ws.palette_query.clone()
    };

    div()
        .id("palette-backdrop")
        .absolute()
        .inset_0()
        .bg(theme::palette_backdrop())
        .flex()
        .justify_center()
        .items_start()
        .pt(px(96.0))
        .on_click(cx.listener(|this, _ev, _window, cx| {
            this.close_palette(cx);
        }))
        .child(
            div()
                .id("palette-card")
                .w(px(560.0))
                .max_h(px(420.0))
                .rounded_xl()
                .bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_accent())
                .shadow_lg()
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_click(|_ev, _window, _cx| {
                    // Absorb clicks inside the modal so backdrop click does not close it.
                })
                // Centered search input
                .child(
                    div()
                        .px_4()
                        .py_3()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .border_b_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .font_family(theme::FONT_MONO)
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::accent())
                                .child(">"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(if ws.palette_query.is_empty() {
                                    theme::text_muted()
                                } else {
                                    theme::text_primary()
                                })
                                .child(format!(
                                    "{query_text}{}",
                                    if ws.palette_query.is_empty() { "" } else { "|" }
                                )),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme::bg_panel())
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("ESC"),
                        ),
                )
                // Ranked results
                .child(
                    div()
                        .id("palette-results")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(if items.is_empty() {
                            div()
                                .px_3()
                                .py_4()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("No matching commands or symbols")
                                .into_any_element()
                        } else {
                            div()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(items.into_iter().enumerate().map(|(ix, item)| {
                                    let is_selected = ix == selected;
                                    let action = item.action.clone();
                                    let badge = match item.action {
                                        PaletteAction::JumpToAddress(_) => "JUMP",
                                        _ => "CMD",
                                    };
                                    div()
                                        .id(("palette-item", ix))
                                        .w_full()
                                        .px_3()
                                        .py_2()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .bg(if is_selected {
                                            theme::bg_active_pill()
                                        } else {
                                            theme::bg_elevated()
                                        })
                                        .hover(|s| s.bg(theme::bg_hover()))
                                        .on_click(cx.listener(move |this, _ev, window, cx| {
                                            this.execute_palette_action(action.clone(), window, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2p5()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(if is_selected {
                                                            theme::accent_soft()
                                                        } else {
                                                            theme::bg_panel()
                                                        })
                                                        .text_xs()
                                                        .text_color(if is_selected {
                                                            theme::accent()
                                                        } else {
                                                            theme::text_muted()
                                                        })
                                                        .child(badge),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme::text_primary())
                                                        .child(item.label),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .font_family(theme::FONT_MONO)
                                                .text_xs()
                                                .text_color(theme::text_muted())
                                                .child(item.detail),
                                        )
                                }))
                                .into_any_element()
                        }),
                ),
        )
}
