//! The Mirage mark and the text artwork. Everything is drawn, so there are no images to ship.
//!
//! The mark is a ridge in the shape of an M above a horizon. Below it hangs its reflection, cut
//! into slices that drift sideways like hot air does.

use gpui::{
    IntoElement, PathBuilder, Pixels, Point, SharedString, canvas, div, point, prelude::*, px,
};

use crate::theme;

/// The ridge on a unit square, from the left foot to the right one.
const RIDGE: [(f32, f32); 5] = [
    (0.06, 0.60),
    (0.31, 0.14),
    (0.50, 0.42),
    (0.69, 0.14),
    (0.94, 0.60),
];
const HORIZON: f32 = 0.60;

/// Slices of the reflection: top and bottom below the horizon, and how far each has drifted.
const SLICES: [(f32, f32, f32); 5] = [
    (0.045, 0.115, 0.035),
    (0.165, 0.212, -0.050),
    (0.240, 0.280, 0.060),
    (0.315, 0.342, -0.045),
    (0.375, 0.392, 0.030),
];

/// Height of the ridge above the horizon at `x`, or nothing beside it.
fn ridge(x: f32) -> Option<f32> {
    let segment = RIDGE
        .windows(2)
        .find(|pair| (pair[0].0..=pair[1].0).contains(&x))?;
    let [(x0, y0), (x1, y1)] = [segment[0], segment[1]];
    Some(HORIZON - (y0 + (y1 - y0) * (x - x0) / (x1 - x0)))
}

/// The parts of the ridge at least `height` above the horizon, as spans of `x`.
fn spans(height: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut start = None;
    for pair in RIDGE.windows(2) {
        let [(x0, y0), (x1, y1)] = [pair[0], pair[1]];
        let (h0, h1) = (HORIZON - y0, HORIZON - y1);
        if h0 <= height && h1 > height {
            start = Some(x0 + (x1 - x0) * (height - h0) / (h1 - h0));
        } else if h0 > height && h1 <= height {
            let end = x0 + (x1 - x0) * (h0 - height) / (h0 - h1);
            out.extend(start.take().map(|start| (start, end)));
        }
    }
    out
}

/// Shapes of the mark on a unit square.
fn outlines() -> Vec<Vec<(f32, f32)>> {
    let mut shapes = vec![RIDGE.to_vec()];
    for (top, bottom, drift) in SLICES {
        // The reflection is a little flatter than the ridge.
        for ((a, b), (c, d)) in spans(top * 1.12).into_iter().zip(spans(bottom * 1.12)) {
            shapes.push(vec![
                (a + drift, HORIZON + top),
                (b + drift, HORIZON + top),
                (d + drift, HORIZON + bottom),
                (c + drift, HORIZON + bottom),
            ]);
        }
    }
    shapes
}

pub fn mark(size: f32) -> impl IntoElement {
    let ink = theme::text_primary();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for shape in outlines() {
                let mut path = PathBuilder::fill();
                let at = |(x, y): (f32, f32)| -> Point<Pixels> {
                    bounds.origin + point(px(x * size), px(y * size))
                };
                path.move_to(at(shape[0]));
                for &corner in &shape[1..] {
                    path.line_to(at(corner));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            }
        },
    )
    .size(px(size))
    .flex_none()
}

const COLUMNS: usize = 72;
const ABOVE: usize = 13;
const BELOW: usize = 9;

/// The mark as text. `time` in seconds moves the reflection.
fn scene(time: f32) -> Vec<String> {
    let mut rows = Vec::with_capacity(ABOVE + BELOW + 1);
    let peak = HORIZON - RIDGE[1].1;
    let noise = |x: usize, y: usize| {
        let mut mixed = (x * 73 + y * 179 + 7) as u64;
        mixed = mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        mixed = (mixed ^ (mixed >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        (mixed >> 40) % 16
    };
    for row in 0..ABOVE {
        let height = peak * (ABOVE - row) as f32 / ABOVE as f32 - 0.012;
        rows.push(
            (0..COLUMNS)
                .map(|column| {
                    let x = (column as f32 + 0.5) / COLUMNS as f32;
                    let Some(top) = ridge(x).filter(|&top| top > height) else {
                        return ' ';
                    };
                    // Light falls from the left, so slopes facing right are in the shade.
                    let is_lit = matches!(x, 0.0..0.31 | 0.5..0.69);
                    let depth = (top - height) / peak;
                    match (is_lit, depth) {
                        (true, d) if d < 0.10 => '░',
                        // The lit side shows what the thing is made of.
                        (true, _) => char::from_digit(noise(column, row) as u32, 16).unwrap_or('0'),
                        (false, d) if d < 0.10 => '▓',
                        (false, _) => '█',
                    }
                })
                .collect(),
        );
    }
    rows.push("─".repeat(COLUMNS));
    for row in 0..BELOW {
        let fade = (row + 1) as f32 / BELOW as f32;
        let height = peak * (row as f32 + 0.6) / BELOW as f32;
        let wave = (time * 1.7 + row as f32 * 1.9).sin() + 0.5 * (time * 2.9 - row as f32).sin();
        let drift = wave * (0.006 + 0.028 * fade);
        rows.push(
            (0..COLUMNS)
                .map(|column| {
                    let x = (column as f32 + 0.5) / COLUMNS as f32 - drift;
                    if ridge(x).is_none_or(|top| top <= height) {
                        return ' ';
                    }
                    let is_lit = matches!(x, 0.0..0.31 | 0.5..0.69);
                    let gap = (column * 5 + row * 3) % 8;
                    match (is_lit, fade) {
                        (_, f) if gap as f32 / 8.0 < f - 0.35 => ' ',
                        (false, f) if f < 0.4 => '▒',
                        (false, _) => '░',
                        (true, f) if f < 0.4 => '░',
                        (true, _) => '·',
                    }
                })
                .collect(),
        );
    }
    rows
}

/// The large mark on the start page.
pub fn hero(time: f32) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .font_family(theme::FONT_MONO)
        .text_size(px(9.))
        .line_height(px(9.5))
        .whitespace_nowrap()
        .children(scene(time).into_iter().map(|row| {
            let color = if row.starts_with('─') {
                theme::text_muted()
            } else {
                theme::text_primary()
            };
            div().text_color(color).child(SharedString::from(row))
        }))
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

/// Turns while something works.
pub fn spinner() -> &'static str {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let frame = time.map_or(0, |d| d.as_millis() / 120) as usize;
    ["|", "/", "-", "\\"][frame % 4]
}

/// Where the light stands on something that turns around every three seconds, from 0 to 1.
pub fn turn() -> f32 {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    time.map_or(0., |d| (d.as_millis() % 3000) as f32 / 3000.)
}

/// A block of light travelling through a bar, for work of unknown length.
pub fn progress(frame: usize, width: usize) -> String {
    let at = frame % (width + 8);
    (0..width)
        .map(|ix| match (at as isize - 4 - ix as isize).unsigned_abs() {
            0..=1 => '█',
            2 => '▓',
            3 => '▒',
            _ => '░',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_fills_from_the_left() {
        assert_eq!(bar(0.0, 4), "░░░░");
        assert_eq!(bar(0.6, 4), "██▒░");
        assert_eq!(bar(2.0, 4), "████");
        assert_eq!(progress(6, 8), "▓███▓▒░░");
    }

    #[test]
    fn the_mark_is_symmetric_and_has_two_peaks() {
        assert_eq!(spans(0.1).len(), 1);
        assert_eq!(spans(0.3).len(), 2);
        assert!(spans(0.5).is_empty());
        assert!((ridge(0.2).unwrap() - ridge(0.8).unwrap()).abs() < 1e-6);
        for shape in outlines() {
            assert!(
                shape
                    .iter()
                    .all(|(x, y)| (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y))
            );
        }
    }

    #[test]
    fn scenes_keep_their_size() {
        for time in [0.0, 1.3, 9.7] {
            let rows = scene(time);
            assert_eq!(rows.len(), ABOVE + BELOW + 1);
            assert!(rows.iter().all(|row| row.chars().count() == COLUMNS));
        }
        println!("{}", scene(0.0).join("\n"));
    }
}
