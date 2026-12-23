//! Vim keys for people who have them in their fingers. They can be turned off in the settings.

use gpui::{Context, KeyDownEvent};

use super::{Pane, View, Workspace};
use crate::command::Command;

impl Workspace {
    pub(super) fn vim_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if !self.settings.vim || self.project.is_none() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        if mods.platform || mods.alt {
            return false;
        }
        if mods.control {
            // On Windows and Linux some of these belong to commands, which win.
            if mods.secondary() && crate::command::for_key(&event.keystroke).is_some() {
                return false;
            }
            match key {
                "d" => self.step(15, cx),
                "u" => self.step(-15, cx),
                "o" => self.run(Command::Back, cx),
                "i" => self.run(Command::Forward, cx),
                "r" => self.run(Command::Redo, cx),
                "w" => self.run(Command::SwitchPane, cx),
                _ => return false,
            }
            return true;
        }
        let is_digit = key.len() == 1 && key.as_bytes()[0].is_ascii_digit();
        if is_digit && self.prefix.bytes().all(|b| b.is_ascii_digit()) {
            if self.prefix.len() < 6 {
                self.prefix.push_str(key);
            }
            return true;
        }
        let prefix = std::mem::take(&mut self.prefix);
        if !prefix.is_empty() {
            let count: isize = prefix.parse().unwrap_or(1);
            match (prefix.as_str(), key) {
                (_, "escape") => {}
                (digits, "j") if digits.parse::<usize>().is_ok() => self.step(count, cx),
                (digits, "k") if digits.parse::<usize>().is_ok() => self.step(-count, cx),
                ("Space", "f" | "r" | "a" | "b" | "v") => self.prefix = format!("Space {key}"),
                ("Space", "space") => self.run(Command::Palette, cx),
                ("Space", ",") => self.run(Command::Settings, cx),
                ("Space f", "f") => self.run(Command::Open, cx),
                ("Space f", "b") => {
                    self.pane = Pane::Functions;
                    self.run(Command::Filter, cx);
                }
                ("Space f", "s") => self.run(Command::Show(View::Strings), cx),
                ("Space f", "g") => self.run(Command::Palette, cx),
                ("Space r", "r") => self.run(Command::Rename, cx),
                ("Space a", "a") => self.run(Command::Ask, cx),
                ("Space b", "b") => self.run(Command::Show(View::Bookmarks), cx),
                ("Space v", "g") => self.run(Command::ToggleGraph, cx),
                ("Space v", "l") => self.run(Command::CycleLayout, cx),
                ("g", "g") => self.step(isize::MIN / 2, cx),
                ("g", "d") => self.run(Command::Follow, cx),
                ("g", "r") => self.run(Command::References, cx),
                ("y", "y") => self.run(Command::CopyAddress, cx),
                ("g", "o") => self.run(Command::Goto, cx),
                _ => {}
            }
            return true;
        }
        match key {
            "space" => self.prefix = "Space".into(),
            "g" if mods.shift => self.step(isize::MAX / 2, cx),
            "g" | "y" => self.prefix = key.into(),
            "j" => self.step(1, cx),
            "k" => self.step(-1, cx),
            "h" if self.pane == Pane::Code => self.pane = Pane::Listing,
            "h" => self.pane = Pane::Functions,
            "l" if self.pane == Pane::Functions || self.pane == Pane::Listing => self.switch_pane(),
            "w" if self.pane == Pane::Code => self.step_token(1),
            "b" if self.pane == Pane::Code => self.step_token(-1),
            "u" => self.run(Command::Undo, cx),
            "t" => self.run(Command::Retype, cx),
            "m" => self.run(Command::Bookmark, cx),
            _ => return false,
        }
        true
    }
}
