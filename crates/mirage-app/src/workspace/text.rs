//! Lines of code: many colors in one piece of text, and which word was clicked.

use std::ops::Range;

use gpui::{
    Context, Div, FontWeight, HighlightStyle, MouseButton, MouseDownEvent, Rgba, SharedString,
    Stateful, StyledText, Window, div, prelude::*, px,
};
use mirage_core::TokenKind;

use super::Workspace;
use crate::project::NameKind;
use crate::theme;

#[derive(Default)]
pub struct Line {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// Where each piece ends.
    ends: Vec<usize>,
}

impl Line {
    pub fn push(&mut self, text: &str, color: Rgba) {
        self.push_marked(text, color, None);
    }

    pub fn push_marked(&mut self, text: &str, color: Rgba, background: Option<Rgba>) {
        let start = self.text.len();
        self.text.push_str(text);
        self.ends.push(self.text.len());
        if text.is_empty() {
            return;
        }
        let style = HighlightStyle {
            color: Some(color.into()),
            background_color: background.map(Into::into),
            ..HighlightStyle::default()
        };
        self.highlights.push((start..self.text.len(), style));
    }

    pub fn bold(&mut self) {
        if let Some((_, style)) = self.highlights.last_mut() {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
    }

    pub fn pieces(&self) -> usize {
        self.ends.len()
    }

    fn piece_at(ends: &[usize], index: usize) -> Option<usize> {
        let piece = ends.partition_point(|&end| end <= index);
        (piece < ends.len()).then_some(piece)
    }

    /// The text without anything to click.
    pub fn still(self) -> StyledText {
        StyledText::new(SharedString::from(self.text)).with_highlights(self.highlights)
    }

    /// A row that reports presses together with the piece under the pointer.
    pub fn row(
        self,
        id: impl Into<gpui::ElementId>,
        cx: &mut Context<Workspace>,
        press: impl Fn(
            &mut Workspace,
            Option<usize>,
            &MouseDownEvent,
            &mut Window,
            &mut Context<Workspace>,
        ) + Clone
        + 'static,
    ) -> Stateful<Div> {
        let ends = self.ends.clone();
        let text = self.still();
        let layout = text.layout().clone();
        let listener = move |button| {
            let (ends, layout, press) = (ends.clone(), layout.clone(), press.clone());
            let handler = move |this: &mut Workspace,
                                event: &MouseDownEvent,
                                window: &mut Window,
                                cx: &mut Context<Workspace>| {
                let index = layout.index_for_position(event.position).ok();
                let piece = index.and_then(|index| Self::piece_at(&ends, index));
                this.menu = None;
                press(this, piece, event, window, cx);
                cx.notify();
                cx.stop_propagation();
            };
            (button, handler)
        };
        let (left, on_left) = listener(MouseButton::Left);
        let (right, on_right) = listener(MouseButton::Right);
        div()
            .id(id)
            .flex()
            .whitespace_nowrap()
            .child(text)
            .on_mouse_down(left, cx.listener(on_left))
            .on_mouse_down(right, cx.listener(on_right))
    }
}

pub fn token_color(kind: TokenKind) -> Rgba {
    match kind {
        TokenKind::Keyword => theme::c_keyword(),
        TokenKind::Type => theme::c_type(),
        TokenKind::Number => theme::c_number(),
        TokenKind::Text => theme::c_string(),
        TokenKind::Function => theme::c_function(),
        TokenKind::Param => theme::c_param(),
        TokenKind::Global => theme::c_global(),
        TokenKind::Comment => theme::c_comment(),
        TokenKind::Error => theme::warn_fg(),
        TokenKind::Variable | TokenKind::Field | TokenKind::Label | TokenKind::Plain => {
            theme::operand_color()
        }
    }
}

pub fn name_color(kind: NameKind) -> Rgba {
    match kind {
        NameKind::Function => theme::c_function(),
        NameKind::Import => theme::c_keyword(),
        NameKind::Data => theme::c_global(),
        NameKind::Text => theme::c_string(),
    }
}

/// A small key cap, such as the ones next to commands.
/// Cuts text that is longer than `max` characters. gpui only clips it, in the middle of a letter.
pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.trim_end().to_string() + "…"
}

/// Cuts the front of a path, because folders further in say more.
pub fn shorten_path(path: &str, max: usize) -> String {
    let count = path.chars().count();
    if count <= max {
        return path.to_string();
    }
    let tail: String = path.chars().skip(count + 1 - max).collect();
    let start = tail.find(['/', '\\']).unwrap_or(0);
    format!("…{}", &tail[start..])
}

pub fn key_cap(keys: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded_sm()
        .bg(theme::bg_elevated())
        .text_size(px(11.))
        .line_height(px(18.))
        .text_color(theme::text_secondary())
        .child(keys.into())
}

/// An uppercase caption above a group.
pub fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(10.5))
        .font_family(theme::FONT_MONO)
        .text_color(theme::text_muted())
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        assert_eq!(shorten("main", 8), "main");
        assert_eq!(shorten("std::vector", 8), "std::ve…");
        assert_eq!(shorten_path("~/a.out", 20), "~/a.out");
        assert_eq!(
            shorten_path("~/Downloads/firmware/bin", 16),
            "…/firmware/bin"
        );
    }
}
