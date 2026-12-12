//! Shared application infrastructure and module contracts.
pub mod config;
pub mod error;
pub mod logging;
pub mod modules;
pub use error::{OurWindowsError, Result};
