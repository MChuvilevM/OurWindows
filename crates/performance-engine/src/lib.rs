//! Запланированный модуль анализа системы и обратимой оптимизации.
//! Этот crate пока не изменяет службы, параметры реестра, автозагрузку или настройки защиты Windows.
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
