//! Everything that can be done, with its name and keys. The palette, menus, buttons and the
//! keyboard all go through here.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::Keystroke;

use crate::workspace::View;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    ReadAs,
    LoadSymbols,
    SaveSignatures,
    OpenLibrary,
    ImportHeader,
    ExportC,
    ExportListing,
    Projects,
    Palette,
    Goto,
    Back,
    Forward,
    Follow,
    Rename,
    Retype,
    Comment,
    References,
    Bookmark,
    Declare,
    ChangeBytes,
    EraseInstruction,
    SavePatched,
    FindBytes,
    Undo,
    Redo,
    Refresh,
    Ask,
    PickModel,
    DebugRun,
    DebugAttach,
    DebugConnect,
    DebugPanel,
    Breakpoint,
    StepOver,
    StepInto,
    StepOut,
    RunToCursor,
    Pause,
    StopDebugging,
    CopyAddress,
    CopyName,
    CopyCode,
    CopyListing,
    CopyGraph,
    Show(View),
    ToggleGraph,
    SwitchPane,
    CycleLayout,
    ToggleBytes,
    ToggleSidebar,
    ToggleInspector,
    Proposals,
    Filter,
    Larger,
    Smaller,
    Settings,
    Shortcuts,
    Guide,
    About,
}

pub struct Entry {
    pub command: Command,
    pub title: &'static str,
    /// Alternatives separated by spaces. `cmd` is Ctrl outside of macOS.
    pub keys: &'static str,
    pub group: &'static str,
}

const fn entry(
    command: Command,
    title: &'static str,
    keys: &'static str,
    group: &'static str,
) -> Entry {
    Entry {
        command,
        title,
        keys,
        group,
    }
}

use Command::*;

pub const ENTRIES: &[Entry] = &[
    entry(Open, "Open a program…", "cmd-o", "File"),
    entry(Projects, "Back to projects", "cmd-shift-w", "File"),
    entry(ReadAs, "Read as another processor…", "", "File"),
    entry(LoadSymbols, "Load debug symbols…", "", "File"),
    entry(
        SaveSignatures,
        "Recognize these functions in other programs",
        "",
        "File",
    ),
    entry(ImportHeader, "Import a C header…", "cmd-i", "File"),
    entry(ExportC, "Export all C code…", "cmd-e", "File"),
    entry(SavePatched, "Save a patched copy…", "cmd-shift-s", "File"),
    entry(
        ExportListing,
        "Export the assembly of this function…",
        "",
        "File",
    ),
    entry(Palette, "Search everything", "cmd-k cmd-p", "Navigate"),
    entry(Goto, "Go to address or name", "g", "Navigate"),
    entry(Follow, "Follow", "enter", "Navigate"),
    entry(Back, "Back", "escape cmd-[ alt-left", "Navigate"),
    entry(Forward, "Forward", "cmd-] alt-right", "Navigate"),
    entry(References, "Show cross references", "x", "Navigate"),
    entry(
        OpenLibrary,
        "Open the library it comes from",
        "cmd-enter",
        "Navigate",
    ),
    entry(FindBytes, "Find bytes or text…", "alt-b", "Navigate"),
    entry(Filter, "Filter this list", "/ cmd-f", "Navigate"),
    entry(Rename, "Rename", "n f2", "Edit"),
    entry(Retype, "Set type or signature", "y", "Edit"),
    entry(Comment, "Comment", "; :", "Edit"),
    entry(Bookmark, "Bookmark", "cmd-d", "Edit"),
    entry(Declare, "Declare a C type…", "insert", "Edit"),
    entry(ChangeBytes, "Change bytes", "e", "Edit"),
    entry(EraseInstruction, "Replace with NOPs", "", "Edit"),
    entry(Undo, "Undo", "cmd-z", "Edit"),
    entry(Redo, "Redo", "cmd-shift-z cmd-y", "Edit"),
    entry(CopyAddress, "Copy address", "", "Copy"),
    entry(CopyName, "Copy name", "", "Copy"),
    entry(CopyCode, "Copy C code", "cmd-shift-c", "Copy"),
    entry(CopyListing, "Copy assembly", "", "Copy"),
    entry(CopyGraph, "Copy graph as text", "", "Copy"),
    entry(Ask, "Ask AI about this function", "a", "Analyze"),
    entry(PickModel, "Choose the AI model…", "cmd-shift-m", "Analyze"),
    entry(Proposals, "Review proposals", "cmd-j", "Analyze"),
    entry(Refresh, "Decompile again", "cmd-r", "Analyze"),
    entry(DebugRun, "Run or continue", "f5 f9", "Debug"),
    entry(
        Breakpoint,
        "Set or remove a breakpoint",
        "b cmd-f9",
        "Debug",
    ),
    entry(StepOver, "Step over", "f10 f8", "Debug"),
    entry(StepInto, "Step into", "f11 f7", "Debug"),
    entry(StepOut, "Step out", "shift-f11 shift-f7", "Debug"),
    entry(RunToCursor, "Run to this place", "f4", "Debug"),
    entry(Pause, "Pause", "f6", "Debug"),
    entry(StopDebugging, "Stop debugging", "shift-f5 cmd-f2", "Debug"),
    entry(DebugAttach, "Attach to a running copy…", "", "Debug"),
    entry(DebugConnect, "Connect to a debug server…", "", "Debug"),
    entry(DebugPanel, "Show the debugger", "cmd-shift-r", "Debug"),
    entry(
        ToggleGraph,
        "Switch between code and graph",
        "space",
        "View",
    ),
    entry(SwitchPane, "Switch pane", "tab", "View"),
    entry(CycleLayout, "Assembly, C or both", "cmd-\\", "View"),
    entry(ToggleBytes, "Show instruction bytes", "", "View"),
    entry(ToggleSidebar, "Toggle the function list", "cmd-b", "View"),
    entry(ToggleInspector, "Toggle details", "cmd-shift-b", "View"),
    entry(Larger, "Larger code", "cmd-= cmd-+", "View"),
    entry(Smaller, "Smaller code", "cmd--", "View"),
    entry(Show(View::Overview), "Overview", "cmd-1", "View"),
    entry(Show(View::Code), "Code", "cmd-2", "View"),
    entry(Show(View::Graph), "Graph", "cmd-3", "View"),
    entry(Show(View::Calls), "Call tree", "cmd-4", "View"),
    entry(Show(View::Hex), "Hex", "cmd-5", "View"),
    entry(Show(View::Find), "Search", "cmd-shift-f alt-t", "View"),
    entry(Show(View::Strings), "Strings", "cmd-6 shift-f12", "View"),
    entry(Show(View::Imports), "Imports", "cmd-7", "View"),
    entry(Show(View::Exports), "Exports", "cmd-8", "View"),
    entry(Show(View::Data), "Data", "cmd-9", "View"),
    entry(Show(View::Types), "Types", "cmd-0 shift-f1", "View"),
    entry(Show(View::Bookmarks), "Bookmarks", "cmd-shift-d", "View"),
    entry(Settings, "Settings", "cmd-,", "Help"),
    entry(Shortcuts, "Keyboard shortcuts", "?", "Help"),
    entry(Guide, "Getting started", "f1", "Help"),
    entry(About, "About Mirage", "", "Help"),
];

impl Command {
    pub fn entry(self) -> &'static Entry {
        ENTRIES
            .iter()
            .find(|e| e.command == self)
            .expect("every command has an entry")
    }

    /// The main keys as they are printed on this platform's keyboard, such as `⌘K` or `Ctrl K`.
    pub fn keys(self) -> String {
        self.all_keys().into_iter().next().unwrap_or_default()
    }

    /// At most two ways to press this command.
    pub fn all_keys(self) -> Vec<String> {
        // Vim keys take over the keys that begin a longer one.
        let vim = match self {
            Goto => Some("g o"),
            Retype => Some("T"),
            ToggleGraph => Some("Space v g"),
            _ => None,
        };
        match vim {
            Some(keys) if VIM.load(Ordering::Relaxed) => vec![keys.to_string()],
            _ => {
                let keys = self.entry().keys.split(' ').filter(|k| !k.is_empty());
                keys.take(2).map(pretty).collect()
            }
        }
    }
}

static VIM: AtomicBool = AtomicBool::new(false);

/// Changes which keys are shown next to commands.
pub fn set_vim(on: bool) {
    VIM.store(on, Ordering::Relaxed);
}

/// Finds the command for a key press.
pub fn for_key(pressed: &Keystroke) -> Option<Command> {
    ENTRIES
        .iter()
        .find(|e| {
            e.keys
                .split(' ')
                .any(|keys| !keys.is_empty() && matches(keys, pressed))
        })
        .map(|e| e.command)
}

fn split(keys: &str) -> (bool, bool, bool, &str) {
    let (mut cmd, mut shift, mut alt, mut rest) = (false, false, false, keys);
    loop {
        rest = if let Some(tail) = rest.strip_prefix("cmd-").filter(|t| !t.is_empty()) {
            cmd = true;
            tail
        } else if let Some(tail) = rest.strip_prefix("shift-").filter(|t| !t.is_empty()) {
            shift = true;
            tail
        } else if let Some(tail) = rest.strip_prefix("alt-").filter(|t| !t.is_empty()) {
            alt = true;
            tail
        } else {
            return (cmd, shift, alt, rest);
        };
    }
}

fn matches(keys: &str, pressed: &Keystroke) -> bool {
    let (cmd, shift, alt, key) = split(keys);
    let mods = &pressed.modifiers;
    let is_symbol = key.len() == 1 && !key.as_bytes()[0].is_ascii_alphanumeric();
    // Where a symbol sits, and whether it takes Shift, depends on the keyboard layout.
    let same_key = pressed.key.eq_ignore_ascii_case(key)
        || (is_symbol && pressed.key_char.as_deref() == Some(key));
    let other_control = if cfg!(target_os = "macos") {
        mods.control
    } else {
        mods.platform
    };
    same_key
        && mods.secondary() == cmd
        && mods.alt == alt
        && !other_control
        && (is_symbol || mods.shift == shift)
}

fn pretty(keys: &str) -> String {
    let (cmd, shift, alt, key) = split(keys);
    let mac = cfg!(target_os = "macos");
    let mut out = String::new();
    for (on, symbol, word) in [
        (alt, "⌥", "Alt "),
        (shift, "⇧", "Shift "),
        (cmd, "⌘", "Ctrl "),
    ] {
        if on {
            out.push_str(if mac { symbol } else { word });
        }
    }
    out.push_str(&match key {
        "enter" => "↵".into(),
        "escape" => "Esc".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "insert" => "Ins".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        key => key.to_uppercase(),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keys: &str) -> Option<Command> {
        for_key(&Keystroke::parse(keys).unwrap())
    }

    #[test]
    fn finds_commands_by_key() {
        assert_eq!(press("secondary-k"), Some(Palette));
        assert_eq!(press("secondary-shift-z"), Some(Redo));
        assert_eq!(press("secondary-z"), Some(Undo));
        assert_eq!(press("n"), Some(Rename));
        assert_eq!(press("shift-f12"), Some(Show(View::Strings)));
        assert_eq!(press("secondary--"), Some(Smaller));
        assert_eq!(press("q"), None);
        assert_eq!(press("alt-n"), None);
    }

    #[test]
    fn no_two_commands_share_keys() {
        let mut all: Vec<&str> = ENTRIES
            .iter()
            .flat_map(|e| e.keys.split(' '))
            .filter(|k| !k.is_empty())
            .collect();
        let count = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), count);
    }

    #[test]
    fn prints_keys() {
        let expected = if cfg!(target_os = "macos") {
            "⇧⌘Z"
        } else {
            "Shift Ctrl Z"
        };
        assert_eq!(pretty("cmd-shift-z"), expected);
        assert_eq!(Back.keys(), "Esc");
    }
}
