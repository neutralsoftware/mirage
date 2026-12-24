//! What the user prefers, in one small file.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::Provider;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub vim: bool,
    /// Index into `Provider::ALL`.
    pub provider: usize,
    pub models: [String; 3],
    /// How long the models think. Empty leaves it to them.
    pub efforts: [String; 3],
    pub appearance: crate::theme::Appearance,
    /// Font size of code, in pixels.
    pub code_size: f32,
    pub show_bytes: bool,
    /// The desktop shines through the window.
    pub glass: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            vim: true,
            provider: 0,
            models: Default::default(),
            efforts: Default::default(),
            appearance: Default::default(),
            code_size: 12.,
            show_bytes: false,
            glass: cfg!(target_os = "macos"),
        }
    }
}

fn path() -> PathBuf {
    crate::paths::data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let mut settings: Self = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        settings.provider = settings.provider.min(Provider::ALL.len() - 1);
        settings
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = path();
        std::fs::create_dir_all(crate::paths::data_dir())?;
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, path)
    }

    pub fn provider(&self) -> Provider {
        Provider::ALL[self.provider]
    }

    pub fn model(&self) -> &str {
        self.models[self.provider].trim()
    }

    pub fn effort(&self) -> &str {
        self.efforts[self.provider].trim()
    }
}
