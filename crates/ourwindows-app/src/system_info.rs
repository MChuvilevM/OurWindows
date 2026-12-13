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
}

pub fn collect_system_snapshot() -> SystemSnapshot {
    let disks: Vec<DiskSnapshot> = Disks::new_with_refreshed_list()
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
    };

    if let Ok(mut system) = System::new_all() {
        system.refresh_all();

        let total_memory = system.total_memory();
        let used_memory = system.used_memory();
        let memory_usage = if total_memory == 0 {
            0.0
        } else {
            used_memory as f32 / total_memory as f32
        };

        snapshot.cpu_name = system
            .cpus()
            .first()
            .map(|cpu| cpu.brand().to_owned())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Нет данных от системного источника".to_owned());
        snapshot.logical_processors = system.cpus().len();
        snapshot.cpu_usage = system.global_cpu_usage();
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

fn format_bytes(bytes: u64) -> String {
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
    use super::format_bytes;

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512.0 Б");
    }

    #[test]
    fn formats_kibibytes() {
        assert_eq!(format_bytes(1024), "1.0 КиБ");
    }
}
