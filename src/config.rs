use crate::proxy::Mode;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub provider: String,
    pub mode: Mode,
    pub connect_on_launch: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { provider: "AdGuard DNS".into(), mode: Mode::Doh, connect_on_launch: false }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    // Debug builds keep their own settings and DNS backup, so running one next to the
    // installed app can never "recover" (undo) the installed app's Windows DNS changes.
    let dir = base.join(if cfg!(debug_assertions) { "NunuDNS-dev" } else { "NunuDNS" });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(data_dir().join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(data_dir().join("config.json"), s);
        }
    }
}
