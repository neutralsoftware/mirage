//! The title bar, the tabs, the status bar and what floats above everything.

use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use super::debug::State;
use super::glass::{self, GAP};
use super::text::key_cap;
use super::{Divider, Pane, Side, View, Workspace, titlebar};
use crate::art;
use crate::command::Command;
use crate::theme;

impl Workspace {
    pub(super) fn render_titlebar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let project = self.project.as_ref();
        titlebar::draggable(div().id("titlebar"))
            .relative()
            .h(px(titlebar::HEIGHT))
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .pl(titlebar::leading_inset(window))
            .when_some(project, |el, project| {
                let proposals = project.program.edits.proposals.len();
                el.child(
                    glass::pill()
                        .occlude()
                        .h(px(32.))
                        .pl_1()
                        .pr_1()
                        .gap_0p5()
                        .child(
                            div()
                                .id("home")
                                .flex()
                                .items_center()
                                .gap_2()
                                .pl_1p5()
                                .pr_2()
                                .h(px(24.))
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::bg_hover()))
                                .child(art::mark(17.))
                                .child(
                                    div()
                                        .max_w(px(220.))
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(project.file_name()),
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.run(Command::Projects, cx)),
                                ),
                        )
                        .child(glass::separator())
                        .child(self.nav_button("back", "←", Command::Back, cx))
                        .child(self.nav_button("forward", "→", Command::Forward, cx)),
                )
                .child(div().flex_1())
                .child(
                    glass::pill()
                        .id("search")
                        .occlude()
                        .justify_between()
                        .flex_shrink()
                        .min_w(px(120.))
                        .w(px(330.))
                        .h(px(32.))
                        .pl_3p5()
                        .pr_1p5()
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(theme::text_muted())
                        .hover(|s| s.border_color(theme::border_accent()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child("Search functions, strings, commands"),
                        )
                        .child(key_cap(Command::Palette.keys()).rounded_full())
                        .on_click(cx.listener(|this, _, _, cx| this.run(Command::Palette, cx))),
                )
                .child(div().flex_1())
                .child(
                    glass::pill()
                        .occlude()
                        .h(px(32.))
                        .px_1()
                        .gap_0p5()
                        .child(self.title_button(
                            "debug",
                            match self.debug.state {
                                State::Off => "Debug",
                                State::Running => "Running",
                                State::Stopped => "Stopped",
                            },
                            self.side == Side::Debug,
                            Command::DebugPanel,
                            cx,
                        ))
                        .child(self.title_button(
                            "ask",
                            if self.chat.is_busy() {
                                "Thinking…"
                            } else {
                                "Ask AI"
                            },
                            self.side == Side::Chat,
                            Command::Ask,
                            cx,
                        ))
                        .child(self.title_button(
                            "proposals",
                            match proposals {
                                0 => "Proposals".into(),
                                n => format!("Proposals {n}"),
                            },
                            self.side == Side::Proposals,
                            Command::Proposals,
                            cx,
                        ))
                        .child(glass::separator())
                        .child(self.title_button(
                            "settings",
                            "Settings",
                            false,
                            Command::Settings,
                            cx,
                        )),
                )
            })
            .when(project.is_none(), |el| {
                el.child(div().flex_1()).child(
                    glass::pill()
                        .occlude()
                        .h(px(32.))
                        .px_1()
                        .child(self.title_button(
                            "settings",
                            "Settings",
                            false,
                            Command::Settings,
                            cx,
                        )),
                )
            })
            .when(cfg!(target_os = "macos"), |el| el.pr(px(GAP)))
            .children(titlebar::window_controls(window, cx))
    }

    fn title_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        is_active: bool,
        command: Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        glass::choice(id, is_active)
            .child(label.into())
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
    }

    fn nav_button(
        &self,
        id: &'static str,
        arrow: &'static str,
        command: Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let enabled = self.can(command);
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded_full()
            .text_color(if enabled {
                theme::text_primary()
            } else {
                theme::border_accent()
            })
            .when(enabled, |el| {
                el.cursor_pointer().hover(|s| s.bg(theme::bg_hover()))
            })
            .child(arrow)
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
    }

    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(project) = &self.project else {
            return div().into_any_element();
        };
        let program = &project.program;
        let count = |view| match view {
            View::Strings => program.strings.len(),
            View::Imports => program.imports.len(),
            View::Exports => program.exports.len(),
            View::Data => program.data.len(),
            View::Types => program.types.types.len(),
            View::Bookmarks => program.edits.annotations.bookmarks.len(),
            _ => 0,
        };
        let tabs = View::ALL.into_iter().map(|view| {
            let is_active = view == self.view;
            let command = Command::Show(view);
            let count = count(view);
            glass::choice(("tab", view as usize), is_active)
                .child(command.entry().title)
                .when(count > 0, |el| {
                    el.child(
                        div()
                            .font_family(theme::FONT_MONO)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(px(10.5))
                            .text_color(theme::text_muted())
                            .child(count.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
        });
        div()
            .flex()
            .flex_none()
            .px(px(GAP))
            .child(
                glass::pill().flex_shrink().min_w_0().h(px(32.)).child(
                    div()
                        .id("tabs")
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .px_1()
                        .overflow_x_scroll()
                        .children(tabs),
                ),
            )
            .into_any_element()
    }

    pub(super) fn render_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let main = match self.view {
            View::Overview => self.render_overview(cx).into_any_element(),
            View::Code => self.render_code(window, cx).into_any_element(),
            View::Graph => self.render_graph(window, cx).into_any_element(),
            View::Calls => self.render_calls(cx).into_any_element(),
            View::Hex => self.render_hex(cx).into_any_element(),
            View::Find => self.render_find(cx),
            _ => self.render_table(cx).into_any_element(),
        };
        div()
            .id("body")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .px(px(GAP))
            .on_drag_move(
                cx.listener(|this, event: &gpui::DragMoveEvent<Divider>, _, cx| {
                    let divider = *event.drag(cx);
                    this.drag(divider, event.event.position.x, event.bounds);
                    cx.notify();
                }),
            )
            .when(self.show_sidebar, |el| {
                el.child(self.render_sidebar(cx))
                    .child(self.divider(Divider::Sidebar))
            })
            .child(glass::pane(main).flex_1())
            .when(self.side != Side::Hidden, |el| {
                el.child(self.divider(Divider::Side))
                    .child(self.render_side(cx))
            })
    }

    pub(super) fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(project) = &self.project else {
            return div().into_any_element();
        };
        let section = project
            .section(self.address)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let source = self
            .open
            .as_ref()
            .filter(|_| self.view.is_function())
            .and_then(|open| {
                let source = open.function.source.as_ref()?;
                let file = source
                    .file
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&source.file);
                Some(format!("{file}:{}", source.line))
            });
        let mode = match (self.settings.vim, self.pane) {
            (false, _) => String::new(),
            (true, _) if !self.prefix.is_empty() => format!("-- {} --", self.prefix),
            (true, Pane::FunctionFilter | Pane::TableFilter) => "-- FILTER --".into(),
            (true, _) => "-- NORMAL --".into(),
        };
        let busy = match (&self.exporting, &self.pending) {
            (Some((done, all)), _) => {
                let fraction = *done as f32 / (*all).max(1) as f32;
                Some(format!("Exporting {} {done}/{all}", art::bar(fraction, 12)))
            }
            (None, Some((_, since))) if since.elapsed().as_millis() > 250 => {
                let frame = since.elapsed().as_millis() as usize / 90;
                Some(format!("Decompiling {}", art::progress(frame, 10)))
            }
            _ if !self.settling.progress.is_done() => {
                let progress = self.settling.progress;
                let fraction = progress.done as f32 / progress.total.max(1) as f32;
                Some(format!("Learning types {}", art::bar(fraction, 12)))
            }
            _ => None,
        };
        let part = |text: String| {
            div()
                .flex_none()
                .when(!text.is_empty(), |el| el.child(text))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .h(px(26.))
            .px_5()
            .font_family(theme::FONT_MONO)
            .text_size(px(11.))
            .text_color(theme::text_muted())
            .child(part(format!("{:#x}", self.address)).text_color(theme::text_secondary()))
            .child(part(section))
            .children(source.map(part))
            .child(part(mode))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text_primary())
                    .children(
                        busy.or_else(|| self.band_note())
                            .or_else(|| self.status.as_ref().map(|(text, _)| text.clone())),
                    ),
            )
            .child(part(format!(
                "{} functions",
                project.program.functions.len()
            )))
            .child(part(format!("{} edits", project.program.edits.log_len)))
            .child(
                part(match self.model_label().as_str() {
                    "Default" => self.settings.provider().name().into(),
                    model => model.into(),
                })
                .id("status-model")
                .cursor_pointer()
                .hover(|s| s.text_color(theme::text_primary()))
                .on_click(cx.listener(|this, _, _, cx| this.run(Command::PickModel, cx))),
            )
            .into_any_element()
    }

    pub(super) fn render_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let limit = window.viewport_size();
        let height = menu.items.len() as f32 * 26. + 22.;
        let at = point(
            menu.at.x.min(limit.width - px(244.)),
            menu.at.y.min(limit.height - px(height)),
        );
        let items = menu.items.iter().enumerate().map(|(n, &command)| {
            div()
                .id(("menu", n))
                .flex()
                .items_center()
                .justify_between()
                .h(px(26.))
                .px_2p5()
                .rounded(px(12.))
                .cursor_pointer()
                .text_size(px(12.5))
                .hover(|s| s.bg(theme::bg_active_pill()))
                .child(command.entry().title)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(command.keys()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
        });
        let list = glass::sheet("menu", 236., div().p_1().children(items)).on_mouse_down_out(
            cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }),
        );
        Some(
            deferred(anchored().position(at).child(list))
                .with_priority(1)
                .into_any_element(),
        )
    }

    pub(super) fn render_opening(&self) -> Option<AnyElement> {
        let opening = self.opening.as_ref()?;
        let frame = opening.started.elapsed().as_millis() as usize / 90;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::bg_app())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(art::mark(56.))
                .child(div().mt_2().child(format!("Reading {}", opening.name)))
                .child(
                    div()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(12.))
                        .text_color(theme::text_secondary())
                        .child(art::progress(frame, 32)),
                )
                .into_any_element(),
        )
    }
}
