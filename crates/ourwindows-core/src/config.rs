use crate::Result;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    #[serde(rename = "тема", alias = "theme")]
    pub theme: Theme,
    #[serde(
        rename = "интервал_обновления_секунд",
        alias = "refresh_interval_seconds"
    )]
    pub refresh_interval_seconds: u64,
    #[serde(rename = "телеметрия_включена", alias = "telemetry_enabled")]
    pub telemetry_enabled: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    #[serde(rename = "системная", alias = "system")]
    System,
    #[serde(rename = "светлая", alias = "light")]
    Light,
    #[serde(rename = "тёмная", alias = "dark")]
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
    fn config_round_trips_in_russian() {
        let russian_toml = r#"
"тема" = "тёмная"
"интервал_обновления_секунд" = 3
"телеметрия_включена" = false
"#;

        let config: AppConfig = toml::from_str(russian_toml).unwrap();
        assert_eq!(config.theme, Theme::Dark);
        assert_eq!(config.refresh_interval_seconds, 3);
        assert!(!config.telemetry_enabled);

        let serialized = toml::to_string_pretty(&config).unwrap();
        let restored: AppConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(restored, config);
    }

    #[test]
    fn config_accepts_legacy_english_keys() {
        let text = r#"
theme = "dark"
refresh_interval_seconds = 5
telemetry_enabled = false
"#;
        let decoded: AppConfig = toml::from_str(text).unwrap();
        assert_eq!(decoded.theme, Theme::Dark);
        assert_eq!(decoded.refresh_interval_seconds, 5);
    }
}
