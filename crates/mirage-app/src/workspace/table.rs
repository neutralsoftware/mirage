//! Strings, imports, exports, data, types and bookmarks: lists that can be filtered and sorted.

use std::cmp::Ordering;
use std::collections::HashMap;

use gpui::{
    Context, MouseButton, ScrollStrategy, SharedString, UniformListScrollHandle, div, prelude::*,
    px, uniform_list,
};
use mirage_core::{Address, TextEncoding};

use super::dialog::Prompt;
use super::text::key_cap;
use super::{Pane, View, Workspace};
use crate::command::Command;
use crate::input::Input;
use crate::project::{Project, quoted};
use crate::theme;

/// A title and a width in pixels. Columns without a width share what is left.
type Column = (&'static str, f32);

fn columns(view: View) -> &'static [Column] {
    match view {
        View::Strings => &[
            ("Address", 120.),
            ("Text", 0.),
            ("Length", 70.),
            ("Encoding", 80.),
            ("Used", 60.),
        ],
        View::Imports => &[
            ("Address", 120.),
            ("Name", 230.),
            ("Library", 170.),
            ("Used", 60.),
            ("Signature", 0.),
        ],
        View::Exports => &[("Address", 120.), ("Name", 0.), ("Section", 140.)],
        View::Data => &[
            ("Address", 120.),
            ("Name", 0.),
            ("Type", 200.),
            ("Size", 80.),
            ("Section", 110.),
            ("Used", 60.),
        ],
        View::Types => &[("Name", 0.), ("Kind", 90.), ("Size", 80.), ("Members", 80.)],
        _ => &[("Address", 120.), ("Place", 300.), ("Note", 0.)],
    }
}

pub struct Entry {
    cells: Vec<SharedString>,
    pub address: Address,
}

#[derive(Default)]
pub struct Table {
    entries: Vec<Entry>,
    pub visible: Vec<usize>,
    pub filter: Input,
    pub selected: usize,
    /// Column, and whether the largest comes first.
    sort: Option<(usize, bool)>,
    stale: bool,
    scroll: UniformListScrollHandle,
}

impl Table {
    pub fn update(&mut self) {
        let query = self.filter.text().to_lowercase();
        let has = |cell: &SharedString| cell.to_lowercase().contains(&query);
        self.visible = (0..self.entries.len())
            .filter(|&n| query.is_empty() || self.entries[n].cells.iter().any(has))
            .collect();
        if let Some((column, down)) = self.sort {
            self.visible.sort_by(|&a, &b| {
                let order = compare(
                    &self.entries[a].cells[column],
                    &self.entries[b].cells[column],
                );
                if down { order.reverse() } else { order }
            });
        }
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
    }

    pub fn entry(&self) -> Option<&Entry> {
        self.entries.get(*self.visible.get(self.selected)?)
    }
}

fn compare(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => (a.len().min(1), a.to_lowercase()).cmp(&(b.len().min(1), b.to_lowercase())),
    }
}

#[derive(Default)]
pub struct Tables(HashMap<View, Table>);

impl Tables {
    /// Keeps filters and selections, but builds the entries again when they are next needed.
    pub fn forget(&mut self) {
        for table in self.0.values_mut() {
            table.stale = true;
        }
    }

    pub fn get(&mut self, view: View, project: Option<&Project>) -> &mut Table {
        let table = self.0.entry(view).or_insert_with(|| Table {
            stale: true,
            ..Table::default()
        });
        if table.stale
            && let Some(project) = project
        {
            table.stale = false;
            table.entries = entries(view, project);
            table.update();
        }
        table
    }

    fn peek(&self, view: View) -> Option<&Table> {
        self.0.get(&view)
    }
}

fn entries(view: View, project: &Project) -> Vec<Entry> {
    let program = &project.program;
    let hex = |address: Address| SharedString::from(format!("{address:#x}"));
    let used = |address: Address| SharedString::from(program.xrefs.to(address).len().to_string());
    let section = |address: Address| -> SharedString {
        project
            .section(address)
            .map(|s| s.name.clone())
            .unwrap_or_default()
            .into()
    };
    match view {
        View::Strings => program
            .strings
            .iter()
            .map(|s| Entry {
                address: s.address,
                cells: vec![
                    hex(s.address),
                    quoted(&s.text, 400).into(),
                    s.text.chars().count().to_string().into(),
                    match s.encoding {
                        TextEncoding::Utf8 => "UTF-8".into(),
                        TextEncoding::Utf16 => "UTF-16".into(),
                    },
                    used(s.address),
                ],
            })
            .collect(),
        View::Imports => program
            .imports
            .iter()
            .map(|import| {
                let address = import.thunk.or(import.slot).unwrap_or(0);
                Entry {
                    address,
                    cells: vec![
                        hex(address),
                        import.name.clone().into(),
                        import.library.clone().unwrap_or_default().into(),
                        project.references(address).len().to_string().into(),
                        import.signature.clone().unwrap_or_default().into(),
                    ],
                }
            })
            .collect(),
        View::Exports => program
            .exports
            .iter()
            .map(|e| Entry {
                address: e.address,
                cells: vec![hex(e.address), e.name.clone().into(), section(e.address)],
            })
            .collect(),
        View::Data => program
            .data
            .iter()
            .map(|d| Entry {
                address: d.address,
                cells: vec![
                    hex(d.address),
                    project
                        .name(d.address)
                        .map_or_else(|| d.name.clone(), |(name, _)| name)
                        .into(),
                    d.ty.clone().unwrap_or_default().into(),
                    d.size.to_string().into(),
                    section(d.address),
                    used(d.address),
                ],
            })
            .collect(),
        View::Types => program
            .types
            .types
            .iter()
            .map(|(name, def)| {
                let size = program
                    .types
                    .layout(
                        &mirage_core::CType::named(name.as_str()),
                        project.data_model(),
                    )
                    .map(|(size, _)| size.to_string());
                let members = match &def.kind {
                    mirage_core::TypeKind::Struct { fields, .. }
                    | mirage_core::TypeKind::Union { fields, .. } => Some(fields.len()),
                    mirage_core::TypeKind::Enum { variants, .. } => Some(variants.len()),
                    _ => None,
                };
                Entry {
                    address: 0,
                    cells: vec![
                        name.clone().into(),
                        def.keyword().into(),
                        size.unwrap_or_default().into(),
                        members.map(|n| n.to_string()).unwrap_or_default().into(),
                    ],
                }
            })
            .collect(),
        _ => program
            .edits
            .annotations
            .bookmarks
            .iter()
            .map(|(&address, note)| Entry {
                address,
                cells: vec![
                    hex(address),
                    project.label(address).into(),
                    note.clone().into(),
                ],
            })
            .collect(),
    }
}

impl Workspace {
    /// The C definition of the type selected in the Types view.
    pub(super) fn selected_type(&self) -> Option<String> {
        let table = self
            .tables
            .peek(View::Types)
            .filter(|_| self.view == View::Types)?;
        let name = table.entry()?.cells.first()?;
        Some(
            self.project
                .as_ref()?
                .program
                .types
                .types
                .get(name.as_ref())?
                .definition(),
        )
    }

    pub(super) fn select_row(&mut self, row: usize, _: &mut Context<Self>) {
        let is_type = self.view == View::Types;
        let table = self.table();
        table.selected = row;
        table.scroll.scroll_to_item(row, ScrollStrategy::Center);
        let address = table.entry().map(|entry| entry.address);
        self.selection = None;
        if let Some(address) = address.filter(|_| !is_type) {
            self.address = address;
        }
    }

    /// Goes where the selected row is used, or to the row itself.
    pub(super) fn follow_row(&mut self, cx: &mut Context<Self>) {
        let view = self.view;
        if view == View::Types {
            if let Some(definition) = self.selected_type() {
                let line = definition.split_whitespace().collect::<Vec<_>>().join(" ");
                self.ask_for(Prompt::Declare, line);
            }
            return;
        }
        let Some(address) = self.table().entry().map(|entry| entry.address) else {
            return;
        };
        if matches!(view, View::Exports | View::Bookmarks) {
            return self.go_to(address, cx);
        }
        let references = self
            .project
            .as_ref()
            .map(|p| p.references(address))
            .unwrap_or_default();
        match references.as_slice() {
            [] => self.go_to(address, cx),
            [only] => self.go_to(only.from, cx),
            _ => self.show_references(address),
        }
    }

    pub(super) fn render_table(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view;
        let filtering = self.pane == Pane::TableFilter;
        let table = self.table();
        let (count, total, sort) = (table.visible.len(), table.entries.len(), table.sort);
        let (scroll, filter) = (table.scroll.clone(), table.filter.clone());
        let columns = columns(view);
        let title = Command::Show(view).entry().title.to_lowercase();
        let hint = match (view, total) {
            (View::Bookmarks, 0) => format!(
                "Press {} on anything to keep it here",
                Command::Bookmark.keys()
            ),
            (View::Types, 0) => "Import a C header or declare a type to use it in the code".into(),
            (_, 0) => format!("This program has no {title}"),
            _ => "Nothing matches".into(),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::bg_panel())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .child(
                        div()
                            .id("table-filter")
                            .flex()
                            .flex_1()
                            .items_center()
                            .h(px(30.))
                            .pl_2p5()
                            .pr_1()
                            .rounded_md()
                            .bg(theme::bg_field())
                            .border_1()
                            .border_color(if filtering {
                                theme::text_muted()
                            } else {
                                theme::border_subtle()
                            })
                            .text_size(px(12.5))
                            .cursor_text()
                            .child(filter.render(format!("Filter {title}"), filtering))
                            .when(!filtering && filter.is_empty(), |el| el.child(key_cap("/")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pane = Pane::TableFilter;
                                cx.notify();
                            })),
                    )
                    .when(view == View::Types, |el| {
                        el.child(self.table_button("Declare", Command::Declare, cx))
                            .child(self.table_button("Import header", Command::ImportHeader, cx))
                    })
                    .child(
                        div()
                            .flex_none()
                            .px_1()
                            .text_size(px(11.5))
                            .text_color(theme::text_muted())
                            .child(if count == total {
                                total.to_string()
                            } else {
                                format!("{count} of {total}")
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(px(26.))
                    .px_3()
                    .items_center()
                    .border_b_1()
                    .border_color(theme::border_subtle())
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .children(columns.iter().enumerate().map(|(n, &(title, width))| {
                        let arrow = match sort {
                            Some((column, down)) if column == n => {
                                if down {
                                    " ↓"
                                } else {
                                    " ↑"
                                }
                            }
                            _ => "",
                        };
                        cell(width)
                            .id(title)
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme::text_primary()))
                            .child(format!("{title}{arrow}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let table = this.table();
                                table.sort = match table.sort {
                                    Some((column, false)) if column == n => Some((n, true)),
                                    Some((column, true)) if column == n => None,
                                    _ => Some((n, false)),
                                };
                                table.update();
                                cx.notify();
                            }))
                    })),
            )
            .when(count == 0, |el| {
                el.child(
                    div()
                        .p_8()
                        .text_center()
                        .text_color(theme::text_muted())
                        .child(hint),
                )
            })
            .child(
                uniform_list(
                    "table",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|row| this.render_entry(row, columns, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(scroll)
                .flex_1(),
            )
    }

    fn table_button(
        &self,
        label: &'static str,
        command: Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(label)
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .px_3()
            .rounded_md()
            .bg(theme::bg_elevated())
            .cursor_pointer()
            .text_size(px(12.))
            .hover(|s| s.bg(theme::bg_active_pill()))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
    }

    fn render_entry(
        &self,
        row: usize,
        columns: &'static [Column],
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let table = self.tables.peek(self.view)?;
        let entry = table.entries.get(*table.visible.get(row)?)?;
        let view = self.view;
        let main = columns
            .iter()
            .position(|&(title, _)| matches!(title, "Name" | "Text" | "Place"));
        let color = move |n: usize| match (view, n) {
            (View::Strings, 1) => theme::c_string(),
            (_, 0) if view != View::Types => theme::addr_color(),
            _ if Some(n) == main => theme::text_primary(),
            _ => theme::text_muted(),
        };
        Some(
            div()
                .id(("entry", row))
                .w_full()
                .flex()
                .items_center()
                .h(px(25.))
                .px_3()
                .cursor_pointer()
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .hover(|s| s.bg(theme::bg_hover()))
                .when(row == table.selected, |el| el.bg(theme::row_selected()))
                .children(entry.cells.iter().zip(columns).enumerate().map(
                    |(n, (text, &(_, width)))| {
                        cell(width).pr_3().text_color(color(n)).child(text.clone())
                    },
                ))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.pane = Pane::Main;
                    this.select_row(row, cx);
                    if event.click_count() == 2 {
                        this.follow_row(cx);
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        this.pane = Pane::Main;
                        this.select_row(row, cx);
                        this.open_menu(
                            event.position,
                            match this.view {
                                View::Types => vec![Command::Follow, Command::Declare],
                                View::Imports => vec![
                                    Command::Follow,
                                    Command::References,
                                    Command::OpenLibrary,
                                    Command::Comment,
                                    Command::CopyName,
                                    Command::CopyAddress,
                                ],
                                _ => vec![
                                    Command::Follow,
                                    Command::References,
                                    Command::Rename,
                                    Command::Comment,
                                    Command::Bookmark,
                                    Command::CopyName,
                                    Command::CopyAddress,
                                    Command::Show(View::Hex),
                                ],
                            },
                        );
                        cx.notify();
                    }),
                ),
        )
    }
}

fn cell(width: f32) -> gpui::Div {
    let cell = div().truncate();
    if width == 0. {
        cell.flex_1().min_w_0()
    } else {
        cell.flex_none().w(px(width))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_numbers_by_value() {
        assert_eq!(compare("9", "10"), Ordering::Less);
        assert_eq!(compare("b", "A"), Ordering::Greater);
        // Empty cells come first.
        assert_eq!(compare("", "a"), Ordering::Less);
    }

    #[test]
    fn every_table_has_one_stretching_column() {
        for view in View::ALL.into_iter().filter(|v| v.is_table()) {
            assert_eq!(
                columns(view).iter().filter(|c| c.1 == 0.).count(),
                1,
                "{view:?}"
            );
        }
    }
}
