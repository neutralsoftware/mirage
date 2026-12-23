//! A single line of editable text driven by key events.

use gpui::{
    App, ClipboardItem, HighlightStyle, IntoElement, KeyDownEvent, SharedString, StyledText, div,
    prelude::*, px,
};

use crate::theme;

#[derive(Clone, Debug, Default)]
pub struct Input {
    text: String,
    /// Byte offset of the caret.
    caret: usize,
    all_selected: bool,
}

impl Input {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            caret: text.len(),
            all_selected: !text.is_empty(),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn insert(&mut self, text: &str) {
        if std::mem::take(&mut self.all_selected) {
            self.text.clear();
            self.caret = 0;
        }
        self.text.insert_str(self.caret, text);
        self.caret += text.len();
    }

    fn previous(&self) -> usize {
        self.text[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    }

    fn next(&self) -> usize {
        self.text[self.caret..]
            .chars()
            .next()
            .map_or(self.caret, |c| self.caret + c.len_utf8())
    }

    fn word_start(&self) -> usize {
        let before = self.text[..self.caret].trim_end();
        before
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_alphanumeric() && *c != '_')
            .map_or(0, |(at, c)| (at + c.len_utf8()).min(self.caret))
    }

    /// Applies a key press. Returns whether it was meant for the text.
    pub fn key(&mut self, event: &KeyDownEvent, cx: &mut App) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let command = mods.secondary();
        let by_word = mods.alt || (mods.control && !cfg!(target_os = "macos"));
        match key {
            "backspace" | "delete" if self.all_selected => self.clear(),
            "backspace" => {
                let start = match () {
                    _ if command && cfg!(target_os = "macos") => 0,
                    _ if by_word => self.word_start(),
                    _ => self.previous(),
                };
                self.text.replace_range(start..self.caret, "");
                self.caret = start;
            }
            "delete" => self.text.replace_range(self.caret..self.next(), ""),
            "left" if by_word => self.move_to(self.word_start()),
            "left" => self.move_to(if command { 0 } else { self.previous() }),
            "right" => self.move_to(if command {
                self.text.len()
            } else {
                self.next()
            }),
            "home" => self.move_to(0),
            "end" => self.move_to(self.text.len()),
            "a" if command => self.all_selected = !self.text.is_empty(),
            "c" | "x" if command && self.all_selected => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone()));
                if key == "x" {
                    self.clear();
                }
            }
            "v" if command => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    self.insert(&line);
                }
            }
            _ if mods.platform || (mods.control && !mods.alt) => return false,
            _ => match &event.keystroke.key_char {
                Some(text) if !text.chars().any(char::is_control) => self.insert(text),
                _ => return false,
            },
        }
        true
    }

    fn move_to(&mut self, caret: usize) {
        self.caret = caret;
        self.all_selected = false;
    }

    /// The text on as many lines as it needs. The caret is a block, which does not move the text.
    pub fn render_lines(
        &self,
        placeholder: impl Into<SharedString>,
        focused: bool,
    ) -> impl IntoElement {
        let caret = |color: gpui::Rgba| HighlightStyle {
            background_color: Some(color.into()),
            color: Some(theme::bg_field().into()),
            ..HighlightStyle::default()
        };
        if self.text.is_empty() {
            let text: SharedString = format!(" {}", placeholder.into()).into();
            let marks = focused.then(|| (0..1, caret(theme::text_primary())));
            return div()
                .text_color(theme::text_muted())
                .child(StyledText::new(text).with_highlights(marks));
        }
        let text = format!("{} ", self.text);
        let mark = match self.all_selected {
            true => (
                0..self.text.len(),
                HighlightStyle {
                    background_color: Some(theme::selection().into()),
                    ..HighlightStyle::default()
                },
            ),
            false => {
                // A line break has no width to show the caret on.
                let end = match self.text[self.caret..].starts_with('\n') {
                    true => self.caret,
                    false => self.next().max(self.caret + 1),
                };
                (self.caret..end, caret(theme::text_primary()))
            }
        };
        let marks = (focused && !mark.0.is_empty()).then_some(mark);
        div().child(StyledText::new(text).with_highlights(marks))
    }

    /// The text with its caret, or the placeholder when there is none.
    pub fn render(&self, placeholder: impl Into<SharedString>, focused: bool) -> impl IntoElement {
        let caret = || {
            div()
                .flex_none()
                .w(px(1.5))
                .h(px(16.))
                .bg(theme::text_primary())
        };
        let line = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap();
        if self.text.is_empty() {
            return line.when(focused, |el| el.child(caret())).child(
                div()
                    .text_color(theme::text_muted())
                    .child(placeholder.into()),
            );
        }
        if self.all_selected && focused {
            return line.child(
                div()
                    .rounded_xs()
                    .bg(theme::selection())
                    .child(self.text.clone()),
            );
        }
        line.child(self.text[..self.caret].to_string())
            .when(focused, |el| el.child(caret()))
            .child(self.text[self.caret..].to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_the_caret() {
        let mut input = Input::new("item_new");
        // The initial text is selected, so typing replaces it.
        input.insert("é b");
        assert_eq!(input.text(), "é b");
        input.move_to(input.previous());
        input.move_to(input.previous());
        assert_eq!(input.previous(), 0);
        input.insert("x");
        assert_eq!(input.text(), "éx b");
        input.move_to(input.text.len());
        assert_eq!(input.word_start(), 4);
        assert_eq!(input.next(), 5);
    }
}
