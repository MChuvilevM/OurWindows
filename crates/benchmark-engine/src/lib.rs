//! Planned real measurement and before/after comparison engine.
//! Unsupported metrics remain unavailable; synthetic results are forbidden.
use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};
pub struct BenchmarkEngine;
impl OurWindowsModule for BenchmarkEngine {
    fn id(&self) -> &'static str {
        "benchmark-engine"
    }
    fn status(&self) -> ModuleStatus {
        ModuleStatus::Planned
    }
}
