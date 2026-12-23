//! Finds programs inside of bundles, and the libraries that programs are linked with.

use std::path::{Path, PathBuf};

use mirage_core::{ArchKind, BinaryInfo};

/// The program inside an `.app`, a `.framework` or another bundle. Other paths stay as they are.
pub fn program(path: &Path) -> PathBuf {
    if !path.is_dir() {
        return path.to_path_buf();
    }
    // Apps keep it in Contents/MacOS, frameworks and iOS apps at the top.
    let info = ["Contents/Info.plist", "Resources/Info.plist", "Info.plist"]
        .into_iter()
        .find_map(|file| std::fs::read_to_string(path.join(file)).ok());
    let named = info.and_then(|text| {
        let (_, rest) = text.split_once("<key>CFBundleExecutable</key>")?;
        let (_, rest) = rest.split_once("<string>")?;
        Some(rest.split_once("</string>")?.0.trim().to_string())
    });
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let folders = [path.join("Contents/MacOS"), path.to_path_buf()];
    for name in named.iter().map(String::as_str).chain([stem.as_ref()]) {
        for folder in &folders {
            let file = folder.join(name);
            if file.is_file() {
                return file;
            }
        }
    }
    let only = std::fs::read_dir(&folders[0]).ok().and_then(|files| {
        let mut files = files.flatten().map(|f| f.path()).filter(|f| f.is_file());
        files.next().filter(|_| files.next().is_none())
    });
    only.unwrap_or_else(|| path.to_path_buf())
}

/// Where a library that a program imports from is on this computer.
pub fn library(info: &BinaryInfo, name: &str) -> Option<PathBuf> {
    let program = Path::new(&info.path);
    let own = program.parent().unwrap_or(Path::new("."));
    let given = Path::new(name);
    let file = given.file_name()?;
    let mut places: Vec<PathBuf> = Vec::new();
    // `@executable_path/../Frameworks/A.framework/A`
    if let Some((start, rest)) = name.split_once('/').filter(|(s, _)| s.starts_with('@')) {
        places.push(own.join(rest));
        if start == "@rpath" {
            for folder in ["../Frameworks", "Frameworks", "../lib", "lib"] {
                places.push(own.join(folder).join(rest));
            }
        }
    } else if given.is_absolute() {
        places.push(given.to_path_buf());
    }
    for folder in ["", "../lib", "lib", "../Frameworks"] {
        places.push(own.join(folder).join(file));
    }
    let triplet = match info.arch {
        ArchKind::X86_64 => "x86_64-linux-gnu",
        ArchKind::X86 => "i386-linux-gnu",
        ArchKind::Aarch64 => "aarch64-linux-gnu",
        ArchKind::Arm => "arm-linux-gnueabihf",
        ArchKind::Riscv64 => "riscv64-linux-gnu",
        _ => "",
    };
    if cfg!(windows) {
        let windows = std::env::var_os("SystemRoot").map_or("C:\\Windows".into(), PathBuf::from);
        let folder = if info.pointer_size == 4 {
            "SysWOW64"
        } else {
            "System32"
        };
        places.push(windows.join(folder).join(file));
    } else {
        for root in ["/usr/local/lib", "/lib", "/usr/lib", "/lib64", "/usr/lib64"] {
            places.push(Path::new(root).join(triplet).join(file));
            places.push(Path::new(root).join(file));
        }
        // Libraries of other computers that a cross compiler brought along.
        places.push(Path::new("/usr").join(triplet).join("lib").join(file));
    }
    places.into_iter().find(|place| place.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_of_a_bundle() {
        let root = crate::paths::data_dir().join("bundles");
        let app = root.join("Shop Demo.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        for name in ["shop", "helper"] {
            std::fs::write(app.join("Contents/MacOS").join(name), b"x").unwrap();
        }
        assert_eq!(program(&app), app);
        let plist = "<dict><key>CFBundleExecutable</key>\n\t<string>shop</string></dict>";
        std::fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        assert_eq!(program(&app), app.join("Contents/MacOS/shop"));

        let framework = root.join("Stack.framework");
        std::fs::create_dir_all(&framework).unwrap();
        std::fs::write(framework.join("Stack"), b"x").unwrap();
        assert_eq!(program(&framework), framework.join("Stack"));
        assert_eq!(program(&framework.join("Stack")), framework.join("Stack"));
    }
}
