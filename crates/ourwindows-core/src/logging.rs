use tracing_subscriber::{fmt, EnvFilter};

/// Инициализировать структурированное журналирование для диагностики.
pub fn init_logging() -> Result<(), tracing::subscriber::SetGlobalDefaultError> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing::subscriber::set_global_default(
        fmt().with_env_filter(filter).with_target(true).finish(),
    )
}
