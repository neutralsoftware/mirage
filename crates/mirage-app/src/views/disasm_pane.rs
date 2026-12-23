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
    let unbounded = ws
        .active_analysis
        .as_ref()
        .is_some_and(|a| a.unbounded);

    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .bg(theme::BG_PANEL)
        .border_r_1()
        .border_color(theme::BORDER_SUBTLE)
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
                                .text_color(theme::TEXT_SECONDARY)
                                .child("Disassembly"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme::BG_ELEVATED)
                                .font_family(theme::FONT_MONO)
                                .text_xs()
                                .text_color(theme::TEXT_MUTED)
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
                            theme::ACCENT_SOFT
                        } else {
                            theme::BG_ELEVATED
                        })
                        .border_1()
                        .border_color(if unbounded {
                            theme::BORDER_ACCENT
                        } else {
                            theme::BORDER_SUBTLE
                        })
                        .text_xs()
                        .text_color(if unbounded {
                            theme::ACCENT
                        } else {
                            theme::TEXT_SECONDARY
                        })
                        .hover(|s| s.bg(theme::BG_HOVER))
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
                .bg(theme::BG_APP)
                .border_b_1()
                .border_color(theme::BORDER_SUBTLE)
                .font_family(theme::FONT_MONO)
                .text_xs()
                .text_color(theme::TEXT_MUTED)
                .child(div().w(px(96.0)).flex_none().child("ADDRESS"))
                .child(div().w(px(102.0)).flex_none().child("BYTES"))
                .child(div().w(px(54.0)).flex_none().child("MNEM"))
                .child(div().flex_1().min_w_0().child("OPERANDS")),
        )
        // Virtualized instruction stream
        .child(
            div().flex_1().min_h_0().overflow_hidden().child(
                if insn_count == 0 {
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(theme::TEXT_MUTED)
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
                                            theme::ACCENT_SOFT
                                        } else {
                                            theme::BG_PANEL
                                        })
                                        .hover(|s| {
                                            if selected {
                                                s
                                            } else {
                                                s.bg(theme::BG_HOVER)
                                            }
                                        })
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.select_instruction(addr, cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(96.0))
                                                .flex_none()
                                                .text_color(theme::ADDR_COLOR)
                                                .child(format!("{addr:#012x}")),
                                        )
                                        .child(
                                            div()
                                                .w(px(102.0))
                                                .flex_none()
                                                .truncate()
                                                .text_color(theme::BYTES_COLOR)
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
                                                        .text_color(theme::OPERAND_COLOR)
                                                        .child(crate::syntax::highlight(insn.operands.clone(),true,&mut false)),
                                                )
                                                .when_some(comment, |el, text| {
                                                    el.child(
                                                        div()
                                                            .flex_none()
                                                            .px_1p5()
                                                            .rounded_sm()
                                                            .bg(theme::BG_ELEVATED)
                                                            .text_color(theme::C_COMMENT)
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
                },
            ),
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
        theme::MNEM_CTRL
    } else if matches!(
        lower.as_str(),
        "push" | "pop" | "stp" | "ldp" | "sub" | "add" | "lea" | "adrp"
    ) {
        theme::MNEM_STACK
    } else {
        theme::MNEM_DEFAULT
    }
}
