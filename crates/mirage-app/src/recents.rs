//! Programs opened before, newest first.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const LIMIT: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    pub path: PathBuf,
    /// Such as `PE 64-bit`.
    pub format: String,
    pub arch: String,
    pub functions: usize,
    pub edits: usize,
    pub size: u64,
    /// Seconds since 1970.
    pub opened: u64,
}

impl Recent {
    pub fn name(&self) -> String {
        file_name(&self.path)
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone, Debug, Default)]
pub struct Recents {
    file: PathBuf,
    pub items: Vec<Recent>,
}

impl Recents {
    pub fn load() -> Self {
        Self::at(crate::paths::data_dir().join("recents.json"))
    }

    fn at(file: PathBuf) -> Self {
        let items = std::fs::read(&file)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok());
        Self {
            file,
            items: items.unwrap_or_default(),
        }
    }

    pub fn add(&mut self, recent: Recent) {
        self.items.retain(|item| item.path != recent.path);
        self.items.insert(0, recent);
        self.items.truncate(LIMIT);
        self.save();
    }

    pub fn remove(&mut self, path: &Path) {
        self.items.retain(|item| item.path != path);
        self.save();
    }

    /// Losing this list is no reason to interrupt anyone.
    fn save(&self) {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(self.file.parent().unwrap_or(Path::new(".")))?;
            let temporary = self.file.with_extension("tmp");
            std::fs::write(&temporary, serde_json::to_vec_pretty(&self.items)?)?;
            std::fs::rename(temporary, &self.file)
        };
        if let Err(err) = write() {
            eprintln!("could not save the recent projects: {err}");
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `just now`, `5 min ago`, `yesterday`, `3 weeks ago`.
pub fn ago(then: u64, now: u64) -> String {
    let seconds = now.saturating_sub(then);
    let count = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => count(seconds / 3600, "hour"),
        86_400..172_800 => "yesterday".into(),
        172_800..1_209_600 => count(seconds / 86_400, "day"),
        1_209_600..5_184_000 => count(seconds / 604_800, "week"),
        _ => count(seconds / 2_592_000, "month"),
    }
}

pub fn file_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.),
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_first() {
        let file = std::env::temp_dir().join(format!("mirage-recents-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let recent = |name: &str, opened| Recent {
            path: name.into(),
            format: "ELF 64-bit".into(),
            arch: "x86-64".into(),
            functions: 3,
            edits: 0,
            size: 10,
            opened,
        };
        let mut recents = Recents::at(file.clone());
        for (n, name) in ["a", "b", "a"].iter().enumerate() {
            recents.add(recent(name, n as u64));
        }
        let names: Vec<_> = Recents::at(file.clone())
            .items
            .iter()
            .map(Recent::name)
            .collect();
        assert_eq!(names, ["a", "b"]);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn describes_time_and_size() {
        assert_eq!(ago(100, 130), "just now");
        assert_eq!(ago(0, 7200), "2 hours ago");
        assert_eq!(ago(0, 100_000), "yesterday");
        assert_eq!(ago(0, 86_400 * 15), "2 weeks ago");
        assert_eq!(file_size(2048), "2 KB");
    }
}
