//! Запланированный журнал изменений системы и механизм отката.
//! Этот crate пока не применяет и не отменяет системные изменения.
use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};

pub struct RecoverySystem;

impl OurWindowsModule for RecoverySystem {
    fn id(&self) -> &'static str {
        "recovery-system"
    }

    fn status(&self) -> ModuleStatus {
        ModuleStatus::Planned
    }
}
