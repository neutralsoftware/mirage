//! Dithered and text artwork. Everything here is drawn from primitives, so there are no images.

use gpui::{IntoElement, Rgba, canvas, fill, point, prelude::*, px, size};

use crate::theme;

const BAYER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Ordered dithering: whether a cell is inked for a coverage between 0 and 1.
fn inked(col: usize, row: usize, coverage: f32) -> bool {
    coverage * 64.0 > BAYER[row % 8][col % 8] as f32 + 0.5
}

/// Ink coverage on a unit sphere lit from `phase`, or `None` outside of it.
fn sphere(x: f32, y: f32, phase: f32) -> Option<f32> {
    let depth = 1.0 - x * x - y * y;
    if depth < 0.0 {
        return None;
    }
    let (sin, cos) = phase.sin_cos();
    let light = [-0.34 + 0.26 * sin, -0.62 + 0.16 * cos, 0.66];
    let norm = light.iter().map(|v| v * v).sum::<f32>().sqrt();
    let facing = (x * light[0] + y * light[1] + depth.sqrt() * light[2]) / norm;
    Some(facing.max(0.0).powf(3.2) * 0.96 + 0.035)
}

/// The Mirage orb: a sphere shaded with a dot screen. `phase` moves the light around it.
pub fn orb(diameter: f32, pitch: f32, phase: f32) -> impl IntoElement {
    let ink = theme::text_primary();
    let disc = Rgba {
        a: 0.55,
        ..theme::bg_elevated()
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, disc).corner_radii(px(diameter / 2.0)));
            let cells = (diameter / pitch) as usize;
            let dot = px((pitch * 0.62).max(1.0));
            for row in 0..cells {
                for col in 0..cells {
                    let at = |i: usize| (i as f32 + 0.5) / cells as f32 * 2.0 - 1.0;
                    let Some(coverage) = sphere(at(col), at(row), phase) else {
                        continue;
                    };
                    if inked(col, row, coverage) {
                        let origin =
                            bounds.origin + point(px(col as f32 * pitch), px(row as f32 * pitch));
                        window.paint_quad(fill(gpui::Bounds::new(origin, size(dot, dot)), ink));
                    }
                }
            }
        },
    )
    .size(px(diameter))
    .flex_none()
}

/// A bar such as `████████▓░░░░░░░` for a fraction between 0 and 1.
pub fn bar(fraction: f32, width: usize) -> String {
    let filled = fraction.clamp(0.0, 1.0) * width as f32;
    (0..width)
        .map(|ix| match filled - ix as f32 {
            f if f >= 1.0 => '█',
            f if f >= 0.66 => '▓',
            f if f >= 0.33 => '▒',
            _ => '░',
        })
        .collect()
}

/// One frame of the text spinner shown while analysis runs.
pub fn spinner(frame: usize) -> &'static str {
    const FRAMES: [&str; 6] = ["░▒▓", "▒▓█", "▓█▓", "█▓▒", "▓▒░", "▒░▒"];
    FRAMES[frame % FRAMES.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_fills_from_the_left() {
        assert_eq!(bar(0.0, 4), "░░░░");
        assert_eq!(bar(0.5, 4), "██░░");
        assert_eq!(bar(0.6, 4), "██▒░");
        assert_eq!(bar(2.0, 4), "████");
    }

    #[test]
    fn dithering_follows_coverage() {
        let count = |c| (0..64).filter(|i| inked(i % 8, i / 8, c)).count();
        assert_eq!(count(0.0), 0);
        assert_eq!(count(0.5), 32);
        assert_eq!(count(1.0), 64);
        assert!(sphere(1.0, 1.0, 0.0).is_none());
        assert!(sphere(-0.3, -0.6, 0.0) > sphere(0.6, 0.6, 0.0));
    }
}
