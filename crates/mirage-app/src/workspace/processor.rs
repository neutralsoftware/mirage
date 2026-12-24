//! Choosing what raw bytes are, or which part of a universal program to read.

use std::path::PathBuf;

use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, SharedString, div, prelude::*, px};
use mirage_core::{LoadOptions, ProcessorInfo};

use super::Workspace;
use super::dialog::Dialog;
use super::text::{caption, shorten};
use crate::input::Input;
use crate::project::parse_address;
use crate::theme;

/// The ones people most often have a dump of, in this order.
const COMMON: [&str; 16] = [
    "ARM:LE:32:Cortex:default",
    "ARM:LE:32:v8-m:default",
    "ARM:LE:32:v8:default",
    "AARCH64:LE:64:v8A:default",
    "MIPS:BE:32:default:default",
    "MIPS:LE:32:default:default",
    "RISCV:LE:32:default:gcc",
    "RISCV:LE:64:default:gcc",
    "Xtensa:LE:32:default:default",
    "PowerPC:BE:32:default:default",
    "avr8:LE:16:extended:gcc",
    "TI_MSP430:LE:16:default:default",
    "x86:LE:16:Real Mode:default",
    "x86:LE:32:default:gcc",
    "8051:BE:16:default:default",
    "z80:LE:16:default:default",
];

const ROWS: usize = 10;

pub struct Choice {
    title: SharedString,
    detail: SharedString,
    options: LoadOptions,
}

pub struct Chooser {
    path: PathBuf,
    choices: Vec<Choice>,
    index: usize,
    filter: Input,
    /// Where the first byte goes. Files with addresses do not ask.
    base: Option<Input>,
    in_base: bool,
    problem: bool,
}

impl Chooser {
    fn new(path: PathBuf, has_addresses: bool, mut processors: Vec<ProcessorInfo>) -> Self {
        let rank = |p: &ProcessorInfo| COMMON.iter().position(|id| *id == p.id);
        processors.sort_by_cached_key(|p| {
            (
                rank(p).unwrap_or(COMMON.len()),
                p.description.to_lowercase(),
            )
        });
        let choices = processors.into_iter().map(|p| Choice {
            title: p.description.into(),
            detail: p.id.clone().into(),
            options: LoadOptions {
                processor: Some(p.id),
                ..LoadOptions::default()
            },
        });
        Self {
            path,
            choices: choices.collect(),
            index: 0,
            filter: Input::default(),
            base: (!has_addresses).then(|| Input::new("0x0")),
            in_base: false,
            problem: false,
        }
    }

    fn visible(&self) -> Vec<usize> {
        let query = self.filter.text().to_lowercase();
        let has = |choice: &Choice| {
            let text = format!("{} {}", choice.title, choice.detail).to_lowercase();
            query.split_whitespace().all(|word| text.contains(word))
        };
        (0..self.choices.len())
            .filter(|&n| has(&self.choices[n]))
            .collect()
    }

    fn chosen(&self) -> Option<LoadOptions> {
        let mut options = self
            .choices
            .get(*self.visible().get(self.index)?)?
            .options
            .clone();
        if let Some(base) = self.base.as_ref().filter(|_| options.processor.is_some()) {
            options.base = match base.is_empty() {
                true => 0,
                false => parse_address(base.text())?,
            };
        }
        Some(options)
    }
}

impl Workspace {
    /// Asks what a file is. An open program can also go back to what its header says.
    pub(super) fn choose_processor(
        &mut self,
        path: PathBuf,
        has_addresses: bool,
        cx: &mut Context<Self>,
    ) {
        self.background(
            cx,
            |worker| worker.processors(),
            move |this, processors, _| {
                let mut chooser = Chooser::new(path, has_addresses, processors);
                // Parts of a universal program, and the way back from a wrong choice.
                if let Some(project) = &this.project {
                    let info = &project.program.info;
                    let mut known = vec![Choice {
                        title: "What the file says it is".into(),
                        detail: "header".into(),
                        options: LoadOptions::default(),
                    }];
                    if info.slices.len() > 1 {
                        known = info
                            .slices
                            .iter()
                            .map(|&slice| Choice {
                                title: format!("The {} part of this program", slice.name()).into(),
                                detail: "header".into(),
                                options: LoadOptions {
                                    slice: Some(slice),
                                    ..LoadOptions::default()
                                },
                            })
                            .collect();
                    }
                    chooser.choices.splice(0..0, known);
                }
                this.dialog = Some(Dialog::Processor(chooser));
            },
        );
    }

    pub(super) fn processor_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(Dialog::Processor(chooser)) = &mut self.dialog else {
            return;
        };
        let count = chooser.visible().len();
        let last = count.saturating_sub(1);
        match event.keystroke.key.as_str() {
            "down" => chooser.index = (chooser.index + 1).min(last),
            "up" => chooser.index = chooser.index.saturating_sub(1),
            "pagedown" => chooser.index = (chooser.index + ROWS).min(last),
            "pageup" => chooser.index = chooser.index.saturating_sub(ROWS),
            "tab" => chooser.in_base = chooser.base.is_some() && !chooser.in_base,
            "enter" => self.open_chosen(cx),
            _ => {
                let used = match &mut chooser.base {
                    Some(base) if chooser.in_base => base.key(event, cx),
                    _ => chooser.filter.key(event, cx),
                };
                if used {
                    chooser.problem = false;
                    if !chooser.in_base {
                        chooser.index = 0;
                    }
                }
            }
        }
    }

    fn open_chosen(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::Processor(chooser)) = &mut self.dialog else {
            return;
        };
        match chooser.chosen() {
            Some(options) => {
                let path = chooser.path.clone();
                self.open_with(path, Some(options), cx);
            }
            None => chooser.problem = true,
        }
    }

    pub(super) fn render_processor(&self, chooser: &Chooser, cx: &mut Context<Self>) -> AnyElement {
        let visible = chooser.visible();
        let skip = (chooser.index + 1)
            .saturating_sub(ROWS - 1)
            .min(visible.len().saturating_sub(ROWS));
        let field = |focused: bool| {
            div()
                .flex()
                .items_center()
                .h(px(36.))
                .px_3()
                .rounded_full()
                .bg(theme::bg_field())
                .border_1()
                .border_color(if focused {
                    theme::border_accent()
                } else {
                    theme::border_subtle()
                })
                .cursor_text()
        };
        let name = crate::recents::file_name(&chooser.path);
        let rows = visible.iter().enumerate().skip(skip).take(ROWS);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .p_4()
                    .pb_3()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("What is {}?", shorten(&name, 50))),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_size(px(12.))
                            .text_color(theme::text_secondary())
                            .child(
                                "Choose the processor its code is for. Mirage remembers it for \
                                 this file.",
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .px_4()
                    .child(
                        field(!chooser.in_base)
                            .id("processor-filter")
                            .flex_1()
                            .min_w_0()
                            .child(chooser.filter.render(
                                format!("Search {} processors", chooser.choices.len()),
                                !chooser.in_base,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(Dialog::Processor(chooser)) = &mut this.dialog {
                                    chooser.in_base = false;
                                }
                                cx.notify();
                            })),
                    )
                    .children(chooser.base.as_ref().map(|base| {
                        field(chooser.in_base)
                            .id("processor-base")
                            .w(px(220.))
                            .gap_2()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(12.5))
                            .when(chooser.problem, |el| el.border_color(theme::diff_del_fg()))
                            .child(caption("starts at").flex_none())
                            .child(base.render("0x0", chooser.in_base))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(Dialog::Processor(chooser)) = &mut this.dialog {
                                    chooser.in_base = true;
                                }
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .p_2()
                    .h(px(ROWS as f32 * 30. + 16.))
                    .children(rows.map(|(row, &n)| {
                        let choice = &chooser.choices[n];
                        div()
                            .id(("processor", n))
                            .flex()
                            .items_center()
                            .gap_4()
                            .h(px(30.))
                            .px_2()
                            .rounded(px(11.))
                            .cursor_pointer()
                            .when(row == chooser.index, |el| el.bg(theme::bg_active_pill()))
                            .hover(|s| s.bg(theme::bg_hover()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(shorten(&choice.title, 58)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(theme::FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(theme::text_muted())
                                    .child(choice.detail.clone()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Dialog::Processor(chooser)) = &mut this.dialog {
                                    chooser.index = row;
                                }
                                this.open_chosen(cx);
                                cx.notify();
                            }))
                    }))
                    .when(visible.is_empty(), |el| {
                        el.child(
                            div()
                                .p_2()
                                .text_color(theme::text_muted())
                                .child("No processor matches"),
                        )
                    }),
            )
            .into_any_element()
    }
}
