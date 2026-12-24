//! The bytes of every section. While a program is debugged, its memory.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Context, ScrollStrategy, UniformListScrollHandle, prelude::*, px, uniform_list};
use mirage_core::{Address, SectionInfo};

use super::text::Line;
use super::{Pane, Workspace};
use crate::project::Project;
use crate::theme;

const PAGE: u64 = 4096;
const CACHED: usize = 512;

#[derive(Default)]
pub struct Hex {
    pages: HashMap<Address, Page>,
    /// Memory of a running program that is not in the file, such as its stack.
    extra: Vec<SectionInfo>,
    scroll: UniformListScrollHandle,
}

#[derive(Default)]
struct Page {
    /// `None` while the page is being read for the first time.
    bytes: Option<Rc<Vec<u8>>>,
    /// The bytes before the program ran on.
    before: Option<Rc<Vec<u8>>>,
    is_stale: bool,
}

/// Each section takes one row for its name and one for every 16 bytes.
fn section_rows(size: u64) -> usize {
    1 + size.div_ceil(16) as usize
}

enum Row<'a> {
    Title(&'a SectionInfo),
    /// Address of the row, and the part of it inside the section.
    Bytes(Address, std::ops::Range<Address>),
}

fn row<'a>(sections: impl Iterator<Item = &'a SectionInfo>, mut n: usize) -> Option<Row<'a>> {
    for section in sections {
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
    fn sections<'a>(&'a self, project: &'a Project) -> impl Iterator<Item = &'a SectionInfo> {
        project.program.info.sections.iter().chain(&self.extra)
    }

    pub fn has(&self, address: Address, project: &Project) -> bool {
        self.sections(project)
            .any(|s| address >= s.address && address - s.address < s.size)
    }

    pub fn reveal(&self, address: Address, project: &Project) {
        let mut row = 0;
        for section in self.sections(project) {
            if address >= section.address && address - section.address < section.size {
                row += 1 + ((address - section.address) / 16) as usize;
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                return;
            }
            row += section_rows(section.size);
        }
    }

    /// Adds some memory behind the sections: its name, where it starts and its size.
    pub fn visit(&mut self, (name, address, size): (&str, Address, u64)) {
        self.extra
            .retain(|s| s.name != name || s.address == address);
        if self.extra.iter().all(|s| s.address != address) {
            self.extra.push(SectionInfo {
                name: name.into(),
                address,
                size,
                is_readable: true,
                is_writable: true,
                is_executable: false,
            });
        }
    }

    /// The program ran, so its memory may have changed.
    pub fn refresh(&mut self) {
        self.pages.retain(|_, page| page.bytes.is_some());
        for page in self.pages.values_mut() {
            page.is_stale = true;
        }
    }

    /// The program is gone. What is left are the bytes of the file.
    pub fn forget(&mut self) {
        self.extra.clear();
        self.pages.clear();
    }
}

impl Workspace {
    pub(super) fn render_hex(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = self.project.iter().flat_map(|p| self.hex.sections(p));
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
            .filter_map(|n| match row(self.hex.sections(project), n)? {
                Row::Bytes(_, bytes) => Some([bytes.start / PAGE, (bytes.end - 1) / PAGE]),
                Row::Title(_) => None,
            })
            .flatten()
            .map(|page| page * PAGE)
            .filter(|page| self.hex.pages.get(page).is_none_or(|page| page.is_stale))
            .collect();
        wanted.dedup();
        if self.hex.pages.len() + wanted.len() > CACHED {
            self.hex.pages.retain(|_, page| page.bytes.is_none());
        }
        for page in wanted {
            self.hex.pages.entry(page).or_default().is_stale = false;
            // Sections do not start on page boundaries, so read what is mapped piece by piece.
            let parts: Vec<(Address, usize)> = self
                .hex
                .sections(project)
                .filter_map(|s| {
                    let start = s.address.max(page);
                    let end = (s.address + s.size).min(page + PAGE);
                    (start < end).then(|| (start, (end - start) as usize))
                })
                .collect();
            let (worker, session) = (self.worker.clone(), self.session);
            let memory = self.debug.reader();
            cx.spawn(async move |this, cx| {
                let bytes = cx
                    .background_executor()
                    .spawn(async move {
                        let mut out = vec![0; PAGE as usize];
                        for (start, len) in parts {
                            let bytes = match &memory {
                                Some(memory) => memory.read(start, len),
                                None => worker.read_bytes(start, len),
                            };
                            if let Ok(bytes) = bytes {
                                let at = (start - page) as usize;
                                out[at..at + bytes.len()].copy_from_slice(&bytes);
                            }
                        }
                        out
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.session == session {
                        let page = this.hex.pages.entry(page).or_default();
                        page.before = page.bytes.replace(Rc::new(bytes));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn byte(&self, address: Address) -> Option<u8> {
        let page = self.hex.pages.get(&(address / PAGE * PAGE))?;
        let bytes = page.bytes.as_ref()?;
        bytes.get((address % PAGE) as usize).copied()
    }

    /// Whether the running program has just changed a byte.
    fn has_changed(&self, address: Address) -> bool {
        let page = self.hex.pages.get(&(address / PAGE * PAGE));
        let before = page.and_then(|page| page.before.as_ref());
        let before = before.and_then(|bytes| bytes.get((address % PAGE) as usize));
        before.is_some_and(|before| self.byte(address) != Some(*before))
    }

    fn render_hex_row(
        &self,
        n: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let project = self.project.as_ref()?;
        let height = px(self.row_height());
        let (start, bytes) = match row(self.hex.sections(project), n)? {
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
        let patches = &project.program.edits.annotations;
        let is_patched = self.debug.reader().is_none() && patches.is_patched(bytes.clone());
        let color = |at: Address, byte: u8| match byte {
            _ if is_patched && patches.is_patched(at..at + 1) => theme::breakpoint(),
            _ if self.has_changed(at) => theme::warn_fg(),
            0 => theme::bytes_color(),
            0x20..=0x7e => theme::c_string(),
            0xff => theme::mnem_ctrl(),
            _ => theme::operand_color(),
        };
        for at in start..start + 16 {
            let background = (at == self.address).then(theme::selection);
            match self.byte(at).filter(|_| bytes.contains(&at)) {
                Some(byte) => line.push_marked(&format!("{byte:02x}"), color(at, byte), background),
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
            line.push_marked(&c.to_string(), color(at, byte), background);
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
