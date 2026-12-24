//! Monochrome palette with a light and a dark variant, plus the bundled typefaces.
//!
//! Colors are functions rather than constants so the whole UI can switch appearance at runtime.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Rgba};
use serde::{Deserialize, Serialize};

static LIGHT: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// Resolve the preference against the current OS appearance and make it active.
pub fn apply(preference: Appearance, system: gpui::WindowAppearance) {
    let light = match preference {
        Appearance::Light => true,
        Appearance::Dark => false,
        Appearance::System => matches!(
            system,
            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
        ),
    };
    LIGHT.store(light, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

fn veil(dark: f32, light: f32) -> Rgba {
    Rgba {
        a: if is_light() { light } else { dark },
        ..hex_rgb(0xFFFFFF)
    }
}

pub fn glass_top() -> Rgba {
    veil(0.085, 0.9)
}

pub fn glass_bottom() -> Rgba {
    veil(0.03, 0.5)
}

pub fn glass_edge() -> Rgba {
    match is_light() {
        true => Rgba {
            a: 0.12,
            ..hex_rgb(0x1E1E1E)
        },
        false => veil(0.12, 0.),
    }
}

/// The frame of what lies above everything else.
pub fn sheet_frame() -> Rgba {
    hex_rgb(if is_light() { 0xF2F2F2 } else { 0x212121 })
}

const fn hex_rgb(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

macro_rules! palette {
    ($($(#[$note:meta])* $name:ident: $dark:literal, $light:literal;)*) => {
        $($(#[$note])* pub fn $name() -> Rgba {
            hex_rgb(if is_light() { $light } else { $dark })
        })*
    };
}

palette! {
    bg_app:         0x0A0A0A, 0xE9E9E9;
    bg_panel:       0x121212, 0xFCFCFC;
    bg_field:       0x1A1A1A, 0xFFFFFF;
    sheet_top:      0x1B1B1B, 0xFFFFFF;
    bg_elevated:    0x232323, 0xE4E4E4;
    bg_hover:       0x292929, 0xE1E1E1;
    bg_active_pill: 0x363636, 0xD5D5D5;

    border_subtle:  0x282828, 0xDCDCDC;
    border_accent:  0x4A4A4A, 0xB5B5B5;

    text_primary:   0xEDEDED, 0x1A1A1A;
    text_secondary: 0xB5B5B5, 0x4E4E4E;
    text_muted:     0x7E7E7E, 0x767676;

    /// Marks the one place where the user is. The only color outside of code.
    here:           0x3DDC97, 0x0A8F5B;
    tick:           0x353535, 0xCFCFCF;
    selection:      0x2C4A3D, 0xBFE3D2;
    row_selected:   0x242424, 0xE9E9E9;
    row_related:    0x1D1D1D, 0xF2F2F2;
    row_current:    0x3A3220, 0xF7EAC4;
    breakpoint:     0xE5575F, 0xC92A3A;
    token_match:    0x3A3A3A, 0xDADADA;

    addr_color:     0x8A8A8A, 0x727272;
    bytes_color:    0x616161, 0x9C9C9C;
    mnem_ctrl:      0xEE959B, 0xB02E48;
    mnem_stack:     0x9E9E9E, 0x6E6E6E;
    mnem_default:   0xDEDEDE, 0x2A2A2A;
    operand_color:  0xC6C6C6, 0x3B3B3B;

    c_keyword:      0xEE959B, 0xB02E48;
    c_type:         0xE3C878, 0x7D5D00;
    c_number:       0x8ADBB8, 0x0B7556;
    c_string:       0xBFD08A, 0x566E12;
    c_function:     0xF5F5F5, 0x1A1A1A;
    c_param:        0xDCC2A4, 0x7E5427;
    c_global:       0x8CCFC4, 0x17706A;
    c_comment:      0x767676, 0x858585;

    edge_taken:     0x6FCF97, 0x23814E;
    edge_not_taken: 0xE5848A, 0xB23A48;

    diff_del_fg:    0xEE959B, 0xA32A40;
    warn_fg:        0xE3C878, 0x7D5D00;
}

pub fn palette_backdrop() -> Rgba {
    Rgba {
        a: if is_light() { 0.22 } else { 0.5 },
        ..hex_rgb(if is_light() { 0x1E1E1E } else { 0x050505 })
    }
}

/// Bundled so that every platform renders the same text. Windows has no font called
/// `monospace` or `sans-serif`, so asking for those left it with a mismatched fallback.
pub const FONT_UI: &str = "Geist";
pub const FONT_MONO: &str = "Geist Mono";
pub const FONT_DISPLAY: &str = "Geist Pixel";

pub fn load_fonts(cx: &App) -> gpui::Result<()> {
    macro_rules! font {
        ($file:literal) => {
            Cow::Borrowed(include_bytes!(concat!("../assets/fonts/", $file)).as_slice())
        };
    }
    cx.text_system().add_fonts(vec![
        font!("Geist-Regular.ttf"),
        font!("Geist-Medium.ttf"),
        font!("Geist-SemiBold.ttf"),
        font!("GeistMono-Regular.ttf"),
        font!("GeistMono-Medium.ttf"),
        font!("GeistMono-SemiBold.ttf"),
        font!("GeistPixel-Square.ttf"),
    ])
}
