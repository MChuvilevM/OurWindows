//! Planned analysis and reversible optimisation engine.
//! No services, registry values, startup entries or security settings are modified here.
use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};
pub struct PerformanceEngine;
impl OurWindowsModule for PerformanceEngine {
    fn id(&self) -> &'static str {
        "performance-engine"
    }
    fn status(&self) -> ModuleStatus {
        ModuleStatus::Planned
    }
}
