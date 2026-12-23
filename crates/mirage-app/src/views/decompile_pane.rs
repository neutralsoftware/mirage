use gpui::{Context, FontWeight, Rgba, div, prelude::*, px};
use mirage_core::HeuristicKind;

use crate::theme;
use crate::views::workspace::{DecompileMode, MirageWorkspace};

pub fn render_decompile_pane(
    ws: &mut MirageWorkspace,
    cx: &mut Context<MirageWorkspace>,
) -> impl IntoElement {
    let mode = ws.decompile_mode;
    let show_heuristics = ws.show_heuristics;
    let overlay_count = ws
        .active_analysis
        .as_ref()
        .map(|a| a.heuristics.overlays.len())
        .unwrap_or(0);

    let selected_insn_needle = ws.selected_insn_addr.and_then(|addr| {
        let analysis = ws.active_analysis.as_ref()?;
        let insn = analysis.instructions.iter().find(|i| i.address == addr)?;
        extract_hex_literal(&insn.operands)
    });

    let displayed_c = ws.active_analysis.as_ref().map(|analysis| match mode {
        DecompileMode::Raw => analysis.raw_c.clone(),
        DecompileMode::Annotated => annotate_c(ws, &analysis.raw_c, analysis.addr),
    });

    let lines: Vec<(usize, String)> = displayed_c
        .as_deref()
        .unwrap_or("")
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.to_string()))
        .collect();

    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .bg(theme::BG_PANEL)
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
                        // Segmented toggle: Raw C | Annotated C
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .p_0p5()
                                .rounded_md()
                                .bg(theme::BG_APP)
                                .border_1()
                                .border_color(theme::BORDER_SUBTLE)
                                .child(
                                    div()
                                        .id("mode-raw-c")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_xs()
                                        .bg(if mode == DecompileMode::Raw {
                                            theme::BG_ACTIVE_PILL
                                        } else {
                                            theme::BG_APP
                                        })
                                        .text_color(if mode == DecompileMode::Raw {
                                            theme::TEXT_PRIMARY
                                        } else {
                                            theme::TEXT_MUTED
                                        })
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.set_decompile_mode(DecompileMode::Raw, cx);
                                        }))
                                        .child("Raw C"),
                                )
                                .child(
                                    div()
                                        .id("mode-annotated-c")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_xs()
                                        .bg(if mode == DecompileMode::Annotated {
                                            theme::BG_ACTIVE_PILL
                                        } else {
                                            theme::BG_APP
                                        })
                                        .text_color(if mode == DecompileMode::Annotated {
                                            theme::TEXT_PRIMARY
                                        } else {
                                            theme::TEXT_MUTED
                                        })
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.set_decompile_mode(DecompileMode::Annotated, cx);
                                        }))
                                        .child("Annotated C"),
                                ),
                        )
                        .when(overlay_count > 0, |el| {
                            el.child(
                                div()
                                    .id("toggle-heuristics")
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if show_heuristics {
                                        theme::WARN_BG
                                    } else {
                                        theme::BG_ELEVATED
                                    })
                                    .border_1()
                                    .border_color(theme::BORDER_SUBTLE)
                                    .text_xs()
                                    .text_color(if show_heuristics {
                                        theme::WARN_FG
                                    } else {
                                        theme::TEXT_SECONDARY
                                    })
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.toggle_heuristics(cx);
                                    }))
                                    .child(format!("Heuristics ({overlay_count})")),
                            )
                        }),
                )
                .child(
                    div()
                        .id("re-decompile-btn")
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
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.re_decompile_active(cx);
                        }))
                        .child("Re-decompile"),
                ),
        )
        // Optional inferred ABI overlays banner (kept strictly separate from raw C)
        .when(
            mode == DecompileMode::Annotated && show_heuristics && overlay_count > 0,
            |el| {
                let analysis = ws.active_analysis.as_ref().unwrap();
                el.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_2()
                        .bg(theme::BG_APP)
                        .border_b_1()
                        .border_color(theme::BORDER_SUBTLE)
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme::WARN_FG)
                                        .child(format!(
                                            "Inferred ABI Overlays · {:?} (heuristic — separate from raw decompiler)",
                                            analysis.heuristics.calling_convention
                                        )),
                                ),
                        )
                        .child(
                            div().flex().flex_wrap().gap_1p5().children(
                                analysis.heuristics.overlays.iter().map(|ov| {
                                    let kind_tag = match ov.kind {
                                        HeuristicKind::Win64HomeSlotSpill => "HOME",
                                        HeuristicKind::VaListCandidate => "VA_LIST",
                                        HeuristicKind::StandardStreamConstant => "STDIO",
                                        HeuristicKind::StackFrameHint => "FRAME",
                                    };
                                    let pct = (ov.confidence * 100.0).round() as i32;
                                    let label = match &ov.suggested_type {
                                        Some(ty) => format!("{kind_tag} {} : {ty} ({pct}%)", ov.label),
                                        None => format!("{kind_tag} {} ({pct}%)", ov.label),
                                    };
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_md()
                                        .bg(theme::BG_ELEVATED)
                                        .border_1()
                                        .border_color(theme::BORDER_SUBTLE)
                                        .font_family(theme::FONT_MONO)
                                        .text_xs()
                                        .text_color(theme::TEXT_SECONDARY)
                                        .child(label)
                                }),
                            ),
                        ),
                )
            },
        )
        // Scrollable decompiled C body
        .child(
            div()
                .id("decompile-scroll-area")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&ws.decompile_scroll)
                .py_2()
                .child(if lines.is_empty() {
                    div()
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(theme::TEXT_MUTED)
                        .child(if ws.selected_addr.is_some() {
                            "Decompiling..."
                        } else {
                            "Select a function to view decompiled C."
                        })
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .children(lines.into_iter().map(|(line_no, text)| {
                            let is_synced = selected_insn_needle
                                .as_deref()
                                .is_some_and(|needle| text.to_ascii_lowercase().contains(needle));
                            let color = classify_c_line_color(&text);
                            div()
                                .w_full()
                                .px_3()
                                .py_0p5()
                                .flex()
                                .items_start()
                                .gap_3()
                                .font_family(theme::FONT_MONO)
                                .text_xs()
                                .bg(if is_synced {
                                    theme::ACCENT_SOFT
                                } else {
                                    theme::BG_PANEL
                                })
                                .child(
                                    div()
                                        .w(px(30.0))
                                        .flex_none()
                                        .text_color(theme::TEXT_MUTED)
                                        .child(format!("{line_no:>3}")),
                                )
                                .child(div().flex_1().min_w_0().text_color(color).child(text))
                        }))
                        .into_any_element()
                }),
        )
}

fn annotate_c(ws: &MirageWorkspace, raw_c: &str, func_addr: u64) -> String {
    let mut header = Vec::new();
    if let Some(sig) = ws.annotations.signatures.get(&func_addr) {
        header.push(format!("// [accepted signature] {sig}"));
    }
    if let Some(comment) = ws.annotations.comments.get(&func_addr) {
        header.push(format!("// [comment] {comment}"));
    }
    if let Some(types) = ws.annotations.types.get(&func_addr) {
        for ty in types {
            header.push(format!("// [accepted type] {} : {}", ty.slot, ty.type_str));
        }
    }

    let mut body = raw_c.to_string();
    for (&addr, new_name) in &ws.annotations.renames {
        let hex_needle = format!("func_{addr:#x}");
        if body.contains(&hex_needle) {
            body = body.replace(&hex_needle, new_name);
        }
        if let Some(orig) = ws.functions.iter().find(|f| f.address == addr)
            && orig.name != *new_name
            && !orig.name.is_empty()
        {
            body = body.replace(&orig.name, new_name);
        }
    }

    if header.is_empty() {
        body
    } else {
        format!("{}\n\n{body}", header.join("\n"))
    }
}

fn classify_c_line_color(line: &str) -> Rgba {
    let trimmed = line.trim();
    if trimmed.starts_with("//") || trimmed.starts_with("/*") {
        return theme::C_COMMENT;
    }
    if trimmed.starts_with("return ")
        || trimmed == "return;"
        || trimmed.starts_with("if ")
        || trimmed.starts_with("else")
        || trimmed.starts_with("while ")
        || trimmed.starts_with("for ")
        || trimmed.starts_with("switch ")
    {
        return theme::C_KEYWORD;
    }
    if trimmed.contains('"') {
        return theme::C_STRING;
    }
    if trimmed.starts_with("void ")
        || trimmed.starts_with("int")
        || trimmed.starts_with("uint")
        || trimmed.starts_with("char ")
        || trimmed.starts_with("long ")
        || trimmed.starts_with("xunknown")
    {
        return theme::C_TYPE;
    }
    if trimmed.contains("0x") {
        return theme::C_NUMBER;
    }
    theme::TEXT_PRIMARY
}

fn extract_hex_literal(operands: &str) -> Option<String> {
    for token in operands.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X"))
            && hex.len() >= 3
            && hex.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(format!("0x{}", hex.to_ascii_lowercase()));
        }
    }
    None
}
