use crate::gpu_info::{self, GpuAdapterSnapshot};
use sysinfo::{Disks, System};

#[derive(Clone, Debug)]
pub struct DiskSnapshot {
    pub name: String,
    pub mount_point: String,
    pub available: String,
    pub total: String,
}

#[derive(Clone, Debug)]
pub struct SystemSnapshot {
    pub os_name: String,
    pub host_name: String,
    pub cpu_name: String,
    pub logical_processors: usize,
    pub cpu_usage: f32,
    pub memory_summary: String,
    pub memory_usage: f32,
    pub memory_usage_text: String,
    pub disks: Vec<DiskSnapshot>,
    pub gpu_adapters: Vec<GpuAdapterSnapshot>,
}

/// Хранит экземпляр System между обновлениями.
///
/// sysinfo рассчитывает загрузку CPU по разнице между последовательными
/// измерениями. Повторное создание System при каждом обновлении сбрасывает
/// эту базу и часто приводит к нулевым или нестабильным показателям.
pub struct SystemMonitor {
    system: Option<System>,
    has_collected_snapshot: bool,
    gpu_adapters: Vec<GpuAdapterSnapshot>,
}

impl SystemMonitor {
    pub fn new() -> Self {
        Self::with_gpu_adapters(Vec::new())
    }

    pub fn with_gpu_adapters(gpu_adapters: Vec<GpuAdapterSnapshot>) -> Self {
        Self {
            system: System::new_all().ok(),
            has_collected_snapshot: false,
            gpu_adapters,
        }
    }

    pub fn collect_snapshot(&mut self) -> SystemSnapshot {
        // Первый System::new_all уже получил начальные данные. Следующие
        // обновления используют тот же экземпляр для корректного расчёта CPU.
        if self.has_collected_snapshot
            && let Some(system) = self.system.as_mut()
        {
            system.refresh_all();
        }
        self.has_collected_snapshot = true;

        let disks = Disks::new_with_refreshed_list()
            .map(|disks| {
                disks
                    .iter()
                    .map(|disk| DiskSnapshot {
                        name: disk.name().to_string_lossy().into_owned(),
                        mount_point: disk.mount_point().to_string_lossy().into_owned(),
                        available: format_bytes(disk.available_space()),
                        total: format_bytes(disk.total_space()),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut snapshot = SystemSnapshot {
            os_name: System::long_os_version()
                .unwrap_or_else(|_| "Версия Windows недоступна".to_owned()),
            host_name: System::host_name()
                .unwrap_or_else(|_| "Имя компьютера недоступно".to_owned()),
            cpu_name: "Нет данных от системного источника".to_owned(),
            logical_processors: 0,
            cpu_usage: 0.0,
            memory_summary: "Нет данных об оперативной памяти".to_owned(),
            memory_usage: 0.0,
            memory_usage_text: "Нет данных".to_owned(),
            disks,
            gpu_adapters: self.gpu_adapters.clone(),
        };

        if let Some(system) = self.system.as_ref() {
            let total_memory = system.total_memory();
            let used_memory = system.used_memory();
            let memory_usage = if total_memory == 0 {
                0.0
            } else {
                (used_memory as f32 / total_memory as f32).clamp(0.0, 1.0)
            };

            snapshot.cpu_name = system
                .cpus()
                .first()
                .map(|cpu| cpu.brand().trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Нет данных от системного источника".to_owned());
            snapshot.logical_processors = system.cpus().len();
            snapshot.cpu_usage = system.global_cpu_usage().clamp(0.0, 100.0);
            snapshot.memory_summary = format!(
                "{} занято из {}",
                format_bytes(used_memory),
                format_bytes(total_memory)
            );
            snapshot.memory_usage = memory_usage;
            snapshot.memory_usage_text = format!("{:.1}% занято", memory_usage * 100.0);
        }

        snapshot
    }
}

impl Default for SystemMonitor {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КиБ", "МиБ", "ГиБ", "ТиБ"];
    let mut value = bytes as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::{SystemMonitor, format_bytes};

    #[test]
    fn formats_zero_bytes() {
        assert_eq!(format_bytes(0), "0.0 Б");
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512.0 Б");
    }

    #[test]
    fn formats_kibibytes() {
        assert_eq!(format_bytes(1024), "1.0 КиБ");
    }

    #[test]
    fn formats_mebibytes() {
        assert_eq!(format_bytes(1024 * 1024), "1.0 МиБ");
    }

    #[test]
    fn formats_gibibytes() {
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 ГиБ");
    }

    #[test]
    fn caps_at_supported_unit_for_large_values() {
        assert!(format_bytes(u64::MAX).ends_with(" ТиБ"));
    }

    #[test]
    fn consecutive_snapshots_keep_resource_metrics_in_valid_ranges() {
        let mut monitor = SystemMonitor::new();

        for _ in 0..2 {
            let snapshot = monitor.collect_snapshot();

            assert!((0.0..=100.0).contains(&snapshot.cpu_usage));
            assert!((0.0..=1.0).contains(&snapshot.memory_usage));
            assert!(snapshot.cpu_usage.is_finite());
            assert!(snapshot.memory_usage.is_finite());
        }
    }
}
