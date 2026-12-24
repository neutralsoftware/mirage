//! The title bar, the tabs, the status bar and what floats above everything.

use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use super::debug::State;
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
            .gap_2()
            .pl(titlebar::leading_inset(window))
            .bg(if project.is_some() {
                theme::bg_titlebar()
            } else {
                theme::bg_app()
            })
            .when_some(project, |el, project| {
                let proposals = project.program.edits.proposals.len();
                el.child(
                    div()
                        .id("home")
                        .occlude()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl_1p5()
                        .pr_2()
                        .h(px(26.))
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::bg_hover()))
                        .child(art::mark(17.))
                        .child(
                            div()
                                .max_w(px(260.))
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(project.file_name()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.run(Command::Projects, cx))),
                )
                .child(self.nav_button("back", "←", Command::Back, cx))
                .child(self.nav_button("forward", "→", Command::Forward, cx))
                .child(div().flex_1())
                .child(
                    div()
                        .id("search")
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w(px(320.))
                        .h(px(27.))
                        .pl_3()
                        .pr_1p5()
                        .rounded_full()
                        .bg(theme::bg_field())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .hover(|s| s.border_color(theme::border_accent()))
                        .child("Search functions, strings, commands")
                        .child(key_cap(Command::Palette.keys()).rounded_full())
                        .on_click(cx.listener(|this, _, _, cx| this.run(Command::Palette, cx))),
                )
                .child(div().flex_1())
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
            })
            .when(project.is_none(), |el| el.child(div().flex_1()))
            .child(self.title_button("settings", "Settings", false, Command::Settings, cx))
            .when(cfg!(target_os = "macos"), |el| el.pr_2())
            .children(titlebar::window_controls(window, cx))
    }

    fn title_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        active: bool,
        command: Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .h(px(26.))
            .px_2p5()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::text_secondary())
            .when(active, |el| {
                el.bg(theme::bg_active_pill())
                    .text_color(theme::text_primary())
            })
            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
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
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded_md()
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
        div()
            .id("tabs")
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .h(px(34.))
            .px_2()
            .overflow_x_scroll()
            .bg(theme::bg_titlebar())
            .border_b_1()
            .border_color(theme::border_subtle())
            .children(View::ALL.into_iter().map(|view| {
                let active = view == self.view;
                let command = Command::Show(view);
                let count = count(view);
                div()
                    .id(("tab", view as usize))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .h(px(25.))
                    .px_2p5()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(theme::text_secondary())
                    .when(view == View::Strings, |el| el.ml_3())
                    .hover(|s| s.text_color(theme::text_primary()))
                    .when(active, |el| {
                        el.bg(theme::bg_active_pill())
                            .text_color(theme::text_primary())
                            .font_weight(FontWeight::MEDIUM)
                    })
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
            }))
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
            _ => self.render_table(cx).into_any_element(),
        };
        div()
            .id("body")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .overflow_hidden()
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
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(main),
            )
            .when(self.side != Side::Hidden, |el| {
                el.child(self.divider(Divider::Side))
                    .child(self.render_side(cx))
            })
    }

    pub(super) fn render_status(&self, _: &mut Context<Self>) -> impl IntoElement {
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
            .h(px(25.))
            .px_3()
            .bg(theme::bg_titlebar())
            .border_t_1()
            .border_color(theme::border_subtle())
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
            .child(part(self.settings.provider().name().into()))
            .into_any_element()
    }

    pub(super) fn render_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let limit = window.viewport_size();
        let height = menu.items.len() as f32 * 26. + 10.;
        let at = point(
            menu.at.x.min(limit.width - px(240.)),
            menu.at.y.min(limit.height - px(height)),
        );
        let list = div()
            .occlude()
            .w(px(230.))
            .p_1()
            .rounded_lg()
            .bg(theme::bg_panel())
            .border_1()
            .border_color(theme::border_accent())
            .shadow_lg()
            .children(menu.items.iter().enumerate().map(|(n, &command)| {
                div()
                    .id(("menu", n))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .px_2()
                    .rounded_md()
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
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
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
