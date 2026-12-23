//! Debug information, independent of the format it was stored in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mirage_core::{Address, CType, CoreError, CoreResult, FuncSig, SourceLocation, TypeLibrary};

use crate::image::Image;

/// Where a local variable lives, in the terms used by the compiler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// Offset from the stack pointer before the call pushed anything.
    CallFrame(i64),
    /// Offset from the frame pointer once the prologue has set it up.
    FramePointer(i64),
    /// Offset from the stack pointer after the prologue.
    StackPointer(i64),
}

#[derive(Clone, Debug)]
pub struct DebugLocal {
    pub name: String,
    pub ty: CType,
    pub storage: Storage,
}

#[derive(Clone, Debug, Default)]
pub struct DebugFunction {
    pub name: String,
    pub size: u64,
    pub sig: Option<FuncSig>,
    pub locals: Vec<DebugLocal>,
}

#[derive(Clone, Debug)]
pub struct DebugGlobal {
    pub name: String,
    pub ty: Option<CType>,
}

#[derive(Clone, Debug, Default)]
pub struct DebugInfo {
    /// `DWARF` or `PDB`.
    pub format: &'static str,
    pub origin: Option<PathBuf>,
    pub functions: BTreeMap<Address, DebugFunction>,
    pub globals: BTreeMap<Address, DebugGlobal>,
    pub types: TypeLibrary,
    pub files: Vec<String>,
    /// Address, file index and line, ordered by address. Line 0 ends a sequence.
    pub lines: Vec<(Address, u32, u32)>,
}

impl DebugInfo {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.globals.is_empty() && self.types.types.is_empty()
    }

    /// Adds what another part of the program says. The first description of something stays.
    pub fn merge(&mut self, other: Self) {
        self.format = other.format;
        for (address, function) in other.functions {
            self.functions.entry(address).or_insert(function);
        }
        for (address, global) in other.globals {
            self.globals.entry(address).or_insert(global);
        }
        for (name, ty) in other.types.types {
            self.types.types.entry(name).or_insert(ty);
        }
        let first = self.files.len() as u32;
        self.files.extend(other.files);
        let lines = other.lines.into_iter();
        self.lines
            .extend(lines.map(|(at, file, line)| (at, file + first, line)));
    }

    pub fn summary(&self) -> String {
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let mut text = format!(
            "{}: {}, {}",
            self.format,
            count(self.functions.len(), "function"),
            count(self.types.types.len(), "type"),
        );
        if let Some(name) = self.origin.as_ref().and_then(|p| p.file_name()) {
            text.push_str(&format!(" from {}", name.to_string_lossy()));
        }
        text
    }

    pub fn location(&self, address: Address) -> Option<SourceLocation> {
        let at = self.lines.partition_point(|&(start, ..)| start <= address);
        let &(_, file, line) = self.lines.get(at.checked_sub(1)?)?;
        (line != 0).then(|| SourceLocation {
            file: self.files.get(file as usize).cloned().unwrap_or_default(),
            line,
        })
    }
}

/// Looks inside the binary, then for the separate files each platform uses.
pub fn find(path: &Path, image: &Image) -> Option<DebugInfo> {
    if let Some(info) = crate::dwarf::from_image(image).filter(|info| !info.is_empty()) {
        return Some(info);
    }
    separate_files(path, image)
        .into_iter()
        .filter(|candidate| candidate.is_file())
        .find_map(|candidate| load(&candidate, image).ok())
}

/// Reads a separate debug file. Fails when it belongs to a different build.
pub fn load(path: &Path, image: &Image) -> CoreResult<DebugInfo> {
    let path = &dsym_binary(path).unwrap_or_else(|| path.to_path_buf());
    let mut head = [0; 24];
    let is_pdb = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut head))
        .is_ok()
        && head.starts_with(b"Microsoft C/C++ MSF 7.00");
    let mut info = if is_pdb {
        crate::pdb::load(path, image)?
    } else {
        crate::dwarf::from_file(path, image)?
    };
    if info.is_empty() {
        return Err(CoreError::LoadFailed(format!(
            "'{}' has no debug information",
            path.display()
        )));
    }
    info.origin = Some(path.clone());
    Ok(info)
}

/// The object file inside a `.dSYM` bundle.
fn dsym_binary(path: &Path) -> Option<PathBuf> {
    let folder = path.join("Contents/Resources/DWARF");
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file())
}

fn separate_files(path: &Path, image: &Image) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let with_suffix = |suffix: &str| {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let folder = path.parent().unwrap_or(Path::new("."));
    if image.is_macho() {
        out.extend(dsym_binary(&with_suffix(".dSYM")));
    } else if image.is_pe() {
        out.push(path.with_extension("pdb"));
        if let Some(recorded) = crate::pdb::recorded_path(image) {
            // Build machines record absolute Windows paths. The file name is what matters here.
            let name = recorded
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&recorded)
                .to_string();
            out.push(folder.join(name));
            out.push(PathBuf::from(recorded));
        }
    } else {
        out.push(with_suffix(".debug"));
        if let Some(name) = crate::dwarf::debug_link(image) {
            out.push(folder.join(&name));
            out.push(folder.join(".debug").join(&name));
        }
        if let Some(id) = image.build_id.as_ref().filter(|id| id.len() > 1) {
            let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
            out.push(PathBuf::from(format!(
                "/usr/lib/debug/.build-id/{}/{}.debug",
                &hex[..2],
                &hex[2..]
            )));
        }
    }
    out
}
