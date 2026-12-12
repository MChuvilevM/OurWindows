use thiserror::Error;
#[derive(Debug, Error)]
pub enum OurWindowsError {
    #[error("configuration I/O failed: {0}")]
    ConfigIo(#[from] std::io::Error),
    #[error("configuration parse failed: {0}")]
    ConfigParse(#[from] toml::de::Error),
    #[error("configuration serialisation failed: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),
    #[error("operation is not implemented: {0}")]
    NotImplemented(&'static str),
}
pub type Result<T> = std::result::Result<T, OurWindowsError>;
