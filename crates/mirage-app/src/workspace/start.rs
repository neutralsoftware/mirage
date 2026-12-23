//! The first screen: recent projects, and ways to open something.

use gpui::{Context, FontWeight, KeyDownEvent, Window, div, prelude::*, px};

use super::Workspace;
use super::text::{key_cap, shorten_path};
use crate::art;
use crate::command::{Command, for_key};
use crate::input::Input;
use crate::recents::{Recent, ago, file_size, now};
use crate::theme;

#[derive(Default)]
pub struct Start {
    search: Input,
    index: usize,
}

const VISIBLE: usize = 7;

impl Workspace {
    fn matching_recents(&self) -> Vec<&Recent> {
        let query = self.start.search.text().to_lowercase();
        self.recents
            .items
            .iter()
            .filter(|r| {
                query.is_empty() || r.path.to_string_lossy().to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(super) fn start_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let count = self.matching_recents().len();
        match event.keystroke.key.as_str() {
            "down" | "tab" => {
                self.start.index = (self.start.index + 1).min(count.saturating_sub(1))
            }
            "up" => self.start.index = self.start.index.saturating_sub(1),
            "escape" => self.start = Start::default(),
            "enter" => {
                let typed = crate::paths::expand(self.start.search.text());
                let chosen = self
                    .matching_recents()
                    .get(self.start.index)
                    .map(|r| r.path.clone());
                match chosen {
                    // A path can be typed or pasted too.
                    _ if typed.is_file() => self.open_program(typed, cx),
                    Some(path) => self.open_program(path, cx),
                    None => self.run(Command::Open, cx),
                }
            }
            "?" if self.start.search.is_empty() => return false,
            _ => {
                if for_key(&event.keystroke).is_some()
                    && event.keystroke.modifiers.modified()
                    && !event.keystroke.modifiers.shift
                {
                    return false;
                }
                if !self.start.search.key(event, cx) {
                    return false;
                }
                self.start.index = 0;
            }
        }
        true
    }

    pub(super) fn render_start(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        use std::time::{SystemTime, UNIX_EPOCH};
        let height = f32::from(window.viewport_size().height);
        // Only the last hours matter, which keeps the number precise.
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() % 10_000_000);
        let recents = self.matching_recents();
        let rows = ((height - 470.) / 58.).floor().clamp(2., VISIBLE as f32) as usize;
        let skip = (self.start.index + 1).saturating_sub(rows);
        let has_sample = crate::paths::bundled_sample().is_some();
        let nothing = recents.is_empty();
        let mut shown = Vec::new();
        for (n, recent) in recents.iter().enumerate().skip(skip).take(rows) {
            shown.push(
                self.render_recent(n, recent, n == skip, cx)
                    .into_any_element(),
            );
        }
        let links = [
            ("guide", "Getting started", Command::Guide),
            ("shortcuts", "Shortcuts", Command::Shortcuts),
            ("settings", "Settings", Command::Settings),
        ];
        let mut link_row = Vec::new();
        if has_sample {
            let open = |this: &mut Self, cx: &mut Context<Self>| this.open_sample(cx);
            link_row.push(
                self.start_link("sample", "Try the sample", String::new(), cx, open)
                    .into_any_element(),
            );
        }
        for (id, label, command) in links {
            let run = move |this: &mut Self, cx: &mut Context<Self>| this.run(command, cx);
            link_row.push(
                self.start_link(id, label, command.keys(), cx, run)
                    .into_any_element(),
            );
        }
        let list = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_xl()
            .overflow_hidden()
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_subtle())
            .children(shown)
            .when(nothing, |el| {
                el.child(
                    div()
                        .py_5()
                        .px_4()
                        .text_color(theme::text_secondary())
                        .text_center()
                        .child(match self.start.search.is_empty() {
                            true => {
                                "Drop a program here to begin. Mirage reads it and never runs it."
                            }
                            false => "No project matches. Press Enter to browse.",
                        }),
                )
            });
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .pb_8()
            .child(art::hero(time as f32 / 1000.))
            .child(
                div()
                    .font_family(theme::FONT_DISPLAY)
                    .text_size(px(38.))
                    .line_height(px(42.))
                    .child("Mirage"),
            )
            .child(
                div()
                    .w(px(600.))
                    .mt_1()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(44.))
                            .pl_4()
                            .pr_1p5()
                            .rounded_full()
                            .bg(theme::bg_panel())
                            .border_1()
                            .border_color(theme::border_accent())
                            .shadow_sm()
                            .text_size(px(14.))
                            .child(
                                self.start
                                    .search
                                    .render("Search projects or paste a path", true),
                            )
                            .child(
                                div()
                                    .id("open")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_2()
                                    .h(px(32.))
                                    .px_3p5()
                                    .rounded_full()
                                    .bg(theme::accent())
                                    .text_color(theme::accent_ink())
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.86))
                                    .child("Open program")
                                    .child(
                                        div()
                                            .opacity(0.6)
                                            .text_size(px(12.))
                                            .child(Command::Open.keys()),
                                    )
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.run(Command::Open, cx)),
                                    ),
                            ),
                    )
                    .child(list)
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .gap_5()
                            .mt_1()
                            .children(link_row),
                    ),
            )
    }

    fn start_link(
        &self,
        id: &'static str,
        label: &'static str,
        keys: String,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(theme::text_secondary())
            .hover(|s| s.text_color(theme::text_primary()))
            .child(label)
            .when(!keys.is_empty(), |el| el.child(key_cap(keys)))
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
    }

    fn render_recent(
        &self,
        n: usize,
        recent: &Recent,
        is_first: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (path, gone) = (recent.path.clone(), !recent.exists());
        let folder = recent
            .path
            .parent()
            .map(crate::paths::display)
            .unwrap_or_default();
        let mut facts = vec![
            recent.arch.clone(),
            format!("{} functions", recent.functions),
        ];
        if recent.edits > 0 {
            facts.push(format!("{} edits", recent.edits));
        }
        facts.push(file_size(recent.size));
        // The first bytes of the format, like in a hex dump.
        let magic = match recent.format.split(' ').next().unwrap_or("") {
            "PE" => "4d 5a",
            "ELF" => "7f 45",
            "Mach-O" if recent.format.contains("64") => "cf fa",
            "Mach-O" => "ce fa",
            _ => "?? ??",
        };
        let selected = n == self.start.index;
        div()
            .id(("recent", n))
            .group("recent")
            .flex()
            .items_center()
            .gap_3()
            .h(px(58.))
            .px_3()
            .cursor_pointer()
            .when(!is_first, |el| {
                el.border_t_1().border_color(theme::border_subtle())
            })
            .when(selected, |el| el.bg(theme::row_selected()))
            .hover(|s| s.bg(theme::bg_hover()))
            .when(gone, |el| el.opacity(0.5))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(50.))
                    .h(px(34.))
                    .rounded_md()
                    .bg(theme::bg_elevated())
                    .font_family(theme::FONT_MONO)
                    .text_size(px(11.))
                    .text_color(theme::text_secondary())
                    .child(magic),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(280.))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(recent.name()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme::text_muted())
                                    .child(if gone {
                                        "File not found".into()
                                    } else {
                                        shorten_path(
                                            &folder,
                                            60usize
                                                .saturating_sub(recent.name().chars().count())
                                                .max(16),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme::text_secondary())
                            .child(format!("{}  ·  {}", recent.format, facts.join("  ·  "))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(ago(recent.opened, now())),
            )
            .child({
                let path = path.clone();
                div()
                    .id("forget")
                    .flex_none()
                    .opacity(0.)
                    .group_hover("recent", |s| s.opacity(1.))
                    .px_1()
                    .rounded_sm()
                    .text_color(theme::text_muted())
                    .hover(|s| s.text_color(theme::text_primary()))
                    .child("×")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.recents.remove(&path);
                        this.start.index = 0;
                        cx.notify();
                    }))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if gone {
                    this.say("That file has moved");
                    this.recents.remove(&path);
                } else {
                    this.open_program(path.clone(), cx);
                }
                cx.notify();
            }))
    }
}
