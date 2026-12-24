//! Looks for many things in the whole program at once.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, KeyDownEvent, ScrollStrategy, StyledText,
    UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use mirage_core::search::{Found, Hit, How, Query, Scope, Searcher};

use super::text::key_cap;
use super::{Pane, View, Workspace, glass};
use crate::art;
use crate::command::Command;
use crate::input::Input;
use crate::theme;

/// What is on one line of the results.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    /// The first hit of a group and how many there are.
    Group(usize, usize),
    Hit(usize),
}

pub struct Find {
    pub input: Input,
    scopes: Vec<Scope>,
    how: How,
    is_case_sensitive: bool,
    /// What the results are about.
    terms: Vec<String>,
    found: Found,
    /// Only what this term was found in.
    only: Option<usize>,
    rows: Vec<Row>,
    selected: usize,
    problem: Option<String>,
    /// Functions read so far, out of how many. Before that, the types have to be known.
    progress: Option<(usize, usize)>,
    /// Counts searches, so that an old one stops when the next one begins.
    run: u64,
    scroll: UniformListScrollHandle,
}

impl Default for Find {
    fn default() -> Self {
        Self {
            input: Input::lines(),
            scopes: vec![Scope::Names, Scope::Strings, Scope::Comments, Scope::Code],
            how: How::default(),
            is_case_sensitive: false,
            terms: Vec::new(),
            found: Found::default(),
            only: None,
            rows: Vec::new(),
            selected: 0,
            problem: None,
            progress: None,
            run: 0,
            scroll: UniformListScrollHandle::new(),
        }
    }
}

impl Find {
    pub fn is_busy(&self) -> bool {
        self.progress.is_some()
    }

    fn arrange(&mut self) {
        let hits = &self.found.hits;
        let is_shown = |n: &usize| self.only.is_none_or(|term| hits[*n].term == term);
        let mut order: Vec<usize> = (0..hits.len()).filter(is_shown).collect();
        // Hits of one function stay together, in the order of the program.
        order.sort_by_key(|&n| {
            let function = hits[n].function.filter(|_| is_slow(&hits[n]));
            (hits[n].scope, function, hits[n].address)
        });
        self.rows.clear();
        let group = |n: usize| {
            (
                hits[n].scope,
                hits[n].function.filter(|_| is_slow(&hits[n])),
            )
        };
        for same in order.chunk_by(|&a, &b| group(a) == group(b)) {
            self.rows.push(Row::Group(same[0], same.len()));
            self.rows.extend(same.iter().map(|&n| Row::Hit(n)));
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        if matches!(self.rows.get(self.selected), Some(Row::Group(..))) {
            self.selected += 1;
        }
    }

    #[cfg(test)]
    pub fn count(&self, term: usize) -> usize {
        self.found.count(Some(term), None)
    }

    fn hit(&self) -> Option<&Hit> {
        match self.rows.get(self.selected)? {
            Row::Hit(n) => self.found.hits.get(*n),
            Row::Group(..) => None,
        }
    }

    /// The row some hits away. Groups are stepped over.
    fn neighbor(&self, by: isize) -> usize {
        let last = self.rows.len().saturating_sub(1);
        let is_hit = |n: &usize| matches!(self.rows.get(*n), Some(Row::Hit(_)));
        let at = self.selected.saturating_add_signed(by).min(last);
        match by < 0 {
            true => (0..=at).rev().find(is_hit),
            false => (at..=last).find(is_hit),
        }
        .unwrap_or(self.selected)
    }
}

fn is_slow(hit: &Hit) -> bool {
    hit.scope.is_slow()
}

impl Workspace {
    /// Opens the search, with what is selected if nothing was typed yet.
    pub(super) fn show_find(&mut self, cx: &mut Context<Self>) {
        if self.view != View::Find
            && self.find.input.is_empty()
            && let Some(selection) = &self.selection
        {
            self.find.input.insert(selection.text.trim());
            self.find.input.select_all();
        }
        self.show(View::Find, cx);
        self.pane = Pane::Find;
    }

    pub(super) fn find_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        match event.keystroke.key.as_str() {
            "enter" if !event.keystroke.modifiers.shift => self.search(cx),
            "enter" => self.find.input.insert("\n"),
            "escape" => self.pane = Pane::Main,
            "tab" if !self.find.rows.is_empty() => self.pane = Pane::Main,
            _ => {
                let is_used = self.find.input.key(event, cx);
                if is_used {
                    self.find.problem = None;
                }
                return is_used;
            }
        }
        true
    }

    pub(super) fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        self.find.input.clear();
        self.find.input.insert(text);
        self.show(View::Find, cx);
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = Query {
            terms: Query::terms(self.find.input.text()),
            scopes: self.find.scopes.clone(),
            how: self.find.how,
            is_case_sensitive: self.find.is_case_sensitive,
        };
        let problem = match (query.terms.is_empty(), query.scopes.is_empty()) {
            (true, _) => Some("Type what to look for, one thing per line".into()),
            (_, true) => Some("Choose where to look".into()),
            _ => None,
        };
        let searcher = match problem.map_or_else(|| Searcher::new(&query), Err) {
            Ok(searcher) => Arc::new(searcher),
            Err(problem) => {
                self.find.problem = Some(problem);
                return;
            }
        };
        let find = &mut self.find;
        find.run += 1;
        find.problem = None;
        find.terms = query.terms;
        find.found = Found::default();
        find.only = None;
        find.selected = 0;
        find.progress = Some((0, 0));
        find.arrange();
        find.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.pane = Pane::Main;

        let (worker, session, run) = (self.worker.clone(), self.session, find.run);
        // Code reads better once the types of the whole program are known.
        let waits = query.scopes.contains(&Scope::Code);
        cx.spawn(async move |this, cx| {
            let is_current = move |this: &Self| this.session == session && this.find.run == run;
            let first = {
                let (worker, searcher) = (worker.clone(), searcher.clone());
                let work = async move { worker.search(searcher) };
                cx.background_executor().spawn(work).await
            };
            let functions = this.update(cx, |this, cx| {
                if !is_current(this) {
                    return None;
                }
                cx.notify();
                match first {
                    Ok((found, functions)) => {
                        this.find.found.extend(found);
                        this.find.arrange();
                        if functions.is_empty() {
                            this.find.progress = None;
                        }
                        Some(functions)
                    }
                    Err(problem) => {
                        this.find.progress = None;
                        this.find.problem = Some(problem);
                        None
                    }
                }
            });
            let Ok(Some(functions)) = functions else {
                return;
            };
            while waits && !functions.is_empty() && !worker.settling().progress.is_done() {
                let pause = Duration::from_millis(100);
                cx.background_executor().timer(pause).await;
                if !this.update(cx, |this, _| is_current(this)).unwrap_or(false) {
                    return;
                }
            }
            let functions = Arc::new(functions);
            let mut next = 0;
            while next < functions.len() {
                let part = {
                    let (worker, searcher) = (worker.clone(), searcher.clone());
                    let functions = functions.clone();
                    let work = async move { worker.search_functions(searcher, functions, next) };
                    cx.background_executor().spawn(work).await
                };
                let Ok((found, reached)) = part else { return };
                next = reached;
                let goes_on = this.update(cx, |this, cx| {
                    if !is_current(this) {
                        return false;
                    }
                    let is_new = !found.hits.is_empty();
                    this.find.found.extend(found);
                    if is_new {
                        this.find.arrange();
                    }
                    let is_done = next >= functions.len();
                    this.find.progress = (!is_done).then_some((next, functions.len()));
                    cx.notify();
                    true
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    fn stop_search(&mut self) {
        self.find.run += 1;
        self.find.progress = None;
    }

    fn load_terms(&mut self, cx: &mut Context<Self>) {
        self.choose_file("Use these", cx, |this, path, cx| {
            // Lists of words are small. Anything else was chosen by mistake.
            let is_small = std::fs::metadata(&path).is_ok_and(|m| m.len() < 1 << 20);
            match std::fs::read_to_string(&path).ok().filter(|_| is_small) {
                Some(text) => {
                    let terms = Query::terms(&text).join("\n");
                    this.search_for(&terms, cx);
                }
                None => this.fail("Choose a text file with one thing to look for per line"),
            }
        });
    }

    pub(super) fn step_hit(&mut self, by: isize) {
        let row = self.find.neighbor(by);
        self.select_hit(row);
    }

    fn select_hit(&mut self, row: usize) {
        self.find.selected = row;
        self.selection = None;
        let Some(hit) = self.find.hit() else { return };
        if hit.scope != Scope::Types {
            self.address = hit.address;
        }
        let scroll = &self.find.scroll;
        scroll.scroll_to_item(row, ScrollStrategy::Center);
    }

    pub(super) fn follow_hit(&mut self, cx: &mut Context<Self>) {
        let Some(hit) = self.find.hit() else { return };
        match hit.scope {
            Scope::Types => {
                let name = hit.place.clone();
                self.show_type(name, cx);
            }
            _ => {
                let address = hit.address;
                self.go_to(address, cx);
            }
        }
    }

    pub(super) fn render_find(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let has_results = !self.find.terms.is_empty();
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(match has_results && self.pane != Pane::Find {
                true => self.render_folded(cx).into_any_element(),
                false => self.render_query(cx).into_any_element(),
            })
            .map(|el| match has_results {
                true => el.child(self.render_summary(cx)).child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .when(self.find.terms.len() > 1, |el| {
                            el.child(self.render_terms(cx))
                        })
                        .child(self.render_hits(cx)),
                ),
                false => el.child(help()),
            })
            .into_any_element()
    }

    /// The question on one line, which leaves the room to the answers.
    fn render_folded(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = &self.find;
        let scopes = Scope::ALL.into_iter().filter(|s| find.scopes.contains(s));
        let scopes: Vec<&str> = scopes.map(Scope::label).collect();
        let button = match find.is_busy() {
            true => glass::button("stop-search", "Stop").on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.stop_search();
                cx.notify();
            })),
            false => {
                glass::button("edit-search", "Change").on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.pane = Pane::Find;
                    cx.notify();
                }))
            }
        };
        div()
            .id("find-folded")
            .flex_none()
            .m_3()
            .mb_1()
            .pl_4()
            .pr_1p5()
            .h(px(38.))
            .flex()
            .items_center()
            .gap_3()
            .rounded_full()
            .bg(theme::bg_field())
            .border_1()
            .border_color(theme::border_subtle())
            .cursor_text()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(12.5))
                    .child(find.terms.join("  ·  ")),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w(gpui::relative(0.4))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(theme::text_muted())
                    .child(format!("in {}", scopes.join(", "))),
            )
            .child(button)
            .on_click(cx.listener(|this, _, _, cx| {
                this.pane = Pane::Find;
                cx.notify();
            }))
    }

    /// What to look for, and where.
    fn render_query(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = &self.find;
        let is_focused = self.pane == Pane::Find;
        let scopes = Scope::ALL.into_iter().map(|scope| {
            let is_active = find.scopes.contains(&scope);
            glass::choice(("scope", scope as usize), is_active)
                .h(px(22.))
                .text_size(px(11.5))
                .child(scope.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let scopes = &mut this.find.scopes;
                    match scopes.iter().position(|s| *s == scope) {
                        Some(at) => {
                            scopes.remove(at);
                        }
                        None => scopes.push(scope),
                    }
                    this.find.problem = None;
                    cx.stop_propagation();
                    cx.notify();
                }))
        });
        let ways = [
            (How::Text, "Text"),
            (How::Word, "Whole words"),
            (How::Regex, "Regex"),
        ];
        let ways = ways.into_iter().map(|(how, label)| {
            glass::choice(label, find.how == how)
                .h(px(22.))
                .text_size(px(11.5))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.find.how = how;
                    this.find.problem = None;
                    cx.stop_propagation();
                    cx.notify();
                }))
        });
        let case = glass::choice("case", find.is_case_sensitive)
            .h(px(22.))
            .text_size(px(11.5))
            .child("Aa")
            .on_click(cx.listener(|this, _, _, cx| {
                this.find.is_case_sensitive ^= true;
                cx.stop_propagation();
                cx.notify();
            }));
        let quiet = |id: &'static str, label: &'static str| {
            glass::choice(id, false)
                .h(px(22.))
                .text_size(px(11.5))
                .child(label)
        };
        div()
            .id("find-input")
            .flex_none()
            .m_3()
            .mb_2()
            .p_3()
            .flex()
            .flex_col()
            .gap_2p5()
            .rounded(px(16.))
            .bg(theme::bg_field())
            .border_1()
            .border_color(match (&find.problem, is_focused) {
                (Some(_), _) => theme::diff_del_fg(),
                (None, true) => theme::border_accent(),
                (None, false) => theme::border_subtle(),
            })
            .cursor_text()
            .child(
                div()
                    .px_1()
                    .min_h(px(40.))
                    .max_h(px(128.))
                    .overflow_hidden()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(12.5))
                    .line_height(px(20.))
                    .child(
                        find.input.render_lines(
                            "Names, text, numbers or bytes, one per line",
                            is_focused,
                        ),
                    ),
            )
            .children(find.problem.clone().map(|problem| {
                div()
                    .px_1()
                    .text_size(px(12.))
                    .text_color(theme::diff_del_fg())
                    .child(problem)
            }))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().flex().flex_wrap().gap_0p5().children(scopes))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_0p5()
                                    .children(ways)
                                    .child(div().mx_1().child(glass::separator()))
                                    .child(case)
                                    .child(div().mx_1().child(glass::separator()))
                                    .child(quiet("terms-file", "From a file…").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.load_terms(cx);
                                        }),
                                    )),
                            ),
                    )
                    .child(match find.is_busy() {
                        true => glass::button("stop-search", "Stop")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.stop_search();
                                cx.notify();
                            }))
                            .into_any_element(),
                        false => glass::metal_label("start-search", 0., "Search")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.search(cx);
                                cx.notify();
                            }))
                            .into_any_element(),
                    }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pane = Pane::Find;
                cx.notify();
            }))
    }

    fn render_summary(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = &self.find;
        let count = find.found.count(find.only, None);
        let progress = find.progress.map(|(done, all)| match all {
            0 if !self.settling.progress.is_done() => "Learning types first".to_string(),
            0 => "Searching".into(),
            _ => {
                let bar = art::bar(done as f32 / all as f32, 16);
                format!("{bar} {done} of {all} functions")
            }
        });
        let action = |id: &'static str, label: &'static str| {
            glass::choice(id, false)
                .h(px(22.))
                .text_size(px(11.5))
                .child(label)
        };
        let kept = find.found.hits.len();
        let total = find.found.count(None, None);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(30.))
            .px_4()
            .border_b_1()
            .border_color(theme::border_subtle())
            .text_size(px(12.))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(
                match (count, find.is_busy()) {
                    (0, true) => String::new(),
                    (0, false) => "Nothing found".into(),
                    (1, _) => "1 place".into(),
                    (n, _) => format!("{} places", grouped(n)),
                },
            ))
            .when(kept < total, |el| {
                el.child(
                    div()
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(format!("the first {} are shown", grouped(kept))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(11.))
                    .text_color(theme::text_muted())
                    .children(progress),
            )
            .when(kept > 0, |el| {
                el.child(
                    action("copy-hits", "Copy").on_click(cx.listener(|this, _, _, cx| {
                        let table = this.find.found.table(&this.find.terms);
                        this.copy(table, "the results", cx);
                        cx.notify();
                    })),
                )
                .child(
                    action("export-hits", "Export…").on_click(cx.listener(|this, _, _, cx| {
                        let table = this.find.found.table(&this.find.terms);
                        this.save_text("search.tsv".into(), table, cx);
                    })),
                )
            })
    }

    /// Every term with how often it was found. A click leaves only its results.
    fn render_terms(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = &self.find;
        let all = std::iter::once((None, "All".to_string()));
        let each = find.terms.iter().cloned().enumerate();
        let rows = all.chain(each.map(|(n, term)| (Some(n), term)));
        let current = find.only.map_or(0, |n| n + 1);
        let rows = rows.enumerate().map(|(row, (term, label))| {
            let count = find.found.count(term, None);
            let is_active = find.only == term;
            div()
                .id(("term", row))
                .flex()
                .items_center()
                .gap_2()
                .h(px(24.))
                .pr_3()
                .cursor_pointer()
                .font_family(theme::FONT_MONO)
                .text_size(px(11.5))
                .text_color(match (is_active, count) {
                    (true, _) => theme::text_primary(),
                    (_, 0) => theme::text_muted(),
                    _ => theme::text_secondary(),
                })
                .hover(|s| s.text_color(theme::text_primary()))
                .child(glass::ticks(Some(current.abs_diff(row)), count > 0, 24.))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(grouped(count)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.find.only = term;
                    this.find.selected = 0;
                    this.find.arrange();
                    this.find.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }))
        });
        div()
            .id("terms")
            .w(gpui::relative(0.3))
            .max_w(px(210.))
            .h_full()
            .py_2()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme::border_subtle())
            .children(rows)
    }

    fn render_hits(&self, cx: &mut Context<Self>) -> impl IntoElement {
        uniform_list(
            "hits",
            self.find.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|row| this.render_hit(row, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.find.scroll.clone())
        .flex_1()
        .h_full()
        .pb_2()
    }

    fn render_hit(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        const HEIGHT: f32 = 24.;
        let hit = match *self.find.rows.get(row)? {
            Row::Hit(n) => self.find.found.hits.get(n)?,
            Row::Group(first, count) => {
                let hit = self.find.found.hits.get(first)?;
                let label = hit.scope.label();
                let (title, detail) = match is_slow(hit) {
                    true => (crate::project::short_name(&hit.place), label),
                    false => (label.to_string(), ""),
                };
                return Some(
                    div()
                        .w_full()
                        .flex()
                        .items_end()
                        .gap_2()
                        .h(px(HEIGHT))
                        .px_4()
                        .pb(px(3.))
                        .text_size(px(11.5))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme::text_muted())
                                .child(format!("{detail} {}", grouped(count)).trim().to_string()),
                        )
                        .into_any_element(),
                );
            }
        };
        let is_selected = row == self.find.selected;
        let mark = HighlightStyle {
            color: Some(theme::text_primary().into()),
            background_color: Some(theme::selection().into()),
            ..HighlightStyle::default()
        };
        let text = StyledText::new(hit.text.clone()).with_highlights([(hit.span.clone(), mark)]);
        let address = match hit.scope {
            Scope::Types => String::new(),
            _ => format!("{:x}", hit.address),
        };
        // The group already says it for functions.
        let place = match is_slow(hit) {
            true => String::new(),
            false => crate::project::short_name(&hit.place),
        };
        Some(
            div()
                .id(("found", row))
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .h(px(HEIGHT))
                .px_4()
                .cursor_pointer()
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .hover(|s| s.bg(theme::bg_hover()))
                .when(is_selected, |el| el.bg(theme::row_selected()))
                .child(
                    div()
                        .flex_none()
                        .w(px(84.))
                        .text_color(theme::addr_color())
                        .child(address),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::text_secondary())
                        .child(text),
                )
                .when(!place.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .max_w(gpui::relative(0.3))
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme::text_muted())
                            .child(place),
                    )
                })
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.pane = Pane::Main;
                    this.select_hit(row);
                    if event.click_count() == 2 {
                        this.follow_hit(cx);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

fn help() -> impl IntoElement {
    const EXAMPLES: [(&str, &str); 5] = [
        ("malloc", "a name, or a part of one"),
        ("https://", "text"),
        ("0x5a4d", "a number in the code"),
        ("48 8b ?? 05", "bytes, with ?? for unknown ones"),
        (r"str(n|l)?cpy", "a regular expression, with Regex on"),
    ];
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .pb_8()
        .child(
            div()
                .text_color(theme::text_secondary())
                .child("Look for as many things as you like, everywhere at once"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(px(12.))
                .children(EXAMPLES.map(|(example, meaning)| {
                    div()
                        .flex()
                        .gap_4()
                        .child(
                            div()
                                .w(px(130.))
                                .text_right()
                                .font_family(theme::FONT_MONO)
                                .child(example),
                        )
                        .child(div().text_color(theme::text_muted()).child(meaning))
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(key_cap("⇧ ↵"))
                .child("next line")
                .child(div().w_2())
                .child(key_cap("↵"))
                .child("search")
                .child(div().w_2())
                .child(key_cap(Command::Show(View::Find).keys()))
                .child("from anywhere"),
        )
}

/// Large numbers with commas.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (n, digit) in digits.chars().enumerate() {
        if n > 0 && (digits.len() - n).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(term: usize, scope: Scope, function: Option<u64>) -> Hit {
        Hit {
            term,
            scope,
            address: function.unwrap_or(1),
            function,
            place: String::new(),
            text: "x".into(),
            span: 0..1,
        }
    }

    #[test]
    fn results_are_grouped_by_place_and_function() {
        let mut find = Find::default();
        find.found.hits = vec![
            hit(0, Scope::Code, Some(0x10)),
            hit(0, Scope::Assembly, Some(0x10)),
            hit(1, Scope::Code, Some(0x10)),
            hit(1, Scope::Names, None),
            hit(0, Scope::Code, Some(0x20)),
        ];
        find.arrange();
        assert_eq!(
            find.rows,
            [
                Row::Group(3, 1),
                Row::Hit(3),
                Row::Group(1, 1),
                Row::Hit(1),
                Row::Group(0, 2),
                Row::Hit(0),
                Row::Hit(2),
                Row::Group(4, 1),
                Row::Hit(4),
            ]
        );
        // Headings are never selected.
        assert_eq!(find.selected, 1);
        assert_eq!(find.neighbor(1), 3);
        find.selected = 3;
        assert_eq!(find.neighbor(-1), 1);
        find.only = Some(1);
        find.arrange();
        assert_eq!(find.rows.len(), 4);
    }

    #[test]
    fn large_numbers_have_commas() {
        assert_eq!(grouped(12), "12");
        assert_eq!(grouped(1234567), "1,234,567");
    }
}
