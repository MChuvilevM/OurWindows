//! Запланированный модуль обслуживания официальных образов Windows, предоставленных пользователем.
//! Этот crate пока не загружает, не изменяет и не распространяет образы Windows.
use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};

pub struct IsoBuilder;

impl OurWindowsModule for IsoBuilder {
    fn id(&self) -> &'static str {
        "iso-builder"
    }

    fn status(&self) -> ModuleStatus {
        ModuleStatus::Planned
    }
}
