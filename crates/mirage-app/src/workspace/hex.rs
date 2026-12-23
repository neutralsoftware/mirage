//! The bytes of every section.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Context, ScrollStrategy, UniformListScrollHandle, prelude::*, px, uniform_list};
use mirage_core::Address;

use super::text::Line;
use super::{Pane, Workspace};
use crate::project::Project;
use crate::theme;

const PAGE: u64 = 4096;
const CACHED: usize = 512;

#[derive(Default)]
pub struct Hex {
    /// `None` while a page is being read.
    pages: HashMap<Address, Option<Rc<Vec<u8>>>>,
    scroll: UniformListScrollHandle,
}

/// Each section takes one row for its name and one for every 16 bytes.
fn section_rows(size: u64) -> usize {
    1 + size.div_ceil(16) as usize
}

enum Row<'a> {
    Title(&'a mirage_core::SectionInfo),
    /// Address of the row, and the part of it inside the section.
    Bytes(Address, std::ops::Range<Address>),
}

fn row(project: &Project, mut n: usize) -> Option<Row<'_>> {
    for section in &project.program.info.sections {
        let rows = section_rows(section.size);
        if n == 0 {
            return Some(Row::Title(section));
        }
        if n < rows {
            let start = section.address + (n as u64 - 1) * 16;
            return Some(Row::Bytes(
                start,
                start..(start + 16).min(section.address + section.size),
            ));
        }
        n -= rows;
    }
    None
}

impl Hex {
    pub fn reveal(&self, address: Address, project: &Project) {
        let mut row = 0;
        for section in &project.program.info.sections {
            if address >= section.address && address - section.address < section.size {
                row += 1 + ((address - section.address) / 16) as usize;
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                return;
            }
            row += section_rows(section.size);
        }
    }
}

impl Workspace {
    pub(super) fn render_hex(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = self.project.iter().flat_map(|p| &p.program.info.sections);
        let rows = sections.map(|s| section_rows(s.size)).sum();
        self.code_font()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme::bg_panel())
            .child(
                uniform_list(
                    "hex",
                    rows,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        this.read_pages(range.clone(), cx);
                        range
                            .filter_map(|n| this.render_hex_row(n, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(self.hex.scroll.clone())
                .size_full()
                .p_3(),
            )
    }

    fn read_pages(&mut self, rows: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let mut wanted: Vec<Address> = rows
            .filter_map(|n| match row(project, n)? {
                Row::Bytes(_, bytes) => Some([bytes.start / PAGE, (bytes.end - 1) / PAGE]),
                Row::Title(_) => None,
            })
            .flatten()
            .map(|page| page * PAGE)
            .filter(|page| !self.hex.pages.contains_key(page))
            .collect();
        wanted.dedup();
        if self.hex.pages.len() + wanted.len() > CACHED {
            self.hex.pages.retain(|_, page| page.is_none());
        }
        for page in wanted {
            self.hex.pages.insert(page, None);
            // Sections do not start on page boundaries, so read what is mapped piece by piece.
            let parts: Vec<(Address, usize)> = project
                .program
                .info
                .sections
                .iter()
                .filter_map(|s| {
                    let start = s.address.max(page);
                    let end = (s.address + s.size).min(page + PAGE);
                    (start < end).then(|| (start, (end - start) as usize))
                })
                .collect();
            let (worker, session) = (self.worker.clone(), self.session);
            cx.spawn(async move |this, cx| {
                let bytes = cx
                    .background_executor()
                    .spawn(async move {
                        let mut out = vec![0; PAGE as usize];
                        for (start, len) in parts {
                            if let Ok(bytes) = worker.read_bytes(start, len) {
                                let at = (start - page) as usize;
                                out[at..at + bytes.len()].copy_from_slice(&bytes);
                            }
                        }
                        out
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.session == session {
                        this.hex.pages.insert(page, Some(Rc::new(bytes)));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn byte(&self, address: Address) -> Option<u8> {
        let page = self.hex.pages.get(&(address / PAGE * PAGE))?.as_ref()?;
        page.get((address % PAGE) as usize).copied()
    }

    fn render_hex_row(
        &self,
        n: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let project = self.project.as_ref()?;
        let height = px(self.row_height());
        let (start, bytes) = match row(project, n)? {
            Row::Bytes(start, bytes) => (start, bytes),
            Row::Title(section) => {
                let flag = |on, c| if on { c } else { '-' };
                let mut line = Line::default();
                line.push(&section.name, theme::text_primary());
                line.bold();
                line.push(
                    &format!(
                        "  {}{}{}  {}",
                        flag(section.is_readable, 'r'),
                        flag(section.is_writable, 'w'),
                        flag(section.is_executable, 'x'),
                        crate::recents::file_size(section.size),
                    ),
                    theme::text_muted(),
                );
                let row = line.row(("section", n), cx, |_, _, _, _, _| {});
                return Some(
                    row.h(height)
                        .border_t_1()
                        .border_color(theme::border_subtle()),
                );
            }
        };
        let mut line = Line::default();
        line.push(&format!("{start:x}  "), theme::addr_color());
        let color = |byte: u8| match byte {
            0 => theme::bytes_color(),
            0x20..=0x7e => theme::c_string(),
            0xff => theme::mnem_ctrl(),
            _ => theme::operand_color(),
        };
        for at in start..start + 16 {
            let background = (at == self.address).then(theme::selection);
            match self.byte(at).filter(|_| bytes.contains(&at)) {
                Some(byte) => line.push_marked(&format!("{byte:02x}"), color(byte), background),
                None => line.push("  ", theme::text_muted()),
            }
            line.push(if at % 16 == 7 { "  " } else { " " }, theme::text_muted());
        }
        line.push(" ", theme::text_muted());
        for at in bytes.clone() {
            let background = (at == self.address).then(theme::selection);
            let byte = self.byte(at).unwrap_or(0);
            let c = if (0x20..=0x7e).contains(&byte) {
                byte as char
            } else {
                '·'
            };
            line.push_marked(&c.to_string(), color(byte), background);
        }
        if let Some((name, _)) = bytes.clone().find_map(|at| project.name(at)) {
            line.push(&format!("   {name}"), theme::text_muted());
        }
        let row = line.row(("hex", n), cx, move |this, piece, event, _, cx| {
            this.pane = Pane::Main;
            this.selection = None;
            let offset = match piece {
                Some(p @ 1..=32) => (p as u64 - 1) / 2,
                Some(p @ 34..=49) => p as u64 - 34,
                _ => 0,
            };
            this.address = (start + offset).min(bytes.end - 1);
            this.pressed(event, cx);
        });
        Some(row.h(height).px_1())
    }
}
