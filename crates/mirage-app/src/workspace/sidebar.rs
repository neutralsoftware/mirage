//! The list of functions.

use gpui::{
    Context, FontWeight, MouseButton, ScrollStrategy, SharedString, UniformListScrollHandle, div,
    prelude::*, px, uniform_list,
};
use mirage_core::{Address, FunctionInfo, FunctionOrigin};

use super::glass;
use super::text::{key_cap, shorten};
use super::{Pane, Workspace};
use crate::command::Command;
use crate::input::Input;
use crate::project::Project;
use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kinds {
    #[default]
    All,
    Named,
    Unnamed,
    Imported,
}

#[derive(Default)]
pub struct Sidebar {
    pub filter: Input,
    kinds: Kinds,
    /// Indices into the program's functions.
    visible: Vec<usize>,
    scroll: UniformListScrollHandle,
}

impl Sidebar {
    pub fn update(&mut self, project: &Project) {
        let query = self.filter.text().to_lowercase();
        let functions = &project.program.functions;
        let wanted = |f: &FunctionInfo, name: &str| match self.kinds {
            Kinds::All => true,
            Kinds::Named => {
                f.origin != FunctionOrigin::ImportStub && !mirage_core::is_auto_name(name)
            }
            Kinds::Unnamed => mirage_core::is_auto_name(name),
            Kinds::Imported => f.origin == FunctionOrigin::ImportStub,
        };
        let mut found: Vec<(u8, usize)> = functions
            .iter()
            .enumerate()
            .filter_map(|(n, f)| {
                let renamed = project.program.edits.annotations.renames.get(&f.address);
                let name = renamed.unwrap_or(&f.name);
                if !wanted(f, name) {
                    return None;
                }
                if query.is_empty() {
                    return Some((0, n));
                }
                let name = name.to_lowercase();
                let rank = match name.find(&query) {
                    Some(0) if name.len() == query.len() => 0,
                    Some(0) => 1,
                    Some(_) => 2,
                    None if format!("{:#x}", f.address).contains(&query) => 3,
                    None if f
                        .hint
                        .as_ref()
                        .is_some_and(|h| h.to_lowercase().contains(&query)) =>
                    {
                        4
                    }
                    None => return None,
                };
                Some((rank, n))
            })
            .collect();
        found.sort_unstable();
        self.visible = found.into_iter().map(|(_, n)| n).collect();
    }

    fn position(&self, address: Address, project: &Project) -> Option<usize> {
        self.visible
            .iter()
            .position(|&n| project.program.functions[n].address == address)
    }

    pub fn reveal(&self, address: Address, project: Option<&Project>) {
        if let Some(at) = project.and_then(|project| self.position(address, project)) {
            self.scroll.scroll_to_item(at, ScrollStrategy::Center);
        }
    }

    /// The function some rows away from `current`, or the first one.
    pub fn neighbor(
        &self,
        current: Option<Address>,
        by: isize,
        project: &Project,
    ) -> Option<Address> {
        let at = match current.and_then(|address| self.position(address, project)) {
            Some(at) => at
                .saturating_add_signed(by)
                .min(self.visible.len().saturating_sub(1)),
            None => 0,
        };
        self.visible
            .get(at)
            .map(|&n| project.program.functions[n].address)
    }
}

/// Where a name comes from, in one letter.
fn badge(function: &FunctionInfo, is_renamed: bool) -> (&'static str, gpui::Rgba) {
    match function.origin {
        _ if is_renamed => ("●", theme::text_primary()),
        FunctionOrigin::DebugInfo => ("D", theme::c_type()),
        FunctionOrigin::ImportStub => ("I", theme::c_keyword()),
        FunctionOrigin::ExportTable => ("E", theme::c_global()),
        FunctionOrigin::Library => ("L", theme::mnem_stack()),
        FunctionOrigin::SymbolTable | FunctionOrigin::DynamicSymbol => ("S", theme::c_param()),
        _ if !function.is_auto_named() => ("F", theme::c_string()),
        _ => ("·", theme::text_muted()),
    }
}

impl Workspace {
    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filtering = self.pane == Pane::FunctionFilter;
        let count = self.sidebar.visible.len();
        let content = div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                glass::field(filtering)
                    .id("function-filter")
                    .flex_none()
                    .h(px(30.))
                    .m_2()
                    .mb_1p5()
                    .pl_3()
                    .pr_1p5()
                    .text_size(px(12.5))
                    .cursor_text()
                    .child(
                        self.sidebar
                            .filter
                            .render(format!("Filter {count} functions"), filtering),
                    )
                    .when(!filtering && self.sidebar.filter.is_empty(), |el| {
                        el.child(key_cap("/").rounded_full())
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pane = Pane::FunctionFilter;
                        cx.notify();
                    })),
            )
            .child(
                div().flex().flex_none().gap_0p5().px_2().pb_1p5().children(
                    [
                        (Kinds::All, "All"),
                        (Kinds::Named, "Named"),
                        (Kinds::Unnamed, "Unnamed"),
                        (Kinds::Imported, "Imported"),
                    ]
                    .map(|(kinds, label)| {
                        let active = self.sidebar.kinds == kinds;
                        glass::choice(label, active)
                            .h(px(21.))
                            .px_2()
                            .text_size(px(11.5))
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sidebar.kinds = kinds;
                                if let Some(project) = &this.project {
                                    this.sidebar.update(project);
                                }
                                cx.notify();
                            }))
                    }),
                ),
            )
            .when(count == 0, |el| {
                el.child(
                    div()
                        .p_4()
                        .text_center()
                        .text_color(theme::text_muted())
                        .child("No functions match"),
                )
            })
            .child(
                uniform_list(
                    "functions",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        let current = this.shown_function();
                        let current = current.zip(this.project.as_ref());
                        let at = current.and_then(|(at, p)| this.sidebar.position(at, p));
                        range
                            .filter_map(|row| this.render_function(row, at, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(self.sidebar.scroll.clone())
                .flex_1()
                .pr_1p5()
                .pb_2(),
            );
        glass::pane(content).flex_none().w(px(self.sidebar_width))
    }

    /// The function on screen, or the one that is about to be.
    fn shown_function(&self) -> Option<Address> {
        let pending = self.pending.map(|(address, _)| address);
        pending.or(self.open.as_ref().map(|open| open.function.address))
    }

    fn render_function(
        &self,
        row: usize,
        current: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let project = self.project.as_ref()?;
        let function = project
            .program
            .functions
            .get(*self.sidebar.visible.get(row)?)?;
        let address = function.address;
        let name = project.function_name(function);
        let is_renamed = name != function.name;
        let selected = current == Some(row);
        let focused = matches!(self.pane, Pane::Functions | Pane::FunctionFilter);
        let (letter, color) = badge(function, is_renamed);
        let is_import = function.origin == FunctionOrigin::ImportStub;
        let distance = current.map(|at| at.abs_diff(row));
        // What fits next to the letter in this font size.
        let room = ((self.sidebar_width - 76.) / 6.9) as usize;
        let unnamed = mirage_core::is_auto_name(&name);
        let name = shorten(&crate::project::short_name(&name), room);
        let detail = match &function.hint {
            Some(hint) if unnamed => hint.clone(),
            _ => String::new(),
        };
        Some(
            div()
                .id(("function", row))
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .h(px(24.))
                .cursor_pointer()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.5))
                .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                .child(glass::ticks(distance, !unnamed && !is_import, 24.))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .h(px(23.))
                        .px_2()
                        .rounded_full()
                        .hover(|s| s.bg(theme::bg_hover()))
                        .when(selected, |el| {
                            el.bg(if focused {
                                theme::bg_active_pill()
                            } else {
                                theme::bg_elevated()
                            })
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .map(|el| match detail.is_empty() {
                                    true => el.flex_1(),
                                    false => el.flex_none(),
                                })
                                .text_color(match function.origin {
                                    _ if selected => theme::text_primary(),
                                    FunctionOrigin::ImportStub => theme::text_muted(),
                                    _ if unnamed => theme::text_secondary(),
                                    _ => theme::text_primary(),
                                })
                                .child(SharedString::from(name)),
                        )
                        .when(!detail.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(theme::text_muted())
                                    .child(detail),
                            )
                        })
                        .when(project.is_bookmarked(address), |el| {
                            el.child(div().flex_none().text_color(theme::here()).child("▲"))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(10.))
                                .text_center()
                                .text_size(px(10.))
                                .text_color(color)
                                .child(letter),
                        ),
                )
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.remember();
                    this.pane = Pane::Functions;
                    if !this.view.is_function() {
                        this.view = super::View::Code;
                    }
                    this.show_function(address, address, cx);
                    if event.click_count() == 2 {
                        this.run(Command::Rename, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        this.pane = Pane::Functions;
                        this.show_function(address, address, cx);
                        this.open_menu(
                            event.position,
                            vec![
                                Command::Rename,
                                Command::Retype,
                                Command::Comment,
                                Command::References,
                                Command::Bookmark,
                                Command::Ask,
                                Command::CopyName,
                                Command::CopyAddress,
                            ],
                        );
                        cx.notify();
                    }),
                ),
        )
    }
}
