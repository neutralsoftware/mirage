use gpui::{Rgba, rgba};

const fn hex_rgb(hex: u32) -> Rgba {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    Rgba { r, g, b, a: 1.0 }
}

// Layered dark-mode-first charcoal/graphite palette inspired by T3 Code / Aside / Ask.
pub const BG_APP: Rgba = hex_rgb(0x0D0E12);
pub const BG_SIDEBAR: Rgba = hex_rgb(0x111318);
pub const BG_PANEL: Rgba = hex_rgb(0x14161D);
pub const BG_ELEVATED: Rgba = hex_rgb(0x1A1D26);
pub const BG_HOVER: Rgba = hex_rgb(0x1F232F);
pub const BG_ACTIVE_PILL: Rgba = hex_rgb(0x232838);

pub const BORDER_SUBTLE: Rgba = hex_rgb(0x232632);
pub const BORDER_ACCENT: Rgba = hex_rgb(0x3B4666);

pub const TEXT_PRIMARY: Rgba = hex_rgb(0xE6E9F2);
pub const TEXT_SECONDARY: Rgba = hex_rgb(0x9BA3B8);
pub const TEXT_MUTED: Rgba = hex_rgb(0x636B80);

pub const ACCENT: Rgba = hex_rgb(0x7AA2F7);
pub const ACCENT_SOFT: Rgba = hex_rgb(0x1C2538);

// Disassembly syntax colors.
pub const ADDR_COLOR: Rgba = hex_rgb(0x6C758C);
pub const BYTES_COLOR: Rgba = hex_rgb(0x4E566A);
pub const MNEM_CTRL: Rgba = hex_rgb(0xC099FF);
pub const MNEM_STACK: Rgba = hex_rgb(0x7DCFFF);
pub const MNEM_DEFAULT: Rgba = hex_rgb(0x82AAFF);
pub const OPERAND_COLOR: Rgba = hex_rgb(0xD5DBE8);

// Decompiled C lightweight syntax colors.
pub const C_KEYWORD: Rgba = hex_rgb(0xC099FF);
pub const C_TYPE: Rgba = hex_rgb(0x7DCFFF);
pub const C_NUMBER: Rgba = hex_rgb(0xF6B782);
pub const C_STRING: Rgba = hex_rgb(0x98D69B);
pub const C_COMMENT: Rgba = hex_rgb(0x636B80);

// Proposal / git-style diff colors.
pub const DIFF_ADD_BG: Rgba = hex_rgb(0x13261E);
pub const DIFF_ADD_FG: Rgba = hex_rgb(0x7CE3A8);
pub const DIFF_DEL_BG: Rgba = hex_rgb(0x2A1519);
pub const DIFF_DEL_FG: Rgba = hex_rgb(0xF58A94);
pub const WARN_BG: Rgba = hex_rgb(0x2A2314);
pub const WARN_FG: Rgba = hex_rgb(0xE6C07B);

pub fn palette_backdrop() -> Rgba {
    rgba(0x050608cc)
}

#[cfg(target_os = "macos")]
pub const FONT_MONO: &str = "Menlo";
#[cfg(not(target_os = "macos"))]
pub const FONT_MONO: &str = "monospace";

#[cfg(target_os = "macos")]
pub const FONT_UI: &str = ".AppleSystemUIFont";
#[cfg(not(target_os = "macos"))]
pub const FONT_UI: &str = "sans-serif";
