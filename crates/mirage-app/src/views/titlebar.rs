//! Client-drawn window chrome.
//!
//! Mirage hides the native titlebar, so on Windows it must tell the OS which pixels move the
//! window and which are the caption buttons. Glyphs are drawn as paths and never depend on an
//! icon font being installed.

use gpui::{
    Bounds, Context, Decorations, Div, MouseButton, PathBuilder, Pixels, Render, Rgba, Stateful,
    Window, WindowControlArea, canvas, div, point, prelude::*, px,
};

use crate::theme;

pub const HEIGHT: f32 = 40.0;

/// Space the macOS traffic lights take up on the left.
pub fn leading_inset(window: &Window) -> Pixels {
    if cfg!(target_os = "macos") && !window.is_fullscreen() {
        px(84.0)
    } else {
        px(14.0)
    }
}

/// Makes an element behave like a native titlebar. Interactive children must call `.occlude()`,
/// otherwise Windows treats a press on them as the start of a window drag.
pub fn draggable(el: Stateful<Div>) -> Stateful<Div> {
    let el = el.window_control_area(WindowControlArea::Drag);
    if cfg!(windows) {
        return el;
    }
    el.on_mouse_down(MouseButton::Left, |event, window, _| {
        if event.click_count == 2 {
            if cfg!(target_os = "macos") {
                window.titlebar_double_click()
            } else {
                window.zoom_window()
            }
        } else if !cfg!(target_os = "macos") {
            window.start_window_move()
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Minimize,
    Maximize,
    Close,
}

/// Minimize, maximize and close. Empty on macOS, and on Linux when the compositor draws them.
pub fn window_controls<V: Render>(window: &Window, cx: &mut Context<V>) -> Option<Div> {
    let needed = cfg!(windows)
        || (cfg!(not(target_os = "macos"))
            && matches!(window.window_decorations(), Decorations::Client { .. }));
    if !needed || window.is_fullscreen() {
        return None;
    }
    let maximized = window.is_maximized();
    Some(
        div()
            .flex()
            .flex_none()
            .h_full()
            .child(control(Control::Minimize, maximized, cx))
            .child(control(Control::Maximize, maximized, cx))
            .child(control(Control::Close, maximized, cx)),
    )
}

fn control<V: Render>(kind: Control, maximized: bool, cx: &mut Context<V>) -> impl IntoElement {
    let (id, area) = match kind {
        Control::Minimize => ("window-minimize", WindowControlArea::Min),
        Control::Maximize => ("window-maximize", WindowControlArea::Max),
        Control::Close => ("window-close", WindowControlArea::Close),
    };
    let hover = if kind == Control::Close {
        gpui::rgb(0xC42B1C)
    } else {
        theme::bg_hover()
    };
    div()
        .id(id)
        .group(id)
        .occlude()
        .window_control_area(area)
        .w(px(46.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(hover))
        // Windows acts on the hit-test area itself; elsewhere the click is ours to handle.
        .when(!cfg!(windows), |el| {
            el.on_click(cx.listener(move |_, _, window, _| match kind {
                Control::Minimize => window.minimize_window(),
                Control::Maximize => window.zoom_window(),
                Control::Close => window.remove_window(),
            }))
        })
        .child(glyph(kind, maximized))
}

fn glyph(kind: Control, maximized: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for line in outline(kind, maximized) {
                stroke(bounds, line, theme::text_primary(), window)
            }
        },
    )
    .size(px(10.0))
}

/// Polylines on a 10 by 10 grid.
fn outline(kind: Control, maximized: bool) -> Vec<&'static [(f32, f32)]> {
    match (kind, maximized) {
        (Control::Minimize, _) => vec![&[(0.0, 5.0), (10.0, 5.0)]],
        (Control::Maximize, false) => {
            vec![&[(0.5, 0.5), (9.5, 0.5), (9.5, 9.5), (0.5, 9.5), (0.5, 0.5)]]
        }
        (Control::Maximize, true) => vec![
            &[(0.5, 2.5), (7.5, 2.5), (7.5, 9.5), (0.5, 9.5), (0.5, 2.5)],
            &[(2.5, 2.5), (2.5, 0.5), (9.5, 0.5), (9.5, 7.5), (7.5, 7.5)],
        ],
        (Control::Close, _) => vec![&[(0.0, 0.0), (10.0, 10.0)], &[(10.0, 0.0), (0.0, 10.0)]],
    }
}

fn stroke(bounds: Bounds<Pixels>, line: &[(f32, f32)], color: Rgba, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(1.0));
    for (ix, &(x, y)) in line.iter().enumerate() {
        let at = bounds.origin + point(px(x), px(y));
        if ix == 0 {
            path.move_to(at)
        } else {
            path.line_to(at)
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color)
    }
}
