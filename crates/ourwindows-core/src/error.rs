use thiserror::Error;

#[derive(Debug, Error)]
pub enum OurWindowsError {
    #[error("ошибка чтения или записи конфигурации: {0}")]
    ConfigIo(#[from] std::io::Error),
    #[error("не удалось разобрать файл конфигурации: {0}")]
    ConfigParse(#[from] toml::de::Error),
    #[error("не удалось сохранить конфигурацию: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),
    #[error("интервал обновления должен быть от 1 до 60 секунд, получено: {0}")]
    InvalidRefreshInterval(u64),
    #[error("операция пока не реализована: {0}")]
    NotImplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, OurWindowsError>;
