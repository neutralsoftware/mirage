use gpui::{Context, FontWeight, Rgba, div, prelude::*, px, uniform_list};

use crate::theme;
use crate::views::workspace::MirageWorkspace;

pub fn render_disasm_pane(
    ws: &mut MirageWorkspace,
    cx: &mut Context<MirageWorkspace>,
) -> impl IntoElement {
    let insn_count = ws
        .active_analysis
        .as_ref()
        .map(|a| a.instructions.len())
        .unwrap_or(0);
    let unbounded = ws.active_analysis.as_ref().is_some_and(|a| a.unbounded);

    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .bg(theme::bg_panel())
        .border_r_1()
        .border_color(theme::border_subtle())
        // Pane header
        .child(
            div()
                .h(px(36.0))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_secondary())
                                .child("Disassembly"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme::bg_elevated())
                                .font_family(theme::FONT_MONO)
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child(format!("{insn_count} insns")),
                        ),
                )
                .child(
                    div()
                        .id("toggle-expand-disasm")
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(if unbounded {
                            theme::accent_soft()
                        } else {
                            theme::bg_elevated()
                        })
                        .border_1()
                        .border_color(if unbounded {
                            theme::border_accent()
                        } else {
                            theme::border_subtle()
                        })
                        .text_xs()
                        .text_color(if unbounded {
                            theme::accent()
                        } else {
                            theme::text_secondary()
                        })
                        .hover(|s| s.bg(theme::bg_hover()))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_unbounded_disasm(cx);
                        }))
                        .child(if unbounded { "Bounded" } else { "Expand" }),
                ),
        )
        // Column header
        .child(
            div()
                .h(px(24.0))
                .flex_none()
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .bg(theme::bg_app())
                .border_b_1()
                .border_color(theme::border_subtle())
                .font_family(theme::FONT_MONO)
                .text_xs()
                .text_color(theme::text_muted())
                .child(div().w(px(96.0)).flex_none().child("ADDRESS"))
                .child(div().w(px(102.0)).flex_none().child("BYTES"))
                .child(div().w(px(54.0)).flex_none().child("MNEM"))
                .child(div().flex_1().min_w_0().child("OPERANDS")),
        )
        // Virtualized instruction stream
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(if insn_count == 0 {
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(if ws.selected_addr.is_some() {
                            "Loading disassembly..."
                        } else {
                            "Select a function to inspect disassembly."
                        })
                        .into_any_element()
                } else {
                    uniform_list(
                        "mirage-disasm-list",
                        insn_count,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            let mut rows = Vec::with_capacity(range.len());
                            let Some(analysis) = &this.active_analysis else {
                                return rows;
                            };
                            for ix in range {
                                let Some(insn) = analysis.instructions.get(ix) else {
                                    continue;
                                };
                                let addr = insn.address;
                                let selected = this.selected_insn_addr == Some(addr);
                                let mnem_color = mnemonic_color(&insn.mnemonic);
                                let comment = this.annotations.comments.get(&addr).cloned();

                                rows.push(
                                    div()
                                        .id(("disasm-row", ix))
                                        .w_full()
                                        .h(px(23.0))
                                        .px_3()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .font_family(theme::FONT_MONO)
                                        .text_xs()
                                        .cursor_pointer()
                                        .bg(if selected {
                                            theme::accent_soft()
                                        } else {
                                            theme::bg_panel()
                                        })
                                        .hover(
                                            |s| {
                                                if selected { s } else { s.bg(theme::bg_hover()) }
                                            },
                                        )
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.select_instruction(addr, cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(96.0))
                                                .flex_none()
                                                .text_color(theme::addr_color())
                                                .child(format!("{addr:#012x}")),
                                        )
                                        .child(
                                            div()
                                                .w(px(102.0))
                                                .flex_none()
                                                .truncate()
                                                .text_color(theme::bytes_color())
                                                .child(insn.hex_bytes()),
                                        )
                                        .child(
                                            div()
                                                .w(px(54.0))
                                                .flex_none()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(mnem_color)
                                                .child(insn.mnemonic.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .truncate()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_color(theme::operand_color())
                                                        .child(crate::syntax::highlight(
                                                            insn.operands.clone(),
                                                            true,
                                                            &mut false,
                                                        )),
                                                )
                                                .when_some(comment, |el, text| {
                                                    el.child(
                                                        div()
                                                            .flex_none()
                                                            .px_1p5()
                                                            .rounded_sm()
                                                            .bg(theme::bg_elevated())
                                                            .text_color(theme::c_comment())
                                                            .child(format!("; {text}")),
                                                    )
                                                }),
                                        ),
                                );
                            }
                            rows
                        }),
                    )
                    .track_scroll(ws.disasm_scroll.clone())
                    .size_full()
                    .into_any_element()
                }),
        )
}

fn mnemonic_color(mnem: &str) -> Rgba {
    let lower = mnem.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "call" | "bl" | "blr" | "ret" | "retn" | "retq" | "jmp" | "b" | "br" | "cbz" | "cbnz"
    ) || lower.starts_with('j')
        || lower.starts_with("b.")
    {
        theme::mnem_ctrl()
    } else if matches!(
        lower.as_str(),
        "push" | "pop" | "stp" | "ldp" | "sub" | "add" | "lea" | "adrp"
    ) {
        theme::mnem_stack()
    } else {
        theme::mnem_default()
    }
}
