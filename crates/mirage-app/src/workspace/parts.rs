//! Small controls that more than one screen uses. All of them are flat, and marks are characters.

use gpui::{Div, ElementId, FontWeight, SharedString, Stateful, div, prelude::*, px};

use crate::theme;

/// One of several choices next to each other.
pub fn choice(id: impl Into<ElementId>, is_active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .text_size(px(12.))
        .map(|el| match is_active {
            true => el
                .bg(theme::bg_active_pill())
                .text_color(theme::text_primary())
                .font_weight(FontWeight::MEDIUM),
            false => el
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary())),
        })
}

fn marked(id: impl Into<ElementId>, mark: &'static str, is_on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(20.))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(match is_on {
            true => theme::text_primary(),
            false => theme::text_muted(),
        })
        .hover(|s| s.text_color(theme::text_primary()))
        .child(
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.5))
                .child(mark),
        )
}

/// `[x]` in front of something that is on or off.
pub fn check(id: impl Into<ElementId>, is_on: bool) -> Stateful<Div> {
    marked(id, if is_on { "[x]" } else { "[ ]" }, is_on)
}

/// `(•)` in front of the one that is chosen.
pub fn radio(id: impl Into<ElementId>, is_on: bool) -> Stateful<Div> {
    marked(id, if is_on { "(•)" } else { "( )" }, is_on)
}

fn label(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(25.))
        .px_2p5()
        .rounded_md()
        .cursor_pointer()
        .text_size(px(12.))
        .child(label.into())
}

/// A quiet button.
pub fn button(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    label(id, text)
        .bg(theme::bg_elevated())
        .hover(|s| s.bg(theme::bg_active_pill()))
}

/// The button that matters most on a screen.
pub fn primary(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    label(id, text)
        .bg(theme::accent())
        .text_color(theme::accent_ink())
        .hover(|s| s.opacity(0.86))
}

/// The one line that separates things.
pub fn rule() -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(px(12.))
        .bg(theme::border_accent())
}

/// What lies above everything else, such as a list to choose from.
pub fn sheet(id: impl Into<ElementId>, width: f32, content: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .rounded_lg()
        .overflow_hidden()
        .bg(theme::bg_panel())
        .border_1()
        .border_color(theme::border_accent())
        .shadow_lg()
        .child(content)
}
