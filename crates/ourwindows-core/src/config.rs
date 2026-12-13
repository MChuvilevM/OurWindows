use crate::{OurWindowsError, Result};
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

        let config: Self = toml::from_str(&fs::read_to_string(path)?)?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if !(1..=60).contains(&self.refresh_interval_seconds) {
            return Err(OurWindowsError::InvalidRefreshInterval(
                self.refresh_interval_seconds,
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AppConfig, Theme};
    use std::{fs, path::PathBuf, time::SystemTime};

    fn temporary_config_path() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        std::env::temp_dir().join(format!(
            "ourwindows-config-{}-{stamp}.toml",
            std::process::id()
        ))
    }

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

    #[test]
    fn config_is_saved_and_loaded_from_disk() {
        let path = temporary_config_path();
        let config = AppConfig {
            theme: Theme::Light,
            refresh_interval_seconds: 10,
            telemetry_enabled: false,
        };

        config.save(&path).unwrap();
        let loaded = AppConfig::load(&path).unwrap();

        assert_eq!(loaded, config);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_config_uses_defaults() {
        let path = temporary_config_path();
        assert_eq!(AppConfig::load(&path).unwrap(), AppConfig::default());
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let path = temporary_config_path()
            .with_extension("nested")
            .join("settings")
            .join("config.toml");
        let config = AppConfig {
            refresh_interval_seconds: 12,
            ..AppConfig::default()
        };

        config.save(&path).unwrap();
        assert_eq!(AppConfig::load(&path).unwrap(), config);

        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_refresh_interval_is_rejected_on_save() {
        let path = temporary_config_path();
        let config = AppConfig {
            refresh_interval_seconds: 0,
            ..AppConfig::default()
        };

        assert!(config.save(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn invalid_refresh_interval_is_rejected_on_load() {
        let path = temporary_config_path();
        fs::write(&path, "\"интервал_обновления_секунд\" = 61").unwrap();

        assert!(AppConfig::load(&path).is_err());
        fs::remove_file(path).unwrap();
    }
}
