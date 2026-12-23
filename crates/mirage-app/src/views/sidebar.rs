use gpui::{Context, FontWeight, SharedString, div, prelude::*, px, uniform_list};
use mirage_core::FunctionOrigin;

use crate::theme;
use crate::views::workspace::MirageWorkspace;

pub fn render_sidebar(
    ws: &mut MirageWorkspace,
    cx: &mut Context<MirageWorkspace>,
) -> impl IntoElement {
    let filter_focused = ws.is_sidebar_filter_focused();
    let count = ws.filtered_functions.len();
    let query_display = if ws.sidebar_query.is_empty() {
        "Filter functions...".to_string()
    } else {
        ws.sidebar_query.clone()
    };

    div()
        .w(px(238.0))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(theme::bg_sidebar())
        .border_r_1()
        .border_color(theme::border_subtle())
        // Search pill header
        .child(
            div().px_3().pt_3().pb_2().child(
                div()
                    .id("sidebar-filter-box")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(if filter_focused {
                        theme::bg_elevated()
                    } else {
                        theme::bg_panel()
                    })
                    .border_1()
                    .border_color(if filter_focused {
                        theme::border_accent()
                    } else {
                        theme::border_subtle()
                    })
                    .cursor_text()
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.focus_sidebar_filter(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(if ws.sidebar_query.is_empty() {
                                theme::text_muted()
                            } else {
                                theme::text_primary()
                            })
                            .child(format!(
                                "{query_display}{}",
                                if filter_focused { "|" } else { "" }
                            )),
                    )
                    .child(if ws.sidebar_query.is_empty() {
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme::bg_elevated())
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child("/")
                            .into_any_element()
                    } else {
                        div()
                            .id("sidebar-filter-clear")
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .hover(|s| s.bg(theme::bg_hover()))
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.clear_sidebar_filter(cx);
                            }))
                            .child("×")
                            .into_any_element()
                    }),
            ),
        )
        // Section label
        .child(
            div()
                .px_4()
                .pb_1p5()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_muted())
                .child("FUNCTIONS")
                .child(format!("{count}")),
        )
        // Virtualized function list
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px_2()
                .pb_2()
                .child(if count == 0 {
                    div()
                        .px_3()
                        .py_4()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(if ws.functions.is_empty() {
                            "No functions discovered"
                        } else {
                            "No matches"
                        })
                        .into_any_element()
                } else {
                    uniform_list(
                        "mirage-fn-list",
                        count,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            let mut rows = Vec::with_capacity(range.len());
                            for list_ix in range {
                                let Some(&fn_ix) = this.filtered_functions.get(list_ix) else {
                                    continue;
                                };
                                let Some(func) = this.functions.get(fn_ix) else {
                                    continue;
                                };
                                let addr = func.address;
                                let is_selected = this.selected_addr == Some(addr);
                                let accepted = this.annotations.renames.get(&addr);
                                let display_name: SharedString = accepted
                                    .cloned()
                                    .unwrap_or_else(|| func.name.clone())
                                    .into();
                                let is_renamed = accepted.is_some();
                                let origin_tag = origin_badge(func.origin);
                                let addr_text = format!("{addr:#x}");

                                rows.push(
                                    div()
                                        .id(("fn-row", list_ix))
                                        .w_full()
                                        .h(px(39.0))
                                        .px_2p5()
                                        .rounded_lg()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .cursor_pointer()
                                        .bg(if is_selected {
                                            theme::bg_active_pill()
                                        } else {
                                            theme::bg_sidebar()
                                        })
                                        .hover(|s| {
                                            if is_selected {
                                                s
                                            } else {
                                                s.bg(theme::bg_hover())
                                            }
                                        })
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.focus_functions();
                                            this.select_function(addr, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1p5()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_color(theme::accent())
                                                                .text_xs()
                                                                .child("ƒ"),
                                                        )
                                                        .when(is_renamed, |el| {
                                                            el.child(
                                                                div()
                                                                    .size(px(6.0))
                                                                    .flex_none()
                                                                    .rounded_full()
                                                                    .bg(theme::accent()),
                                                            )
                                                        })
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .text_xs()
                                                                .font_weight(if is_selected {
                                                                    FontWeight::SEMIBOLD
                                                                } else {
                                                                    FontWeight::MEDIUM
                                                                })
                                                                .text_color(if is_selected {
                                                                    theme::text_primary()
                                                                } else {
                                                                    theme::text_secondary()
                                                                })
                                                                .child(display_name),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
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
                                                        .child(origin_tag),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::FONT_MONO)
                                                .text_xs()
                                                .text_color(theme::addr_color())
                                                .ml_3()
                                                .child(addr_text),
                                        ),
                                );
                            }
                            rows
                        }),
                    )
                    .track_scroll(ws.sidebar_scroll.clone())
                    .size_full()
                    .into_any_element()
                }),
        )
}

fn origin_badge(origin: FunctionOrigin) -> &'static str {
    match origin {
        FunctionOrigin::DebugInfo => "dbg",
        FunctionOrigin::SymbolTable => "SYM",
        FunctionOrigin::DynamicSymbol => "DYN",
        FunctionOrigin::ImportStub => "IMP",
        FunctionOrigin::ExportTable => "EXP",
        FunctionOrigin::Discovered => "DISC",
        FunctionOrigin::EntryFallback => "ENT",
        FunctionOrigin::Requested => "REQ",
    }
}
