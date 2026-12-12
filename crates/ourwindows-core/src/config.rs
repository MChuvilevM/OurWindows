use crate::Result;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub theme: Theme,
    pub refresh_interval_seconds: u64,
    pub telemetry_enabled: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            refresh_interval_seconds: 3,
            telemetry_enabled: false,
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        Ok(toml::from_str(&fs::read_to_string(path)?)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AppConfig, Theme};

    #[test]
    fn defaults_are_safe() {
        let config = AppConfig::default();
        assert_eq!(config.theme, Theme::System);
        assert_eq!(config.refresh_interval_seconds, 3);
        assert!(!config.telemetry_enabled);
    }

    #[test]
    fn config_round_trips() {
        let config = AppConfig::default();
        let text = toml::to_string(&config).unwrap();
        let decoded: AppConfig = toml::from_str(&text).unwrap();
        assert_eq!(config, decoded);
    }
}
