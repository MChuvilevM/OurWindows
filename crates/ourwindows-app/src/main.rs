#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod gpu_info;
mod system_info;

use eframe::egui;
use ourwindows_core::config::AppConfig;
use std::path::PathBuf;
use system_info::{SystemMonitor, SystemSnapshot};

struct OurWindowsApp {
    snapshot: SystemSnapshot,
    system_monitor: SystemMonitor,
    refreshed_at: std::time::Instant,
    page: Page,
    config: AppConfig,
    config_path: PathBuf,
    settings_message: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Settings,
    Optimisation,
    IsoBuilder,
    Benchmarks,
    Recovery,
}

impl Default for OurWindowsApp {
    fn default() -> Self {
        let config_path = config_path();
        let (config, settings_message) = match AppConfig::load(&config_path) {
            Ok(config) => (config, None),
            Err(error) => (
                AppConfig::default(),
                Some(format!(
                    "Не удалось загрузить настройки: {error}. Используются значения по умолчанию."
                )),
            ),
        };

        let gpu_adapters = gpu_info::enumerate_adapters();
        let mut system_monitor = SystemMonitor::with_gpu_adapters(gpu_adapters);
        let snapshot = system_monitor.collect_snapshot();

        Self {
            snapshot,
            system_monitor,
            refreshed_at: std::time::Instant::now(),
            page: Page::Overview,
            config,
            config_path,
            settings_message,
        }
    }
}

impl eframe::App for OurWindowsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let refresh_interval = self.config.refresh_interval_seconds.clamp(1, 60);
        if self.refreshed_at.elapsed() >= std::time::Duration::from_secs(refresh_interval) {
            self.snapshot = self.system_monitor.collect_snapshot();
            self.refreshed_at = std::time::Instant::now();
        }

        egui::Panel::top("header").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("OurWindows");
                ui.label("Управление системой Windows");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label("ОСНОВА ПРОЕКТА | 0.1.0");
                });
            });
        });

        egui::Panel::left("navigation")
            .resizable(false)
            .default_size(190.0)
            .show(ui, |ui| {
                ui.add_space(12.0);
                ui.heading("Разделы");
                ui.separator();

                for (page, title) in [
                    (Page::Overview, "Обзор системы"),
                    (Page::Settings, "Настройки"),
                    (Page::Optimisation, "Оптимизация"),
                    (Page::IsoBuilder, "Сборка ISO"),
                    (Page::Benchmarks, "Тестирование"),
                    (Page::Recovery, "Восстановление"),
                ] {
                    if ui.selectable_label(self.page == page, title).clicked() {
                        self.page = page;
                    }
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label("Системные настройки не изменяются без отдельного действия.");
                });
            });

        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Overview => self.show_overview(ui),
            Page::Settings => self.show_settings(ui),
            Page::Optimisation => planned(
                ui,
                "Модуль оптимизации",
                "Анализ служб, автозагрузки, схем электропитания и обратимые профили пока не реализованы. Изменение настроек недоступно.",
            ),
            Page::IsoBuilder => planned(
                ui,
                "Создание образа Windows",
                "Выбор официального ISO пользователя, проверка целостности и обслуживание через DISM пока не реализованы. Эта версия не изменяет образы.",
            ),
            Page::Benchmarks => planned(
                ui,
                "Тестирование производительности",
                "Сбор реальных показателей и сравнение результатов до и после оптимизации пока не реализованы. Фиктивные результаты не отображаются.",
            ),
            Page::Recovery => planned(
                ui,
                "Восстановление системы",
                "Журнал изменений и механизм отката пока не реализованы. Эта версия не изменяет системные настройки.",
            ),
        });

        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
}

impl OurWindowsApp {
    fn show_overview(&self, ui: &mut egui::Ui) {
        ui.heading("Сведения о компьютере");
        ui.label(format!(
            "Только чтение | обновление каждые {} сек.",
            self.config.refresh_interval_seconds
        ));
        ui.add_space(12.0);

        egui::Grid::new("system_facts")
            .num_columns(2)
            .spacing([24.0, 12.0])
            .show(ui, |ui| {
                fact(ui, "Операционная система", &self.snapshot.os_name);
                fact(ui, "Имя компьютера", &self.snapshot.host_name);
                fact(ui, "Процессор", &self.snapshot.cpu_name);
                fact(
                    ui,
                    "Логические процессоры",
                    &self.snapshot.logical_processors.to_string(),
                );
                fact(ui, "Оперативная память", &self.snapshot.memory_summary);
                if self.snapshot.gpu_adapters.is_empty() {
                    fact(ui, "Видеокарта", "Графические адаптеры не обнаружены");
                } else {
                    ui.strong("Видеокарта");
                    ui.vertical(|ui| {
                        for adapter in &self.snapshot.gpu_adapters {
                            ui.group(|ui| {
                                ui.strong(&adapter.name);

                                let mut details = Vec::new();
                                if adapter.is_primary == Some(true) {
                                    details.push("основной адаптер");
                                }
                                if adapter.is_attached_to_desktop == Some(true) {
                                    details.push("подключён к рабочему столу");
                                }
                                if adapter.is_software == Some(true) {
                                    details.push("программный адаптер");
                                }
                                if !details.is_empty() {
                                    ui.small(details.join(" | "));
                                }

                                if let (Some(vendor_id), Some(device_id)) =
                                    (adapter.vendor_id, adapter.device_id)
                                {
                                    ui.small(format!("PCI: {vendor_id:04X}:{device_id:04X}"));
                                }
                                if let Some(memory) = adapter.dedicated_video_memory {
                                    ui.label(format!(
                                        "Выделенная видеопамять: {}",
                                        gpu_info::format_memory(memory)
                                    ));
                                }
                                if let Some(memory) = adapter.dedicated_system_memory
                                    && memory > 0
                                {
                                    ui.label(format!(
                                        "Выделенная системная память: {}",
                                        gpu_info::format_memory(memory)
                                    ));
                                }
                                if let Some(memory) = adapter.shared_system_memory {
                                    ui.label(format!(
                                        "Максимум общей системной памяти: {}",
                                        gpu_info::format_memory(memory)
                                    ));
                                }
                            });
                        }
                    });
                    ui.end_row();
                }
            });

        ui.add_space(18.0);
        ui.heading("Накопители");

        if self.snapshot.disks.is_empty() {
            ui.label("Нет данных о накопителях или источник информации недоступен.");
        } else {
            for disk in &self.snapshot.disks {
                ui.group(|ui| {
                    ui.strong(&disk.name);
                    ui.label(format!(
                        "{} | свободно {} из {}",
                        disk.mount_point, disk.available, disk.total
                    ));
                });
            }
        }

        ui.add_space(18.0);
        ui.label("Текущая загрузка ресурсов");
        ui.add(
            egui::ProgressBar::new(self.snapshot.cpu_usage / 100.0)
                .text(format!("Процессор: {:.1}%", self.snapshot.cpu_usage)),
        );
        ui.add(
            egui::ProgressBar::new(self.snapshot.memory_usage)
                .text(format!("Память: {}", self.snapshot.memory_usage_text)),
        );
    }

    fn show_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Настройки приложения");
        ui.label("Параметры сохраняются в конфигурационный файл пользователя.");
        ui.add_space(12.0);

        ui.add(
            egui::Slider::new(&mut self.config.refresh_interval_seconds, 1..=60)
                .text("Интервал обновления (сек.)"),
        );

        ui.add_space(12.0);
        if ui.button("Сохранить настройки").clicked() {
            self.settings_message = Some(match self.config.save(&self.config_path) {
                Ok(()) => "Настройки сохранены.".to_owned(),
                Err(error) => format!("Не удалось сохранить настройки: {error}"),
            });
        }

        if let Some(message) = &self.settings_message {
            ui.add_space(8.0);
            ui.label(message);
        }

        ui.add_space(16.0);
        ui.label(format!("Файл настроек: {}", self.config_path.display()));
        ui.label("Телеметрия отключена по умолчанию и в этой версии не отправляется.");
    }
}

fn config_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data)
            .join("OurWindows")
            .join("config.toml");
    }

    if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(config_home)
            .join("ourwindows")
            .join("config.toml");
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);

    home.join(".config").join("ourwindows").join("config.toml")
}

fn fact(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.strong(label);
    ui.label(value);
    ui.end_row();
}

fn planned(ui: &mut egui::Ui, title: &str, description: &str) {
    ui.heading(title);
    ui.add_space(8.0);
    ui.label(description);
    ui.add_space(12.0);
    ui.colored_label(
        egui::Color32::LIGHT_BLUE,
        "ЗАПЛАНИРОВАНО | Пока не реализовано",
    );
}

fn main() -> eframe::Result<()> {
    let _ = ourwindows_core::logging::init_logging();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([800.0, 560.0])
            .with_title("OurWindows"),
        ..Default::default()
    };

    eframe::run_native(
        "OurWindows",
        options,
        Box::new(|_cc| Ok(Box::new(OurWindowsApp::default()))),
    )
}
