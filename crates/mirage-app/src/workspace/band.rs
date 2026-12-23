//! The whole program on one strip: what is code, what is data, and where the user is.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{Bounds, Context, MouseButton, Pixels, canvas, div, fill, point, prelude::*, px, size};
use mirage_core::{Address, FunctionOrigin};

use super::Workspace;
use crate::project::Project;
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Code that belongs to no function.
    Loose,
    Function,
    Library,
    Import,
    Data,
    Text,
}

impl Kind {
    fn color(self) -> gpui::Rgba {
        match self {
            Kind::Loose => theme::border_accent(),
            Kind::Function => theme::text_secondary(),
            Kind::Library => theme::mnem_stack(),
            Kind::Import => theme::c_type(),
            Kind::Data => theme::c_global(),
            Kind::Text => theme::c_string(),
        }
    }
}

/// A section and the share of the strip it gets.
#[derive(Debug)]
struct Part {
    addresses: Range<Address>,
    place: Range<f32>,
}

#[derive(Default)]
pub struct Band {
    parts: Vec<Part>,
    /// Neighbors of the same kind are one piece.
    pieces: Vec<(Range<f32>, Kind)>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pub hovered: Option<Address>,
}

/// Pieces narrower than this cannot be seen.
const STEPS: usize = 1600;

impl Band {
    pub fn new(project: &Project) -> Self {
        let program = &project.program;
        let sections = &program.info.sections;
        let code: u64 = sections
            .iter()
            .filter(|s| s.is_executable)
            .map(|s| s.size)
            .sum();
        // A large empty array should not push the code into a corner, nor should a small section
        // disappear.
        let most = (code * 2).max(0x1_0000);
        let sizes: Vec<f32> = sections.iter().map(|s| s.size.min(most) as f32).collect();
        let least = sizes.iter().sum::<f32>() / 250.;
        let sizes: Vec<f32> = sizes
            .into_iter()
            .map(|size| if size > 0. { size.max(least) } else { 0. })
            .collect();
        let all: f32 = sizes.iter().sum::<f32>().max(1.);
        let mut start = 0.;
        let mut parts = Vec::new();
        for (section, size) in sections.iter().zip(sizes).filter(|(_, size)| *size > 0.) {
            let end = start + size / all;
            parts.push(Part {
                addresses: section.address..section.address + section.size,
                place: start..end,
            });
            start = end;
        }
        let mut band = Self {
            parts,
            ..Self::default()
        };
        let mut pieces: Vec<(Range<f32>, Kind)> = Vec::new();
        for step in 0..STEPS {
            let place = step as f32 / STEPS as f32;
            let next = (step + 1) as f32 / STEPS as f32;
            let Some(range) = band.addresses(place, next) else {
                continue;
            };
            let kind = kind_of(project, range);
            match pieces.last_mut() {
                Some((last, same)) if *same == kind && last.end == place => last.end = next,
                _ => pieces.push((place..next, kind)),
            }
        }
        band.pieces = pieces;
        band
    }

    /// The addresses between two places of the strip, as far as they are in one section.
    fn addresses(&self, from: f32, to: f32) -> Option<Range<Address>> {
        let middle = (from + to) / 2.;
        let part = self.parts.iter().find(|p| p.place.contains(&middle))?;
        let size = (part.addresses.end - part.addresses.start) as f64;
        let share = f64::from(part.place.end - part.place.start);
        let at = |place: f32| {
            let inside = f64::from(place - part.place.start) / share;
            part.addresses.start + (inside.clamp(0., 1.) * size) as u64
        };
        let start = at(from).min(part.addresses.end - 1);
        Some(start..at(to).clamp(start + 1, part.addresses.end))
    }

    fn address(&self, place: f32) -> Option<Address> {
        let place = place.clamp(0., 0.99999);
        self.addresses(place, place + f32::EPSILON).map(|r| r.start)
    }

    fn place(&self, address: Address) -> Option<f32> {
        let part = self.parts.iter().find(|p| p.addresses.contains(&address))?;
        let size = (part.addresses.end - part.addresses.start) as f64;
        let inside = (address - part.addresses.start) as f64 / size;
        Some(part.place.start + inside as f32 * (part.place.end - part.place.start))
    }
}

/// What most of a stretch of the program is.
fn kind_of(project: &Project, range: Range<Address>) -> Kind {
    let middle = range.start + (range.end - range.start) / 2;
    let is_code = project.section(middle).is_some_and(|s| s.is_executable);
    if is_code {
        // Between two functions there may only be padding.
        let around = |address| project.function_around(address);
        let function = around(middle)
            .or_else(|| around(range.start))
            .or_else(|| around(range.end - 1));
        return match function.map(|f| f.origin) {
            None => Kind::Loose,
            Some(FunctionOrigin::ImportStub) => Kind::Import,
            Some(FunctionOrigin::Library) => Kind::Library,
            Some(_) => Kind::Function,
        };
    }
    let strings = &project.program.strings;
    let next = strings.partition_point(|s| s.address < range.end);
    let is_text = next.checked_sub(1).is_some_and(|last| {
        let last = &strings[last];
        last.address + last.text.len() as u64 > range.start
    });
    match is_text {
        true => Kind::Text,
        false => Kind::Data,
    }
}

impl Workspace {
    pub(super) fn render_band(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pieces = self.band.pieces.clone();
        let edges: Vec<f32> = self.band.parts.iter().map(|p| p.place.end).collect();
        let here = self.band.place(self.address);
        let current = self.debug.current().and_then(|at| self.band.place(at));
        let breakpoints = self.debug.breakpoints.iter();
        let marks: Vec<f32> = breakpoints.filter_map(|&a| self.band.place(a)).collect();
        let bounds = self.band.bounds.clone();
        div()
            .id("band")
            .flex_none()
            .w_full()
            .h(px(15.))
            .px_3()
            .py(px(3.))
            .bg(theme::bg_titlebar())
            .border_b_1()
            .border_color(theme::border_subtle())
            .cursor_pointer()
            .child(
                canvas(
                    move |area, _, _| bounds.set(area),
                    move |area, (), window, _| {
                        let bar = |from: f32, width: Pixels| Bounds {
                            origin: point(area.origin.x + area.size.width * from, area.origin.y),
                            size: size(width, area.size.height),
                        };
                        for (place, kind) in &pieces {
                            let width = area.size.width * (place.end - place.start);
                            let color = gpui::Rgba {
                                a: 0.62,
                                ..kind.color()
                            };
                            window.paint_quad(fill(bar(place.start, width), color));
                        }
                        for edge in &edges {
                            window.paint_quad(fill(bar(*edge, px(1.)), theme::bg_titlebar()));
                        }
                        for mark in &marks {
                            window.paint_quad(fill(bar(*mark, px(2.)), theme::breakpoint()));
                        }
                        let places = [(here, theme::accent()), (current, theme::warn_fg())];
                        for (place, color) in places {
                            let Some(place) = place else { continue };
                            let mut mark = bar(place, px(3.));
                            mark.origin.x -= px(1.);
                            mark.origin.y -= px(3.);
                            mark.size.height += px(6.);
                            window.paint_quad(fill(mark, color));
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if let Some(address) = this.band_address(event.position.x) {
                        this.go_to(address, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                let hovered = this.band_address(event.position.x);
                if this.band.hovered != hovered {
                    this.band.hovered = hovered;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, is_inside: &bool, _, cx| {
                if !is_inside {
                    this.band.hovered = None;
                    cx.notify();
                }
            }))
    }

    fn band_address(&self, x: Pixels) -> Option<Address> {
        let area = self.band.bounds.get();
        let width = f32::from(area.size.width).max(1.);
        self.band.address(f32::from(x - area.origin.x) / width)
    }

    /// What is under the pointer.
    pub(super) fn band_note(&self) -> Option<String> {
        let (address, project) = (self.band.hovered?, self.project.as_ref()?);
        let section = project.section(address)?;
        Some(match project.function_around(address) {
            Some(f) => format!("{address:#x}  {}", project.function_name(f)),
            None => format!("{address:#x}  {}", section.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_addresses_agree() {
        let part = |addresses, place| Part { addresses, place };
        let band = Band {
            parts: vec![
                part(0x1000..0x2000, 0.0..0.25),
                part(0x8000_0000..0x8000_0010, 0.25..1.0),
            ],
            ..Band::default()
        };
        assert_eq!(band.place(0x1800), Some(0.125));
        assert_eq!(band.place(0x3000), None);
        assert_eq!(band.address(0.), Some(0x1000));
        assert_eq!(band.address(-3.), Some(0x1000));
        assert_eq!(band.address(7.), Some(0x8000_000f));
        for address in [0x1000, 0x1234, 0x8000_0000, 0x8000_0009] {
            let place = band.place(address).unwrap();
            let found = band.address(place + 0.0001).unwrap();
            assert!(found.abs_diff(address) <= 2, "{address:#x} {found:#x}");
        }
        assert_eq!(Band::default().address(0.5), None);
    }
}
