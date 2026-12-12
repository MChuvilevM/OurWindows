//! Запланированный модуль реальных измерений и сравнения результатов до и после изменений.
//! Недоступные показатели должны оставаться недоступными: вымышленные результаты запрещены.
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
