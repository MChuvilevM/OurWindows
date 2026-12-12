//! Planned change journal and rollback contracts.
//! This crate intentionally does not apply or revert system changes yet.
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
