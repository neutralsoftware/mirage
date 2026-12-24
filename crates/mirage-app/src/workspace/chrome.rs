//! The title bar, the tabs, the status bar and what floats above everything.

use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use super::debug::State;
use super::text::key_cap;
use super::{Divider, Pane, Side, View, Workspace, menubar, titlebar};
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
        // Both sides are equally wide, so that the search is in the middle.
        let left = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .pl(titlebar::leading_inset(window))
            .when_some(project, |el, project| {
                el.child(
                    div()
                        .id("home")
                        .occlude()
                        .flex()
                        .flex_shrink()
                        .min_w_0()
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
                                .min_w_0()
                                .max_w(px(260.))
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(project.file_name()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.run(Command::Projects, cx))),
                )
                .when(menubar::is_native(), |el| {
                    el.child(self.render_view_name(cx))
                })
                .child(self.nav_button("back", "←", Command::Back, cx))
                .child(self.nav_button("forward", "→", Command::Forward, cx))
            });
        let search = div()
            .id("search")
            .occlude()
            .flex()
            .flex_shrink()
            .min_w(px(120.))
            .items_center()
            .justify_between()
            .w(match window.viewport_size().width < px(1040.) {
                true => px(210.),
                false => px(320.),
            })
            .h(px(27.))
            .pl_3()
            .pr_1p5()
            .rounded_md()
            .bg(theme::bg_field())
            .border_1()
            .border_color(theme::border_subtle())
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::text_muted())
            .hover(|s| s.border_color(theme::border_accent()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("Search functions, strings, commands"),
            )
            .child(key_cap(Command::Palette.keys()))
            .on_click(cx.listener(|this, _, _, cx| this.run(Command::Palette, cx)));
        titlebar::draggable(div().id("titlebar"))
            .relative()
            .h(px(titlebar::HEIGHT))
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .bg(if project.is_some() {
                theme::bg_titlebar()
            } else {
                theme::bg_app()
            })
            .when(menubar::is_native() && project.is_some(), |el| {
                el.border_b_1().border_color(theme::border_subtle())
            })
            .child(left)
            .when(project.is_some(), |el| el.child(search))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when(!menubar::is_native(), |el| {
                        el.children(self.render_actions(cx))
                            .when(cfg!(target_os = "macos"), |el| el.pr_2())
                    })
                    .children(titlebar::window_controls(window, cx)),
            )
    }

    /// What the menu bar holds on macOS.
    fn render_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if self.project.is_some() {
            let debug = match self.debug.state {
                State::Off => "Debug",
                State::Running => "Running",
                State::Stopped => "Stopped",
            };
            let ask = match self.chat.is_busy() {
                true => "Thinking…",
                false => "Ask AI",
            };
            let proposals = match self.proposals() {
                0 => "Proposals".to_string(),
                n => format!("Proposals {n}"),
            };
            buttons = vec![
                ("debug", debug.into(), Side::Debug, Command::DebugPanel),
                ("ask", ask.into(), Side::Chat, Command::Ask),
                (
                    "proposals",
                    proposals.into(),
                    Side::Proposals,
                    Command::Proposals,
                ),
            ];
        }
        let mut out: Vec<AnyElement> = buttons
            .into_iter()
            .map(|(id, label, side, command)| {
                self.title_button(id, label, self.side == side, command, cx)
            })
            .collect();
        out.push(self.title_button("settings", "Settings".into(), false, Command::Settings, cx));
        out
    }

    /// The open view, which gives a list of all of them.
    fn render_view_name(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("view-name")
            .occlude()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(26.))
            .px_2()
            .rounded_md()
            .cursor_pointer()
            .text_color(theme::text_secondary())
            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
            .child(
                div()
                    .font_family(theme::FONT_MONO)
                    .text_color(theme::text_muted())
                    .child("/"),
            )
            .child(Command::Show(self.view).entry().title)
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                let views = View::ALL.map(Command::Show);
                this.open_menu(event.position(), views.to_vec());
                cx.notify();
            }))
    }

    pub(super) fn proposals(&self) -> usize {
        self.project
            .as_ref()
            .map_or(0, |p| p.program.edits.proposals.len())
    }

    /// What goes on or waits, for the status bar.
    fn render_activity(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut add = |id: &'static str, text: String, command: Command| {
            out.push(
                div()
                    .id(id)
                    .flex_none()
                    .cursor_pointer()
                    .text_color(theme::text_secondary())
                    .hover(|s| s.text_color(theme::text_primary()))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
                    .into_any_element(),
            )
        };
        match self.debug.state {
            State::Off => {}
            State::Running => add("running", "[running]".into(), Command::DebugPanel),
            State::Stopped => add("stopped", "[stopped]".into(), Command::DebugPanel),
        }
        if self.chat.is_busy() {
            add(
                "thinking",
                format!("[{} thinking]", art::spinner()),
                Command::Ask,
            );
        }
        match self.proposals() {
            0 => {}
            1 => add("waiting", "[1 proposal]".into(), Command::Proposals),
            n => add("waiting", format!("[{n} proposals]"), Command::Proposals),
        }
        out
    }

    fn title_button(
        &self,
        id: &'static str,
        label: SharedString,
        active: bool,
        command: Command,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.run(command, cx)))
            .into_any_element()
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
            View::Find => self.render_find(cx),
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
            .when(menubar::is_native(), |el| {
                el.children(self.render_activity(cx))
            })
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
