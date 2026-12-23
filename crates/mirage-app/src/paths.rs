//! Per-user locations, resolved with each platform's own conventions.

use std::path::{Path, PathBuf};

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn home() -> PathBuf {
    if cfg!(windows) {
        var("USERPROFILE").or_else(|| var("HOME"))
    } else {
        var("HOME")
    }
    .unwrap_or_else(std::env::temp_dir)
}

/// Settings, recent projects and fallback databases.
pub fn data_dir() -> PathBuf {
    // Tests stay away from the projects and settings of whoever runs them.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("mirage-test-{}", std::process::id()));
    }
    if let Some(dir) = var("MIRAGE_DATA_DIR") {
        return dir;
    }
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/Mirage")
    } else if cfg!(windows) {
        var("APPDATA")
            .unwrap_or_else(|| home().join("AppData/Roaming"))
            .join("Mirage")
    } else {
        var("XDG_DATA_HOME")
            .unwrap_or_else(|| home().join(".local/share"))
            .join("mirage")
    }
}

/// The sample binary shipped next to the executable, or in the bundle's resources on macOS.
pub fn bundled_sample() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join("../Resources/series.bin"),
        dir.join("series.bin"),
        dir.join("../share/mirage/series.bin"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// A path as people type or paste it: `~/a.out`, or in quotes.
pub fn expand(text: &str) -> PathBuf {
    let text = text.trim().trim_matches(['"', '\'']);
    match text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        Some(rest) => home().join(rest),
        None => PathBuf::from(text),
    }
}

/// `~/Downloads/a.out` instead of the full path when the file is below the home directory.
pub fn display(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}
