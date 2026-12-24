//! Chooses who answers questions: the tool, its model, and how long the model thinks.

use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, ScrollHandle, div, prelude::*, px};

use super::{Pane, Side, Workspace, glass};
use crate::agent::{Model, Provider, Status};
use crate::input::Input;
use crate::theme;

pub struct Picker {
    /// Whose models are shown. Nothing is chosen until a model is.
    provider: usize,
    input: Input,
    selected: usize,
    scroll: ScrollHandle,
}

/// What each tool offers, once it was asked.
#[derive(Default)]
pub struct Models([Vec<Model>; 3]);

impl Models {
    /// What a model is called. The name typed by the user for one that is not in the list.
    fn name(&self, provider: usize, id: &str) -> String {
        if id.is_empty() {
            return "Default".into();
        }
        let known = self.0[provider].iter().find(|m| m.id == id);
        known.map_or(id, |model| &model.name).to_string()
    }

    /// The models that have the text in their name. A text that is none of them can be used too.
    fn matching(&self, provider: usize, text: &str) -> Vec<Model> {
        let text = text.trim();
        let wanted = text.to_lowercase();
        let has = |model: &&Model| {
            let name = model.name.to_lowercase();
            name.contains(&wanted) || model.id.contains(&wanted)
        };
        let all = &self.0[provider];
        let mut found: Vec<Model> = all.iter().filter(has).cloned().collect();
        let is_new = !text.contains(char::is_whitespace)
            && !all.iter().any(|m| m.id == text || m.name == text);
        if !text.is_empty() && is_new {
            found.push(Model {
                id: text.to_string(),
                name: text.to_string(),
                about: "Another model, by the name the tool knows it by".into(),
                efforts: crate::agent::EFFORTS.map(String::from).to_vec(),
            });
        }
        found
    }
}

/// The efforts in words.
fn effort_label(effort: &str) -> &str {
    match effort {
        "" => "Auto",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra",
        "max" => "Max",
        other => other,
    }
}

impl Workspace {
    /// Opens the choice next to the question if there is a program, or else above everything.
    pub(super) fn pick_model(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        if self.project.is_some() {
            if self.side != Side::Chat {
                self.toggle_chat(cx);
            }
            self.pane = Pane::Chat;
        }
        self.show_models(self.settings.provider, cx);
    }

    fn show_models(&mut self, provider: usize, cx: &mut Context<Self>) {
        self.picker = Some(Picker {
            provider,
            input: Input::default(),
            selected: 0,
            scroll: ScrollHandle::new(),
        });
        self.select_current();
        self.check_provider(provider, cx);
    }

    /// Asks a tool what it offers and whether someone is signed in.
    pub(super) fn check_provider(&mut self, provider: usize, cx: &mut Context<Self>) {
        let who = Provider::ALL[provider];
        if self.models.0[provider].is_empty() {
            self.models.0[provider] = who.known_models();
            self.select_current();
        }
        if self.chat.status[provider] == Some(Status::Ready) || cfg!(test) {
            return;
        }
        self.background(
            cx,
            move |_| who.status(),
            move |this, (status, models), _| {
                this.chat.status[provider] = Some(status);
                if !models.is_empty() {
                    this.models.0[provider] = models;
                    this.select_current();
                }
            },
        );
    }

    fn select_current(&mut self) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let shown = self.models.matching(picker.provider, picker.input.text());
        let current = self.settings.models[picker.provider].trim();
        let at = shown.iter().position(|model| model.id == current);
        picker.selected = at.unwrap_or(0);
        picker.scroll.scroll_to_item(picker.selected);
    }

    pub(super) fn picker_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let shown = self.models.matching(picker.provider, picker.input.text());
        let last = shown.len().saturating_sub(1);
        let count = Provider::ALL.len();
        let has_text = !picker.input.is_empty();
        let shift = event.keystroke.modifiers.shift;
        match event.keystroke.key.as_str() {
            "escape" => self.picker = None,
            "down" | "up" => {
                picker.selected = match event.keystroke.key.as_str() {
                    "down" => (picker.selected + 1).min(last),
                    _ => picker.selected.saturating_sub(1),
                };
                picker.scroll.scroll_to_item(picker.selected);
            }
            "tab" if shift => {
                let provider = (picker.provider + count - 1) % count;
                self.show_models(provider, cx);
            }
            "tab" => {
                let provider = (picker.provider + 1) % count;
                self.show_models(provider, cx);
            }
            "left" | "right" if !has_text => {
                let Some(model) = shown.get(picker.selected) else {
                    return;
                };
                let provider = picker.provider;
                let current = &self.settings.efforts[provider];
                let at = model.efforts.iter().position(|e| e == current);
                let at = at.map_or(0, |at| at + 1);
                let next = match event.keystroke.key.as_str() {
                    "left" => at.saturating_sub(1),
                    _ => (at + 1).min(model.efforts.len()),
                };
                let effort = next.checked_sub(1).and_then(|n| model.efforts.get(n));
                self.settings.efforts[provider] = effort.cloned().unwrap_or_default();
                self.save_settings();
            }
            "enter" => {
                if let Some(model) = shown.get(picker.selected) {
                    self.choose_model(model.clone());
                }
            }
            _ => {
                if picker.input.key(event, cx) {
                    picker.selected = 0;
                }
            }
        }
    }

    fn choose_model(&mut self, model: Model) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        let settings = &mut self.settings;
        settings.provider = picker.provider;
        if !model.efforts.contains(&settings.efforts[picker.provider]) {
            settings.efforts[picker.provider].clear();
        }
        settings.models[picker.provider] = model.id;
        self.save_settings();
    }

    /// Such as `Claude Opus · High`.
    pub(super) fn model_label(&self) -> String {
        let settings = &self.settings;
        let name = self.models.name(settings.provider, settings.model());
        match settings.effort() {
            "" => name,
            effort => format!("{name} · {}", effort_label(effort)),
        }
    }

    /// Shown in the middle of the window while there is no place to ask questions.
    pub(super) fn render_model_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.project.is_some() && self.side == Side::Chat {
            return None;
        }
        let sheet = self.render_picker(420., cx)?;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::palette_backdrop())
                .flex()
                .justify_center()
                .items_start()
                .pt(px(130.))
                .child(sheet)
                .into_any_element(),
        )
    }

    pub(super) fn render_picker(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let provider = picker.provider;
        let shown = self.models.matching(provider, picker.input.text());
        let efforts = shown.get(picker.selected).map(|m| m.efforts.clone());
        let tabs = Provider::ALL.into_iter().enumerate().map(|(n, who)| {
            let dot = match self.chat.status[n] {
                Some(Status::Ready) => Some(theme::edge_taken()),
                Some(_) => Some(theme::warn_fg()),
                None => None,
            };
            glass::choice(("maker", n), n == provider)
                .children(dot.map(|color| div().size(px(5.)).rounded_full().bg(color)))
                .child(who.name())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_models(n, cx);
                    cx.notify();
                }))
        });
        let who = Provider::ALL[provider];
        let note = match self.chat.status[provider] {
            Some(Status::Missing) => Some(format!("{} is not installed", who.name())),
            Some(Status::SignedOut) => Some(format!("Sign in first: {}", who.login())),
            _ => None,
        };
        let chosen = self.settings.models[provider].trim();
        let is_provider = provider == self.settings.provider;
        let rows = shown.into_iter().enumerate().map(|(n, model)| {
            let is_chosen = is_provider && model.id == chosen;
            let is_selected = n == picker.selected;
            div()
                .id(("model", n))
                .flex()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1()
                .rounded(px(11.))
                .cursor_pointer()
                .when(is_selected, |el| el.bg(theme::bg_active_pill()))
                .hover(|s| s.bg(theme::bg_hover()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(model.name.clone()),
                        )
                        .when(!model.about.is_empty(), |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme::text_muted())
                                    .child(model.about.clone()),
                            )
                        }),
                )
                .when(is_chosen, |el| {
                    el.child(div().flex_none().text_color(theme::here()).child("✓"))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.choose_model(model.clone());
                    cx.notify();
                }))
        });
        let current = &self.settings.efforts[provider];
        let efforts = efforts.filter(|e| !e.is_empty()).map(|efforts| {
            let all = std::iter::once(String::new()).chain(efforts).enumerate();
            div()
                .flex()
                .items_center()
                .gap_0p5()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child("Effort"),
                )
                .children(all.map(|(n, effort)| {
                    glass::choice(("effort", n), *current == effort)
                        .h(px(22.))
                        .px_1p5()
                        .text_size(px(11.5))
                        .child(effort_label(&effort).to_string())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.efforts[provider] = effort.clone();
                            this.save_settings();
                            cx.notify();
                        }))
                }))
        });
        let content = div()
            .flex()
            .flex_col()
            .child(div().flex().gap_0p5().px_2().pt_2().children(tabs))
            .child(
                div()
                    .px_4()
                    .py_2p5()
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .child(picker.input.render("Find a model or type its name", true)),
            )
            .children(note.map(|note| {
                div()
                    .px_4()
                    .pt_2()
                    .text_size(px(12.))
                    .text_color(theme::warn_fg())
                    .child(note)
            }))
            .child(
                div()
                    .id("models")
                    .p_1p5()
                    .max_h(px(268.))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .children(rows),
            )
            .children(efforts);
        let sheet = glass::sheet("models-sheet", width, content);
        Some(
            sheet
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.picker = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_name_can_be_used() {
        let models = Models([Provider::Claude.known_models(), Vec::new(), Vec::new()]);
        let all = models.matching(0, "");
        assert_eq!(all[0].name, "Default");
        assert!(all.len() > 3);
        let some = models.matching(0, "OPUS");
        assert_eq!(some[0].id, "opus");
        assert_eq!(some.last().unwrap().id, "OPUS");
        assert_eq!(models.matching(0, "opus").len(), 1);
        assert!(models.matching(0, "two words").is_empty());
        assert_eq!(models.name(0, "opus"), "Claude Opus");
        assert_eq!(models.name(1, "my-model"), "my-model");
    }
}
