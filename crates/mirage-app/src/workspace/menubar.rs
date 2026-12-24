//! The menu bar of macOS. It holds every command, so that the window has room for the program.
//!
//! Keys are handled in `Workspace::key_down`. The menu only prints them, because the text fields
//! come first.

use std::path::PathBuf;

use gpui::{
    Action, App, Context, Div, KeyBinding, KeyDownEvent, Keystroke, Menu, MenuItem, OsAction,
    Stateful, SystemMenuType, Window, actions, prelude::*,
};

use super::debug::State;
use super::dialog::Dialog;
use super::{Pane, Side, View, Workspace};
use crate::command::{self, Command, ENTRIES};

/// Whether commands are at the top of the screen. If not, the window has buttons and tabs.
pub fn is_native() -> bool {
    let is_hidden = cfg!(debug_assertions) && std::env::var_os("MIRAGE_NO_MENU_BAR").is_some();
    cfg!(target_os = "macos") && !is_hidden
}

actions!(
    mirage,
    [Quit, Hide, HideOthers, ShowAll, Minimize, Zoom, FullScreen]
);

#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = mirage, no_json, no_register)]
struct Run(Command);

/// Nothing listens to this one, which makes the item gray.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = mirage, no_json, no_register)]
struct Unavailable(String);

/// Does what a key does, for the text field that is typed in.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = mirage, no_json, no_register)]
struct Press(&'static str);

#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = mirage, no_json, no_register)]
struct OpenRecent(PathBuf);

#[derive(Clone, Debug, PartialEq)]
enum Item {
    Rule,
    Run(Command, String, bool),
    Press(&'static str, &'static str, bool),
    Recents(Vec<(String, PathBuf)>, bool),
    Window(&'static str, Always),
    Services,
}

/// Things that every program can do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Always {
    Quit,
    Hide,
    HideOthers,
    ShowAll,
    Minimize,
    Zoom,
    FullScreen,
}

/// What the menu bar shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuBar(Vec<(&'static str, Vec<Item>)>);

/// Keys that never write text can stand at the right of an item. macOS would take the others away
/// from its own text fields, such as the one that asks for a file name.
fn printed_key(keys: &'static str) -> Option<&'static str> {
    let is_function = |key: &str| {
        let key = key.rsplit('-').next().unwrap_or_default();
        key.strip_prefix('f')
            .is_some_and(|n| n.parse::<u8>().is_ok())
    };
    // AppKit has no name for the others, such as Return.
    let is_letter = |key: &str| {
        let key = key.strip_prefix("cmd-");
        key.is_some_and(|key| key.trim_start_matches("shift-").chars().count() == 1)
    };
    keys.split(' ')
        .find(|key| is_letter(key) || is_function(key))
}

/// Never part of the window, so that these bindings are printed but do not act.
const ONLY_PRINTED: Option<&str> = Some("MenuBar");

pub fn setup(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.bind_keys([KeyBinding::new("secondary-q", Quit, None)]);
    if !is_native() {
        return;
    }
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", FullScreen, None),
    ]);
    for entry in ENTRIES {
        if let Some(key) = printed_key(entry.keys) {
            let gray = Unavailable(entry.title.into());
            cx.bind_keys([
                KeyBinding::new(key, Run(entry.command), ONLY_PRINTED),
                KeyBinding::new(key, gray, ONLY_PRINTED),
            ]);
        }
    }
    for (title, key) in EDITS {
        cx.bind_keys([
            KeyBinding::new(key, Press(key), ONLY_PRINTED),
            KeyBinding::new(key, Unavailable(title.into()), ONLY_PRINTED),
        ]);
    }
}

const EDITS: [(&str, &str); 4] = [
    ("Cut", "cmd-x"),
    ("Copy", "cmd-c"),
    ("Paste", "cmd-v"),
    ("Select all", "cmd-a"),
];

impl MenuBar {
    fn build(&self) -> Vec<Menu> {
        let menus = self.0.iter().map(|(name, items)| Menu {
            name: (*name).into(),
            items: items.iter().map(Item::build).collect(),
        });
        menus.collect()
    }
}

impl Item {
    fn build(&self) -> MenuItem {
        match self {
            Item::Rule => MenuItem::separator(),
            Item::Services => MenuItem::os_submenu("Services", SystemMenuType::Services),
            Item::Run(command, title, true) => MenuItem::action(title.clone(), Run(*command)),
            // The name of the command finds its key, whatever the item is called now.
            Item::Run(command, title, false) => {
                MenuItem::action(title.clone(), Unavailable(command.entry().title.into()))
            }
            Item::Press(title, key, can) => {
                // The text fields of macOS know these.
                let system = match *title {
                    "Cut" => OsAction::Cut,
                    "Copy" => OsAction::Copy,
                    "Paste" => OsAction::Paste,
                    _ => OsAction::SelectAll,
                };
                match can {
                    true => MenuItem::os_action(*title, Press(key), system),
                    false => MenuItem::os_action(*title, Unavailable((*title).to_string()), system),
                }
            }
            Item::Recents(recents, can) => {
                let items = recents.iter().map(|(name, path)| match can {
                    true => MenuItem::action(name.clone(), OpenRecent(path.clone())),
                    false => MenuItem::action(name.clone(), Unavailable(name.clone())),
                });
                MenuItem::submenu(Menu {
                    name: "Open recent".into(),
                    items: items.collect(),
                })
            }
            Item::Window(title, what) => match what {
                Always::Quit => MenuItem::action(*title, Quit),
                Always::Hide => MenuItem::action(*title, Hide),
                Always::HideOthers => MenuItem::action(*title, HideOthers),
                Always::ShowAll => MenuItem::action(*title, ShowAll),
                Always::Minimize => MenuItem::action(*title, Minimize),
                Always::Zoom => MenuItem::action(*title, Zoom),
                Always::FullScreen => MenuItem::action(*title, FullScreen),
            },
        }
    }
}

impl Workspace {
    /// Something lies above everything else and wants to be answered first.
    fn is_asking(&self) -> bool {
        self.dialog.is_some()
            || self.picker.is_some()
            || self.palette.is_some()
            || self.opening.is_some()
    }

    fn is_typing(&self) -> bool {
        match &self.dialog {
            Some(dialog) => matches!(dialog, Dialog::Prompt { .. }),
            None => {
                self.picker.is_some()
                    || self.palette.is_some()
                    || self.project.is_none()
                    || matches!(self.pane, Pane::FunctionFilter | Pane::TableFilter)
                    || (self.pane == Pane::Chat && self.side == Side::Chat)
                    || (self.pane == Pane::Find && self.view == View::Find)
            }
        }
    }

    fn menu_title(&self, command: Command) -> String {
        let shown = |is_shown: bool, what: &str| {
            format!("{} {what}", if is_shown { "Hide" } else { "Show" })
        };
        let mut title = match command {
            Command::ToggleSidebar => shown(self.show_sidebar, "the function list"),
            Command::ToggleInspector => shown(self.side != Side::Hidden, "the side pane"),
            Command::ToggleBytes => shown(self.settings.show_bytes, "instruction bytes"),
            Command::DebugPanel => shown(self.side == Side::Debug, "the debugger"),
            Command::DebugRun if self.debug.state == State::Off => "Run…".into(),
            Command::DebugRun => "Continue".into(),
            Command::Settings => "Settings…".into(),
            Command::Proposals => match self.proposals() {
                0 => command.entry().title.into(),
                n => format!("Review proposals ({n})"),
            },
            _ => command.entry().title.to_string(),
        };
        let keys = command.entry().keys;
        if printed_key(keys).is_none() && !keys.is_empty() && keys != "insert" {
            title.push_str(&format!("  ({})", command.keys()));
        }
        title
    }

    fn menu_bar(&self) -> MenuBar {
        use Command::*;
        let is_free = !self.is_asking();
        let is_typing = self.is_typing();
        let run = |command: Command| {
            let can = is_free && self.can(command);
            Item::Run(command, self.menu_title(command), can)
        };
        let all = |groups: &[&[Command]]| {
            let mut items = Vec::new();
            for group in groups {
                if !items.is_empty() {
                    items.push(Item::Rule);
                }
                items.extend(group.iter().map(|&command| run(command)));
            }
            items
        };

        let mut app = all(&[&[About], &[Settings]]);
        app.extend([
            Item::Rule,
            Item::Services,
            Item::Rule,
            Item::Window("Hide Mirage", Always::Hide),
            Item::Window("Hide others", Always::HideOthers),
            Item::Window("Show all", Always::ShowAll),
            Item::Rule,
            Item::Window("Quit Mirage", Always::Quit),
        ]);

        let mut file = all(&[
            &[Open, Projects],
            &[ReadAs, LoadSymbols, ImportHeader, SaveSignatures],
            &[ExportC, ExportListing, SavePatched],
        ]);
        let recents = self.recents.items.iter().take(12);
        let recents: Vec<_> = recents.map(|r| (r.name(), r.path.clone())).collect();
        if !recents.is_empty() {
            file.insert(1, Item::Recents(recents, is_free));
        }

        let mut edit = all(&[
            &[Undo, Redo],
            &[CopyAddress, CopyName, CopyCode, CopyListing, CopyGraph],
            &[Rename, Retype, Comment, Bookmark, Declare],
            &[ChangeBytes, EraseInstruction],
        ]);
        let presses = EDITS.map(|(title, key)| {
            // Outside of a text field there is still a name to copy.
            let can = is_typing || (title == "Copy" && is_free && self.can(CopyName));
            Item::Press(title, key, can)
        });
        edit.splice(3..3, presses.into_iter().chain([Item::Rule]));

        let views = View::ALL.map(Show);
        let mut view = all(&[
            &views,
            &[ToggleGraph, CycleLayout, SwitchPane],
            &[ToggleSidebar, ToggleInspector, ToggleBytes],
            &[Larger, Smaller],
        ]);
        view.extend([Item::Rule, Item::Window("Full screen", Always::FullScreen)]);

        MenuBar(vec![
            ("Mirage", app),
            ("File", file),
            ("Edit", edit),
            ("View", view),
            (
                "Navigate",
                all(&[
                    &[Palette, Goto, FindBytes, Filter],
                    &[Back, Forward],
                    &[Follow, References, OpenLibrary],
                ]),
            ),
            (
                "Analyze",
                all(&[&[Ask, PickModel], &[Proposals], &[Refresh]]),
            ),
            (
                "Debug",
                all(&[
                    &[DebugRun, Pause, StopDebugging],
                    &[StepOver, StepInto, StepOut, RunToCursor],
                    &[Breakpoint],
                    &[DebugAttach, DebugConnect],
                    &[DebugPanel],
                ]),
            ),
            (
                "Window",
                vec![
                    Item::Window("Minimize", Always::Minimize),
                    Item::Window("Zoom", Always::Zoom),
                ],
            ),
            ("Help", all(&[&[Guide, Shortcuts]])),
        ])
    }

    /// Brings the menu bar up to date with what can be done now.
    pub(super) fn update_menu_bar(&mut self, cx: &mut Context<Self>) {
        if !is_native() {
            return;
        }
        let bar = self.menu_bar();
        if self.menu_bar_shown != bar {
            cx.set_menus(bar.build());
            self.menu_bar_shown = bar;
        }
    }

    /// Lets the window answer the menu bar.
    pub(super) fn with_menu_bar(el: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        // While macOS asks for a file, its panel has the keyboard. ⌘Z is about its text then.
        el.on_action(cx.listener(|this, Run(command), window: &mut Window, cx| {
            if window.is_window_active() && !this.is_asking() {
                this.run(*command, cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, Press(keys), window, cx| {
            if let Ok(keystroke) = Keystroke::parse(keys) {
                let event = KeyDownEvent {
                    keystroke,
                    is_held: false,
                };
                this.key_down(&event, window, cx);
            }
        }))
        .on_action(cx.listener(|this, OpenRecent(path), _, cx| {
            if !this.is_asking() {
                this.open_program(path.clone(), cx);
                cx.notify();
            }
        }))
        .on_action(|_: &Minimize, window, _| window.minimize_window())
        .on_action(|_: &Zoom, window, _| window.zoom_window())
        .on_action(|_: &FullScreen, window, _| window.toggle_fullscreen())
    }
}

/// Keys with ⌘ that mean nothing to Mirage are left to macOS and to the menu bar. All others are
/// taken, because the menu bar would run them once more.
pub fn is_ours(pressed: &Keystroke) -> bool {
    let edits = [
        "a",
        "c",
        "v",
        "x",
        "left",
        "right",
        "up",
        "down",
        "home",
        "end",
        "backspace",
        "delete",
        "enter",
        "escape",
    ];
    !pressed.modifiers.platform
        || command::for_key(pressed).is_some()
        || (edits.contains(&pressed.key.as_str()) && !pressed.modifiers.control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_keys_that_write_nothing_are_printed() {
        assert_eq!(printed_key("n f2"), Some("f2"));
        assert_eq!(printed_key("escape cmd-[ alt-left"), Some("cmd-["));
        assert_eq!(printed_key("shift-f11 shift-f7"), Some("shift-f11"));
        assert_eq!(printed_key("alt-b"), None);
        assert_eq!(printed_key("g"), None);
        assert_eq!(printed_key("cmd-enter"), None);
        assert_eq!(printed_key("cmd-shift-z cmd-y"), Some("cmd-shift-z"));
        assert_eq!(printed_key("cmd--"), Some("cmd--"));
        assert_eq!(printed_key("/ cmd-f"), Some("cmd-f"));
        assert_eq!(printed_key(""), None);
    }

    #[gpui::test]
    fn every_command_is_in_the_menu_bar_once(cx: &mut gpui::TestAppContext) {
        let (view, _, window) = crate::workspace::tests::open(cx, "menu-bar");
        let bar = view.read_with(&window, |this, _| this.menu_bar());
        let items = || bar.0.iter().flat_map(|(_, items)| items);
        for entry in ENTRIES {
            let count = items().filter(|i| matches!(i, Item::Run(c, ..) if *c == entry.command));
            assert_eq!(count.count(), 1, "{}", entry.title);
        }
        assert_eq!(bar.build().len(), bar.0.len());
    }

    #[gpui::test]
    fn the_menu_bar_follows_what_can_be_done(cx: &mut gpui::TestAppContext) {
        let (view, _, mut window) = crate::workspace::tests::open(cx, "menu-bar-state");
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        let can = |window: &gpui::VisualTestContext, command: Command| {
            let bar = view.read_with(window, |this, _| this.menu_bar());
            bar.0
                .iter()
                .flat_map(|(_, items)| items)
                .find_map(|item| match item {
                    Item::Run(c, _, can) if *c == command => Some(*can),
                    _ => None,
                })
        };
        let dispatch = |window: &mut gpui::VisualTestContext, command: Command| {
            window.dispatch_action(Run(command));
            window.run_until_parked();
        };
        assert_eq!(can(&window, Command::StepOver), Some(false));
        assert_eq!(can(&window, Command::Rename), Some(true));

        dispatch(&mut window, Command::Show(View::Strings));
        view.read_with(&window, |this, _| assert_eq!(this.view, View::Strings));

        // Nothing happens behind a dialog, but its text field can be edited.
        dispatch(&mut window, Command::Goto);
        assert_eq!(can(&window, Command::Show(View::Code)), Some(false));
        dispatch(&mut window, Command::Show(View::Code));
        window.write_to_clipboard(gpui::ClipboardItem::new_string("cart_add".into()));
        window.dispatch_action(Press("cmd-v"));
        window.run_until_parked();
        view.read_with(&window, |this, _| {
            assert_eq!(this.view, View::Strings);
            match &this.dialog {
                Some(Dialog::Prompt { input, .. }) => assert_eq!(input.text(), "cart_add"),
                _ => panic!("the question is gone"),
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_name_of_the_view_lists_all_views(cx: &mut gpui::TestAppContext) {
        let (view, _, mut window) = crate::workspace::tests::open(cx, "view-name");
        let is_open = |window: &gpui::VisualTestContext| {
            view.read_with(window, |this, _| {
                let menu = this.menu.as_ref();
                menu.is_some_and(|menu| menu.items.len() == View::ALL.len())
            })
        };
        // How wide the name of the file is depends on the fonts of the test. Left of the view, a
        // click on it leaves the program.
        let found = (120..480).rev().step_by(15).any(|x| {
            let at = gpui::point(gpui::px(x as f32), gpui::px(20.));
            window.simulate_click(at, gpui::Modifiers::default());
            is_open(&window)
        });
        assert!(found);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keys_reach_either_the_window_or_the_menu_bar() {
        let ours = |keys: &str| is_ours(&Keystroke::parse(keys).unwrap());
        for keys in ["cmd-k", "cmd-z", "cmd-v", "n", "f5", "ctrl-d", "cmd-left"] {
            assert!(ours(keys), "{keys}");
        }
        for keys in ["cmd-h", "cmd-m", "cmd-q", "cmd-`", "ctrl-cmd-f"] {
            assert!(!ours(keys), "{keys}");
        }
    }
}
