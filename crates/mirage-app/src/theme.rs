//! Monochrome palette with a light and a dark variant, plus the bundled typefaces.
//!
//! Colors are functions rather than constants so the whole UI can switch appearance at runtime.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Rgba};
use serde::{Deserialize, Serialize};

static LIGHT: AtomicBool = AtomicBool::new(false);
static GLASS: AtomicBool = AtomicBool::new(false);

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

/// Whether the desktop shines through the window.
pub fn set_glass(on: bool) {
    GLASS.store(on, Ordering::Relaxed);
}

/// A color that lets some of what is behind the window through, if that is wanted.
fn clear(color: Rgba, dark: f32, light: f32) -> Rgba {
    let a = match (GLASS.load(Ordering::Relaxed), is_light()) {
        (false, _) => 1.,
        (true, true) => light,
        (true, false) => dark,
    };
    Rgba { a, ..color }
}

/// The ground that everything floats on.
pub fn ground() -> Rgba {
    clear(bg_app(), 0.74, 0.7)
}

/// The inside of a pane. Code has to stay easy to read on any desktop.
pub fn pane() -> Rgba {
    clear(bg_panel(), 0.86, 0.88)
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
            ..hex_rgb(0x2B2833)
        },
        false => veil(0.12, 0.),
    }
}

/// The frame of what lies above everything else. It hides what is under it.
pub fn sheet_frame() -> Rgba {
    Rgba {
        a: 0.94,
        ..hex_rgb(if is_light() { 0xF3F0F6 } else { 0x222026 })
    }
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
    bg_app:         0x0B0A0D, 0xEAE6EF;
    bg_panel:       0x121114, 0xFBFAFC;
    bg_field:       0x1B191F, 0xFFFFFF;
    sheet_top:      0x1C1A20, 0xFFFFFF;
    bg_elevated:    0x232128, 0xE5E1EA;
    bg_hover:       0x2A2830, 0xE2DEE8;
    bg_active_pill: 0x37343F, 0xD6D1DF;

    border_subtle:  0x29272E, 0xDEDAE5;
    border_accent:  0x4A4653, 0xB9B3C4;

    text_primary:   0xEDEAF2, 0x1B1A1E;
    text_secondary: 0xB7B3C0, 0x514D59;
    text_muted:     0x7F7B89, 0x827D8C;

    /// Marks the one place where the user is. The only color outside of code.
    here:           0xF07A45, 0xC64A18;
    tick:           0x35323B, 0xD2CCDA;
    selection:      0x4A4457, 0xCDC5DA;
    row_selected:   0x25222B, 0xE9E4EF;
    row_related:    0x1E1C22, 0xF1EDF5;
    row_current:    0x3A3223, 0xF5E8C8;
    breakpoint:     0xE0705A, 0xC2422A;
    token_match:    0x3B3646, 0xDCD4E6;

    addr_color:     0x8C8796, 0x7A7584;
    bytes_color:    0x625E6B, 0xA39EAD;
    mnem_ctrl:      0xE79A86, 0xA8432B;
    mnem_stack:     0xB9A3DA, 0x6B4BA0;
    mnem_default:   0xDFDBE7, 0x2C2A31;
    operand_color:  0xC9C5D2, 0x3C3943;

    c_keyword:      0xC4A9E6, 0x7347AE;
    c_type:         0xDCBE8A, 0x8A5A0B;
    c_number:       0xE5A07D, 0xA84C1D;
    c_string:       0xA8C898, 0x3F7332;
    c_function:     0xF4F1F8, 0x1B1A1E;
    c_param:        0xDDB3C4, 0x93385E;
    c_global:       0x9CC9BC, 0x23705F;
    c_comment:      0x75717F, 0x8E8998;

    edge_taken:     0x93BE86, 0x3F7332;
    edge_not_taken: 0xD98873, 0xA8432B;

    diff_del_fg:    0xE79A86, 0x9A3A26;
    warn_fg:        0xDCBE8A, 0x7D540F;
}

pub fn palette_backdrop() -> Rgba {
    Rgba {
        a: if is_light() { 0.22 } else { 0.5 },
        ..hex_rgb(if is_light() { 0x2B2833 } else { 0x08080A })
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
