//! Surfaces that float: panes with a double edge, pills, and buttons with a metal rim.

use gpui::{
    Background, BoxShadow, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, div,
    linear_color_stop, linear_gradient, point, prelude::*, px,
};

use crate::theme;

/// The gap between everything that floats.
pub const GAP: f32 = 7.;

fn between(angle: f32, from: Rgba, to: Rgba) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(from, 0.),
        linear_color_stop(to, 1.),
    )
}

fn shadow(strength: f32) -> Vec<BoxShadow> {
    let alpha = if theme::is_light() { 0.13 } else { 0.5 } * strength;
    vec![
        BoxShadow {
            color: gpui::hsla(0.72, 0.12, 0.06, alpha),
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
        },
        BoxShadow {
            color: gpui::hsla(0.72, 0.12, 0.06, alpha * 0.8),
            offset: point(px(0.), px(10. * strength)),
            blur_radius: px(28. * strength),
            spread_radius: px(-4.),
        },
    ]
}

/// Light falls on glass from above.
fn sheen() -> Background {
    between(180., theme::glass_top(), theme::glass_bottom())
}

/// A bar of controls.
pub fn pill() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .rounded_full()
        .bg(sheen())
        .border_1()
        .border_color(theme::glass_edge())
        .shadow(shadow(0.4))
}

/// The line between two things in a pill.
pub fn separator() -> Div {
    div()
        .flex_none()
        .w(px(1.))
        .h(px(13.))
        .bg(theme::glass_edge())
}

/// A pane: a frame of glass with the content set into it.
pub fn pane(content: impl IntoElement) -> Div {
    div()
        .min_w_0()
        .h_full()
        .flex()
        .p(px(3.))
        .rounded(px(15.))
        .bg(sheen())
        .border_1()
        .border_color(theme::glass_edge())
        .shadow(shadow(0.3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .overflow_hidden()
                .rounded(px(11.))
                .bg(theme::pane())
                .border_1()
                .border_color(theme::border_subtle())
                .child(content),
        )
}

/// A pane that lies above the others, such as a dialog.
pub fn sheet(id: impl Into<ElementId>, width: f32, content: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .p(px(5.))
        .rounded(px(22.))
        .bg(theme::sheet_frame())
        .border_1()
        .border_color(theme::glass_edge())
        .shadow(shadow(1.4))
        .child(
            div()
                .overflow_hidden()
                .rounded(px(17.))
                .bg(between(180., theme::sheet_top(), theme::bg_panel()))
                .border_1()
                .border_color(theme::border_subtle())
                .child(content),
        )
}

/// Where the user types.
pub fn field(is_focused: bool) -> Div {
    div()
        .flex()
        .items_center()
        .rounded_full()
        .bg(theme::bg_field())
        .border_1()
        .border_color(match is_focused {
            true => theme::border_accent(),
            false => theme::border_subtle(),
        })
}

/// One of several choices next to each other.
pub fn choice(id: impl Into<ElementId>, is_active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .px_2p5()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(12.))
        .border_1()
        .map(|el| match is_active {
            true => el
                .bg(theme::bg_active_pill())
                .border_color(theme::glass_edge())
                .text_color(theme::text_primary())
                .font_weight(FontWeight::MEDIUM),
            false => el
                .border_color(gpui::transparent_black())
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary())),
        })
}

/// A quiet button.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_2()
        .h(px(28.))
        .px_3()
        .rounded_full()
        .bg(sheen())
        .border_1()
        .border_color(theme::glass_edge())
        .cursor_pointer()
        .text_size(px(12.))
        .hover(|s| s.bg(theme::bg_active_pill()))
        .child(label.into())
}

/// The one button that matters most on a screen. Its rim is polished metal, on which the light
/// stands at `turn`, from 0 to 1.
pub fn metal(id: impl Into<ElementId>, turn: f32, content: impl IntoElement) -> Stateful<Div> {
    let is_light = theme::is_light();
    let clear = Rgba {
        a: 0.,
        ..gpui::rgb(0xffffff)
    };
    let glint = |color: u32, a: f32| Rgba {
        a,
        ..gpui::rgb(color)
    };
    let angle = |offset: f32| (turn * 360. + offset).rem_euclid(360.);
    let layer = |angle: f32, color: Rgba, reach: f32| {
        div()
            .absolute()
            .inset_0()
            .rounded_full()
            .bg(linear_gradient(
                angle,
                linear_color_stop(color, 0.),
                linear_color_stop(clear, reach),
            ))
    };
    let (dark, bright) = match is_light {
        true => (gpui::rgb(0x6F6A78), gpui::rgb(0xB9B4C2)),
        false => (gpui::rgb(0x2C2932), gpui::rgb(0x6D6878)),
    };
    let fill = match is_light {
        true => between(180., gpui::rgb(0x35323C), gpui::rgb(0x131216)),
        false => between(180., gpui::rgb(0x2A2830), gpui::rgb(0x0A090C)),
    };
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .rounded_full()
        .p(px(1.5))
        .bg(between(angle(200.), dark, bright))
        .shadow(shadow(0.5))
        .cursor_pointer()
        // A cold light, a warm one from the side, and a soft one from below.
        .child(layer(angle(155.), glint(0xFFFFFF, 1.), 0.42))
        .child(layer(angle(232.), glint(0xFFC79E, 0.85), 0.2))
        .child(layer(angle(18.), glint(0xDCD2F2, 0.75), 0.3))
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded_full()
                .bg(fill)
                .text_color(gpui::rgb(0xF4F1F8))
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| s.text_color(gpui::rgb(0xffffff)).opacity(0.9))
                .child(content),
        )
}

/// A metal button with a word on it.
pub fn metal_label(id: impl Into<ElementId>, turn: f32, label: impl IntoElement) -> Stateful<Div> {
    metal(
        id,
        turn,
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(27.))
            .px_3p5()
            .text_size(px(12.5))
            .child(label),
    )
}

/// The marks of a ruler next to a row of a list. The one of the chosen row reaches furthest, and
/// those around it lean towards it.
pub fn ticks(distance: Option<usize>, is_long: bool, height: f32) -> Div {
    let (width, color) = match distance {
        Some(0) => (24., theme::here()),
        Some(1) => (17., theme::text_muted()),
        Some(2) => (14., theme::text_muted()),
        _ if is_long => (12., theme::border_accent()),
        _ => (7., theme::border_accent()),
    };
    let line = |width: f32, color: Rgba| div().w(px(width)).h(px(1.)).bg(color);
    let minor = match distance {
        Some(0 | 1) => 10.,
        _ => 5.,
    };
    div()
        .flex_none()
        .w(px(24.))
        .h(px(height))
        .flex()
        .flex_col()
        .justify_between()
        .child(line(minor, theme::tick()))
        .child(line(width, color))
        .child(div().h(px(1.)))
}
