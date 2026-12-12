//! Контракты для независимо разрабатываемых подсистем.
use crate::{OurWindowsError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStatus {
    Planned,
    InDevelopment,
    Available,
}

pub trait OurWindowsModule {
    fn id(&self) -> &'static str;
    fn status(&self) -> ModuleStatus;

    fn initialise(&self) -> Result<()> {
        Err(OurWindowsError::NotImplemented(self.id()))
    }
}
