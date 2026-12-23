use gpui::{Rgba, rgba};

const fn hex_rgb(hex: u32) -> Rgba {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    Rgba { r, g, b, a: 1.0 }
}

pub const BLUE: Rgba = hex_rgb(0x1967D8);
pub const BG_APP: Rgba = hex_rgb(0x070F1D);
pub const BG_SIDEBAR: Rgba = hex_rgb(0x0B1525);
pub const BG_PANEL: Rgba = hex_rgb(0x0D1929);
pub const BG_ELEVATED: Rgba = hex_rgb(0x14253B);
pub const BG_HOVER: Rgba = hex_rgb(0x193454);
pub const BG_ACTIVE_PILL: Rgba = hex_rgb(0x174779);

pub const BORDER_SUBTLE: Rgba = hex_rgb(0x213550);
pub const BORDER_ACCENT: Rgba = hex_rgb(0x345C86);

pub const TEXT_PRIMARY: Rgba = hex_rgb(0xE8F3FF);
pub const TEXT_SECONDARY: Rgba = hex_rgb(0xB5C9E2);
pub const TEXT_MUTED: Rgba = hex_rgb(0x839EBD);

pub const ACCENT: Rgba = hex_rgb(0x69B8FF);
pub const ACCENT_SOFT: Rgba = hex_rgb(0x112F52);

// Disassembly syntax colors.
pub const ADDR_COLOR: Rgba = hex_rgb(0x91ADCC);
pub const BYTES_COLOR: Rgba = hex_rgb(0x7895B6);
pub const MNEM_CTRL: Rgba = hex_rgb(0x779DFF);
pub const MNEM_STACK: Rgba = hex_rgb(0x6DDCFF);
pub const MNEM_DEFAULT: Rgba = hex_rgb(0x83B8FF);
pub const OPERAND_COLOR: Rgba = hex_rgb(0xD6E9FF);

// Decompiled C lightweight syntax colors.
pub const C_KEYWORD: Rgba = hex_rgb(0x779DFF);
pub const C_TYPE: Rgba = hex_rgb(0x6DDCFF);
pub const C_NUMBER: Rgba = hex_rgb(0xF6B782);
pub const C_STRING: Rgba = hex_rgb(0x7DE3BF);
pub const C_COMMENT: Rgba = hex_rgb(0x839EBD);

// Proposal / git-style diff colors.
pub const DIFF_ADD_BG: Rgba = hex_rgb(0x13261E);
pub const DIFF_ADD_FG: Rgba = hex_rgb(0x7CE3A8);
pub const DIFF_DEL_BG: Rgba = hex_rgb(0x2A1519);
pub const DIFF_DEL_FG: Rgba = hex_rgb(0xF58A94);
pub const WARN_BG: Rgba = hex_rgb(0x2A2314);
pub const WARN_FG: Rgba = hex_rgb(0xE6C07B);

pub fn palette_backdrop() -> Rgba {
    rgba(0x020916bc)
}

#[cfg(target_os = "macos")]
pub const FONT_MONO: &str = "Menlo";
#[cfg(not(target_os = "macos"))]
pub const FONT_MONO: &str = "monospace";

#[cfg(target_os = "macos")]
pub const FONT_UI: &str = ".AppleSystemUIFont";
#[cfg(not(target_os = "macos"))]
pub const FONT_UI: &str = "sans-serif";

pub fn logo(width: f32) -> impl gpui::IntoElement {
    use gpui::{canvas, point, prelude::*, px};
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at =
                |x: f32, y: f32| bounds.origin + point(px(width * x / 80.), px(width * y / 80.));
            let mut path = gpui::PathBuilder::fill();
            for points in [
                [
                    (0., 37.),
                    (27., 1.),
                    (54., 37.),
                    (39., 37.),
                    (27., 20.),
                    (15., 37.),
                ],
                [
                    (40., 13.),
                    (51., 1.),
                    (79., 37.),
                    (64., 37.),
                    (51., 20.),
                    (47., 24.),
                ],
            ] {
                path.move_to(at(points[0].0, points[0].1));
                for (x, y) in &points[1..] {
                    path.line_to(at(*x, *y))
                }
                path.close()
            }
            if let Ok(path) = path.build() {
                window.paint_path(
                    path,
                    gpui::linear_gradient(
                        140.,
                        gpui::linear_color_stop(ACCENT, 0.),
                        gpui::linear_color_stop(BLUE, 1.),
                    ),
                )
            }
        },
    )
    .w(px(width))
    .h(px(width * 0.48))
    .flex_none()
}
