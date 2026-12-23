//! Finds and changes bytes. The file stays as it is until a patched copy is saved.

use std::path::{Path, PathBuf};

use gpui::Context;
use mirage_core::{Address, ArchKind, BinaryFormat, BinaryInfo, EditKind, Pattern, hex};

use super::dialog::{Dialog, Prompt};
use super::{View, Workspace};

const FOUND: usize = 2000;

/// Instructions that do nothing and fill this many bytes, if they can.
fn nops(info: &BinaryInfo, len: usize, is_thumb: bool) -> Option<Vec<u8>> {
    use ArchKind::*;
    let is_short = !len.is_multiple_of(4);
    let word: &[u8] = match info.arch {
        X86 | X86_64 => &[0x90],
        Aarch64 => &[0xd5, 0x03, 0x20, 0x1f],
        Arm if is_short || is_thumb => &[0xbf, 0x00],
        Arm => &[0xe3, 0x20, 0xf0, 0x00],
        Riscv32 | Riscv64 if is_short => &[0x00, 0x01],
        Riscv32 | Riscv64 => &[0x00, 0x00, 0x00, 0x13],
        Mips | Mips64 => &[0, 0, 0, 0],
        PowerPc | PowerPc64 => &[0x60, 0, 0, 0],
        Sparc | Sparc64 => &[0x01, 0, 0, 0],
        M68k => &[0x4e, 0x71],
        SuperH => &[0x00, 0x09],
        _ => return None,
    };
    let mut word = word.to_vec();
    if !info.big_endian {
        word.reverse();
    }
    len.is_multiple_of(word.len())
        .then(|| word.repeat(len / word.len()))
}

impl Workspace {
    /// The selected instruction, or a single byte in the other views.
    fn selected_bytes(&self) -> (Address, usize) {
        let row = self
            .open
            .as_ref()
            .filter(|_| self.view.is_function())
            .and_then(|open| Some(&open.rows[open.row_at(self.address)?]));
        match row {
            Some(row) => (row.address, row.size as usize),
            None => (self.address, 1),
        }
    }

    pub(super) fn ask_for_bytes(&mut self, cx: &mut Context<Self>) {
        let (address, len) = self.selected_bytes();
        let memory = self.debug.reader();
        self.background(
            cx,
            move |worker| match memory {
                Some(memory) => memory.read(address, len),
                None => worker.read_bytes(address, len),
            },
            move |this, bytes, _| match bytes {
                Ok(bytes) if !bytes.is_empty() => {
                    this.ask_for(Prompt::Bytes(address), hex(&bytes));
                }
                _ => this.say("There are no bytes here to change"),
            },
        );
    }

    /// Changes the running program, or else what is shown of the file.
    pub(super) fn change_bytes(
        &mut self,
        address: Address,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if let Some(memory) = self.debug.reader() {
            self.dialog = None;
            return self.background(
                cx,
                move |_| memory.write(address, bytes),
                |this, result, _| {
                    this.hex.refresh();
                    if let Err(problem) = result {
                        this.say(problem);
                    }
                },
            );
        }
        self.dialog = None;
        self.edit(address, EditKind::Patch, String::new(), hex(&bytes), cx);
    }

    /// Takes back the change that covers an address.
    pub(super) fn restore_bytes(&mut self, address: Address, cx: &mut Context<Self>) {
        self.dialog = None;
        let Some(project) = &self.project else { return };
        let patches = project.program.edits.annotations.patches.iter().rev();
        let mut around = patches
            .filter(|(start, bytes)| address >= *start && address - *start < bytes.len() as u64);
        let start = around.next().map(|(start, _)| *start);
        match start {
            Some(start) => self.edit(start, EditKind::Patch, String::new(), String::new(), cx),
            None => self.say("These are the original bytes"),
        }
    }

    pub(super) fn erase_instruction(&mut self, cx: &mut Context<Self>) {
        let (address, len) = self.selected_bytes();
        let Some(project) = &self.project else { return };
        // ARM functions with a short instruction consist of the short instruction set.
        let is_thumb = self
            .open
            .as_ref()
            .is_some_and(|open| open.rows.iter().any(|row| row.size == 2));
        match nops(&project.program.info, len, is_thumb) {
            Some(bytes) => self.change_bytes(address, bytes, cx),
            None => self.say("Mirage knows no empty instruction for this processor"),
        }
    }

    pub(super) fn save_patched(&mut self, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let path = PathBuf::from(&project.program.info.path);
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let name = match path.extension() {
            Some(extension) => format!("{stem}-patched.{}", extension.to_string_lossy()),
            None => format!("{stem}-patched"),
        };
        let is_mac = matches!(
            project.program.info.format,
            BinaryFormat::MachO32 | BinaryFormat::MachO64
        );
        let folder = path.parent().unwrap_or(Path::new("."));
        let chosen = cx.prompt_for_new_path(folder, Some(&name));
        let worker = self.worker.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let file = path.clone();
            let saved = cx
                .background_executor()
                .spawn(async move { worker.save_patched(file) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let shown = crate::paths::display(&path);
                match saved {
                    // macOS refuses to run programs whose signature does not fit.
                    Ok(()) if is_mac => {
                        this.dialog = Some(Dialog::Message {
                            title: "Saved".into(),
                            text: format!(
                                "To run it, sign it again first: codesign --force --sign - {shown}"
                            ),
                        });
                    }
                    Ok(()) => this.say(format!("Saved {shown}")),
                    Err(problem) => this.fail(problem),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn find_bytes(&mut self, text: String, pattern: Pattern, cx: &mut Context<Self>) {
        self.background(
            cx,
            move |worker| worker.find_bytes(pattern, FOUND),
            move |this, found, cx| {
                let rows = match found {
                    Ok(rows) => rows,
                    Err(problem) => return this.fail(problem),
                };
                match rows[..] {
                    [] => {
                        if let Some(Dialog::Prompt { problem, .. }) = &mut this.dialog {
                            *problem = Some("This is nowhere in the program".into());
                        }
                    }
                    [only] => {
                        this.dialog = None;
                        this.go_to(only, cx);
                        if this.view == View::Hex {
                            this.say(format!("Found at {only:#x}"));
                        }
                    }
                    _ => {
                        this.dialog = Some(Dialog::Found {
                            title: format!("Places with {text}"),
                            rows,
                            index: 0,
                        });
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_instructions_have_the_right_size() {
        let info = |arch, big_endian| BinaryInfo {
            arch,
            big_endian,
            ..crate::worker::tests::program().info
        };
        assert_eq!(
            nops(&info(ArchKind::X86_64, false), 3, false),
            Some(vec![0x90; 3])
        );
        assert_eq!(
            nops(&info(ArchKind::Aarch64, false), 4, false),
            Some(vec![0x1f, 0x20, 0x03, 0xd5])
        );
        assert_eq!(
            nops(&info(ArchKind::PowerPc, true), 4, false),
            Some(vec![0x60, 0, 0, 0])
        );
        assert_eq!(
            nops(&info(ArchKind::Riscv64, false), 2, false),
            Some(vec![1, 0])
        );
        assert_eq!(nops(&info(ArchKind::Aarch64, false), 3, false), None);
    }
}
