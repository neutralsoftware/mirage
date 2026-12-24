//! One box to find functions, strings, imports, types and commands.

use gpui::{AnyElement, Context, KeyDownEvent, SharedString, div, prelude::*, px};
use mirage_core::Address;

use super::text::key_cap;
use super::{View, Workspace};
use crate::command::{Command, ENTRIES};
use crate::fuzzy::fuzzy_match;
use crate::input::Input;
use crate::project::quoted;
use crate::theme;

#[derive(Default)]
pub struct Palette {
    query: Input,
    index: usize,
}

#[derive(Clone)]
enum Action {
    Run(Command),
    Go(Address),
    Type(String),
    Find(String),
}

struct Hit {
    group: &'static str,
    title: SharedString,
    detail: SharedString,
    keys: String,
    action: Action,
}

const LIMIT: usize = 60;

impl Workspace {
    pub(super) fn palette_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let is_open_key = event.keystroke.modifiers.secondary()
            && matches!(event.keystroke.key.as_str(), "k" | "p");
        match event.keystroke.key.as_str() {
            "escape" => self.palette = None,
            _ if is_open_key => self.palette = None,
            "enter" => self.choose_hit(cx),
            "down" | "tab" => self.move_hit(1),
            "up" => self.move_hit(-1),
            _ => {
                if let Some(palette) = &mut self.palette
                    && palette.query.key(event, cx)
                {
                    palette.index = 0;
                }
            }
        }
    }

    fn move_hit(&mut self, by: isize) {
        let count = self.hits().len();
        if let Some(palette) = &mut self.palette {
            palette.index = palette
                .index
                .saturating_add_signed(by)
                .min(count.saturating_sub(1));
        }
    }

    fn choose_hit(&mut self, cx: &mut Context<Self>) {
        let Some(palette) = &self.palette else { return };
        let action = self
            .hits()
            .into_iter()
            .nth(palette.index)
            .map(|hit| hit.action);
        self.palette = None;
        match action {
            Some(Action::Run(command)) => self.run(command, cx),
            Some(Action::Go(address)) => self.go_to(address, cx),
            Some(Action::Type(name)) => self.show_type(name, cx),
            Some(Action::Find(text)) => self.search_for(&text, cx),
            None => {}
        }
    }

    pub(super) fn show_type(&mut self, name: String, cx: &mut Context<Self>) {
        self.show(View::Types, cx);
        let table = self.table();
        table.filter = Input::new(name);
        table.selected = 0;
        table.update();
    }

    fn hits(&self) -> Vec<Hit> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let query = palette.query.text().trim();
        let lower = query.to_lowercase();
        let mut out = Vec::new();
        if let Some(project) = &self.project
            && !query.is_empty()
        {
            if let Some(address) = crate::project::parse_address(query)
                && project.section(address).is_some()
            {
                out.push(Hit {
                    group: "ADDRESS",
                    title: format!("{address:#x}").into(),
                    detail: project.label(address).into(),
                    keys: String::new(),
                    action: Action::Go(address),
                });
            }
            // Exact and leading matches first, then anything that contains the text.
            let rank = |name: &str| {
                let name = name.to_lowercase();
                match name.find(&lower) {
                    Some(0) if name.len() == lower.len() => Some(0),
                    Some(0) => Some(1),
                    Some(at) if !name.as_bytes()[at - 1].is_ascii_alphanumeric() => Some(2),
                    Some(_) => Some(3),
                    None => None,
                }
            };
            let mut functions: Vec<(usize, usize, &mirage_core::FunctionInfo, String)> = project
                .program
                .functions
                .iter()
                .filter_map(|f| {
                    let name = project.function_name(f);
                    Some((rank(&name)?, name.len(), f, name))
                })
                .collect();
            functions.sort_by(|a, b| (a.0, a.1, &a.3).cmp(&(b.0, b.1, &b.3)));
            out.extend(functions.into_iter().take(24).map(|(_, _, f, name)| Hit {
                group: "FUNCTIONS",
                title: name.into(),
                detail: format!("{:#x}", f.address).into(),
                keys: String::new(),
                action: Action::Go(f.address),
            }));
            let data = project
                .program
                .data
                .iter()
                .filter(|d| rank(&d.name).is_some())
                .take(8);
            out.extend(data.map(|d| {
                Hit {
                    group: "DATA",
                    title: d.name.clone().into(),
                    detail: d
                        .ty
                        .clone()
                        .unwrap_or_else(|| format!("{:#x}", d.address))
                        .into(),
                    keys: String::new(),
                    action: Action::Go(d.address),
                }
            }));
            let types = project
                .program
                .types
                .types
                .keys()
                .filter(|name| rank(name).is_some())
                .take(8);
            out.extend(types.map(|name| Hit {
                group: "TYPES",
                title: name.clone().into(),
                detail: "".into(),
                keys: String::new(),
                action: Action::Type(name.clone()),
            }));
            if lower.len() >= 2 {
                let strings = project
                    .program
                    .strings
                    .iter()
                    .filter(|s| s.text.to_lowercase().contains(&lower));
                out.extend(strings.take(12).map(|s| Hit {
                    group: "STRINGS",
                    title: quoted(&s.text, 90).into(),
                    detail: format!("{:#x}", s.address).into(),
                    keys: String::new(),
                    action: Action::Go(s.address),
                }));
            }
        }
        let mut commands: Vec<(i32, Hit)> = ENTRIES
            .iter()
            .filter(|e| self.can(e.command) && e.command != Command::Palette)
            .filter_map(|e| {
                let score = fuzzy_match(query, e.title)?.score;
                Some((
                    -score,
                    Hit {
                        group: "COMMANDS",
                        title: e.title.into(),
                        detail: "".into(),
                        keys: e.command.keys(),
                        action: Action::Run(e.command),
                    },
                ))
            })
            .collect();
        commands.sort_by_key(|(score, _)| *score);
        // Letters scattered over a title are a poor match when there are better ones.
        let limit = if out.is_empty() { LIMIT } else { 6 };
        out.extend(commands.into_iter().take(limit).map(|(_, hit)| hit));
        out.truncate(LIMIT);
        if self.project.is_some() && !query.is_empty() {
            out.push(Hit {
                group: "SEARCH",
                title: format!("Look for “{query}” in all code, text and names").into(),
                detail: "".into(),
                keys: String::new(),
                action: Action::Find(query.to_string()),
            });
        }
        out
    }

    pub(super) fn render_palette(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        const ROWS: usize = 12;
        let palette = self.palette.as_ref()?;
        let hits = self.hits();
        let skip = (palette.index + 1)
            .saturating_sub(ROWS - 2)
            .min(hits.len().saturating_sub(ROWS));
        let mut group = "";
        let nothing = hits.is_empty();
        let rows: Vec<AnyElement> = hits
            .into_iter()
            .enumerate()
            .skip(skip)
            .take(ROWS)
            .map(|(n, hit)| {
                let is_new = std::mem::replace(&mut group, hit.group) != hit.group;
                div()
                    .id(("hit", n))
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(32.))
                    .mx_1p5()
                    .px_2p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(n == palette.index, |el| el.bg(theme::bg_active_pill()))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(hit.group != "COMMANDS", |el| {
                                el.font_family(theme::FONT_MONO).text_size(px(12.5))
                            })
                            .child(hit.title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(200.))
                            .truncate()
                            .font_family(theme::FONT_MONO)
                            .text_size(px(11.))
                            .text_color(theme::text_muted())
                            .child(hit.detail),
                    )
                    .when(!hit.keys.is_empty(), |el| el.child(key_cap(hit.keys)))
                    .when(is_new, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .w(px(76.))
                                .text_right()
                                .font_family(theme::FONT_MONO)
                                .text_size(px(10.))
                                .text_color(theme::text_muted())
                                .child(hit.group),
                        )
                    })
                    .when(!is_new, |el| el.child(div().flex_none().w(px(76.))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(palette) = &mut this.palette {
                            palette.index = n;
                        }
                        this.choose_hit(cx);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let card = div()
            .id("palette")
            .w(px(660.))
            .rounded_xl()
            .overflow_hidden()
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_accent())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(48.))
                    .px_4()
                    .text_size(px(15.))
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .child(palette.query.render(
                        if self.project.is_some() {
                            "Search functions, strings, types and commands"
                        } else {
                            "Search commands"
                        },
                        true,
                    )),
            )
            .child(div().py_1p5().children(rows).when(nothing, |el| {
                el.child(
                    div()
                        .p_4()
                        .text_center()
                        .text_color(theme::text_muted())
                        .child("Nothing found"),
                )
            }));
        Some(
            div()
                .id("palette-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::palette_backdrop())
                .flex()
                .justify_center()
                .items_start()
                .pt(px(90.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.palette = None;
                    cx.notify();
                }))
                .child(card)
                .into_any_element(),
        )
    }
}
