//! What kind of program this is, at a glance.

use gpui::{Context, FontWeight, SharedString, div, prelude::*, px};
use mirage_core::{BinaryFormat, FunctionOrigin};

use super::Workspace;
use super::text::caption;
use crate::art;
use crate::command::Command;
use crate::project::{arch_name, format_name};
use crate::recents::file_size;
use crate::theme;

impl Workspace {
    pub(super) fn render_overview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(project) = &self.project else {
            return div().into_any_element();
        };
        let program = &project.program;
        let info = &program.info;
        // ELF files do not name one, but it is where the first page goes.
        let lowest = info
            .sections
            .iter()
            .map(|s| s.address & !0xFFF)
            .min()
            .unwrap_or(0);
        let base = if info.image_base == 0 {
            lowest
        } else {
            info.image_base
        };
        let named = program
            .functions
            .iter()
            .filter(|f| !f.is_auto_named())
            .count();
        let imported = program
            .functions
            .iter()
            .filter(|f| f.origin == FunctionOrigin::ImportStub)
            .count();
        let own = program.functions.len() - imported;
        let named = named - imported.min(named);

        let mut facts: Vec<(&str, String)> = vec![
            (
                "Format",
                format!("{}, {}", format_name(info.format), arch_name(info)),
            ),
            ("Processor", info.language_id.clone()),
            ("Base address", format!("{:#x}", base)),
            ("SHA-256", info.binary_hash.clone()),
            (
                "Debug info",
                info.debug_info
                    .clone()
                    .unwrap_or_else(|| "None found".into()),
            ),
            ("Project file", crate::paths::display(&program.db_path)),
        ];
        if let Some(entry) = info.entry_point {
            facts.insert(
                3,
                (
                    "Entry point",
                    format!("{}  {entry:#x}", project.label(entry)),
                ),
            );
        }

        // Functions most of the program depends on.
        let mut callers: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        for edge in &program.call_graph.edges {
            *callers.entry(edge.callee).or_default() += 1;
        }
        let mut popular: Vec<(usize, u64)> = callers.into_iter().map(|(a, n)| (n, a)).collect();
        popular.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        popular.truncate(12);
        let most = popular.first().map_or(1, |p| p.0) as f32;

        let mut libraries: std::collections::BTreeMap<&str, usize> = Default::default();
        let is_archive = info.format == BinaryFormat::Archive;
        let names = program.functions.iter().filter(|_| is_archive);
        let names = names.filter_map(|f| f.library.as_deref());
        let imported = program.imports.iter().filter(|_| !is_archive);
        for library in names.chain(imported.filter_map(|i| i.library.as_deref())) {
            *libraries.entry(library).or_default() += 1;
        }
        let recognized = program
            .functions
            .iter()
            .filter(|f| f.origin == FunctionOrigin::Library)
            .count();
        if recognized > 0 {
            facts.push((
                "Static code",
                format!("{recognized} functions recognized by signature"),
            ));
        }
        if info.slices.len() > 1 {
            let slices: Vec<_> = info.slices.iter().map(|slice| slice.name()).collect();
            facts.insert(1, ("Also for", slices.join(", ")));
        }
        let largest = info
            .sections
            .iter()
            .map(|s| s.size)
            .max()
            .unwrap_or(1)
            .max(1) as f32;

        let mono = || {
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(12.))
                .line_height(px(21.))
        };
        let coverage = named as f32 / own.max(1) as f32;
        div()
            .id("overview")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .bg(theme::bg_panel())
            .child(
                div()
                    .max_w(px(980.))
                    .p_8()
                    .flex()
                    .flex_col()
                    .gap_8()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_5()
                            .child(art::mark(64.))
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(26.))
                                            .line_height(px(32.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(project.file_name()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(theme::text_secondary())
                                            .child(crate::paths::display(info.path.as_ref())),
                                    ),
                            ),
                    )
                    .child(div().flex().flex_col().children(facts.into_iter().map(
                        |(label, value)| {
                            div()
                                .flex()
                                .gap_4()
                                .py_1p5()
                                .border_b_1()
                                .border_color(theme::border_subtle())
                                .child(
                                    div()
                                        .w(px(110.))
                                        .flex_none()
                                        .text_color(theme::text_muted())
                                        .child(label),
                                )
                                .child(mono().min_w_0().truncate().child(value))
                        },
                    )))
                    .child(group("Functions with a name").child(
                        mono().flex().gap_4().child(art::bar(coverage, 40)).child(
                            div().text_color(theme::text_secondary()).child(format!(
                                "{named} of {own}  ·  {:.0}%",
                                (coverage * 100.).floor()
                            )),
                        ),
                    ))
                    .child(
                        group("Sections").children(info.sections.iter().enumerate().map(
                            |(n, s)| {
                                let address = s.address;
                                let flag = |on, c| if on { c } else { '-' };
                                // A root scale keeps small sections visible next to large ones.
                                let share = (s.size as f32 / largest).sqrt();
                                mono()
                                    .id(("section", n))
                                    .flex()
                                    .gap_4()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::bg_hover()))
                                    .child(
                                        div()
                                            .w(px(150.))
                                            .flex_none()
                                            .truncate()
                                            .child(s.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(110.))
                                            .flex_none()
                                            .text_color(theme::addr_color())
                                            .child(format!("{address:#x}")),
                                    )
                                    .child(
                                        div()
                                            .w(px(30.))
                                            .flex_none()
                                            .text_color(theme::text_muted())
                                            .child(format!(
                                                "{}{}{}",
                                                'r',
                                                flag(s.is_writable, 'w'),
                                                flag(s.is_executable, 'x')
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(if s.is_executable {
                                                theme::text_primary()
                                            } else {
                                                theme::text_muted()
                                            })
                                            .child(art::bar(share, 30)),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme::text_secondary())
                                            .child(file_size(s.size)),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.address = address;
                                        this.run(Command::Show(super::View::Hex), cx);
                                    }))
                            },
                        )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_8()
                            .child(
                                group("Called the most").flex_1().children(
                                    popular
                                        .into_iter()
                                        .enumerate()
                                        .map(|(n, (count, address))| {
                                            mono()
                                                .id(("popular", n))
                                                .flex()
                                                .gap_3()
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .text_color(theme::text_muted())
                                                        .child(art::bar(count as f32 / most, 10)),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(44.))
                                                        .flex_none()
                                                        .text_color(theme::text_secondary())
                                                        .child(count.to_string()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(project.label(address)),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.go_to(address, cx)
                                                }))
                                        }),
                                ),
                            )
                            .child(
                                group(if is_archive { "Members" } else { "Libraries" })
                                    .flex_1()
                                    .children(libraries.into_iter().enumerate().map(
                                        |(n, (name, count))| {
                                            let short =
                                                name.rsplit('/').next().unwrap_or(name).to_string();
                                            let library = name.to_string();
                                            mono()
                                                .id(("library", n))
                                                .rounded_sm()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    match is_archive {
                                                        true => this.show_member(&library, cx),
                                                        false => this
                                                            .open_library_file(&library, None, cx),
                                                    }
                                                }))
                                                .flex()
                                                .gap_3()
                                                .child(
                                                    div()
                                                        .w(px(36.))
                                                        .flex_none()
                                                        .text_color(theme::text_secondary())
                                                        .child(count.to_string()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(SharedString::from(short)),
                                                )
                                        },
                                    )),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Workspace {
    /// Goes to the first function of an object file inside a static library.
    fn show_member(&mut self, member: &str, cx: &mut Context<Self>) {
        let functions = self.project.as_ref().map(|p| &p.program.functions);
        let first = functions.and_then(|functions| {
            let mut of_member = functions.iter();
            of_member.find(|f| f.library.as_deref() == Some(member))
        });
        if let Some(address) = first.map(|f| f.address) {
            self.go_to(address, cx);
        }
    }
}

fn group(title: &'static str) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(caption(title).mb_1())
}
