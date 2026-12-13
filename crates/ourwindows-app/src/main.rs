#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod gpu_info;
mod system_info;

use eframe::egui;
use iso_builder::{
    BuildProgress, BuildStage, IsoBuildPlan, IsoBuildReport, IsoInspection, build_iso,
    find_oscdimg, inspect_iso,
};
use ourwindows_core::config::AppConfig;
use performance_engine::{
    PowerPlanChange, PowerScheme, apply_power_scheme, discard_power_plan_change,
    list_power_schemes, pending_power_plan_change, rollback_power_scheme,
};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Instant,
};
use system_info::{SystemMonitor, SystemSnapshot};

struct OurWindowsApp {
    snapshot: SystemSnapshot,
    system_monitor: SystemMonitor,
    refreshed_at: std::time::Instant,
    page: Page,
    config: AppConfig,
    config_path: PathBuf,
    settings_message: Option<String>,
    power_schemes: Vec<PowerScheme>,
    selected_power_scheme: Option<String>,
    power_engine_error: Option<String>,
    power_status_message: Option<String>,
    pending_power_action: Option<PendingPowerAction>,
    power_plan_journal_path: PathBuf,
    rollback_change: Option<PowerPlanChange>,
    iso_source_path: String,
    iso_workspace_path: String,
    iso_output_path: String,
    iso_oscdimg_path: String,
    iso_inspection: Option<IsoInspection>,
    iso_selected_image_indices: Vec<u32>,
    iso_status_message: Option<String>,
    iso_progress: Option<BuildProgress>,
    iso_build_report: Option<IsoBuildReport>,
    iso_worker_rx: Option<Receiver<IsoWorkerMessage>>,
    iso_worker_running: bool,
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

#[derive(Clone)]
enum PendingPowerAction {
    Apply(String),
    Rollback,
    DiscardRollback,
}

enum IsoWorkerMessage {
    Inspected(Result<IsoInspection, String>),
    Progress(BuildProgress),
    Built(Result<IsoBuildReport, String>),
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

        let power_plan_journal_path = config_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("power-plan-rollback.toml");
        let (power_schemes, power_engine_error) = match list_power_schemes() {
            Ok(schemes) => (schemes, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let selected_power_scheme = power_schemes
            .iter()
            .find(|scheme| scheme.is_active)
            .map(|scheme| scheme.id.clone());
        let (rollback_change, journal_error) =
            match pending_power_plan_change(&power_plan_journal_path) {
                Ok(change) => (change, None),
                Err(error) => (None, Some(error.to_string())),
            };

        Self {
            snapshot,
            system_monitor,
            refreshed_at: std::time::Instant::now(),
            page: Page::Overview,
            config,
            config_path,
            settings_message,
            power_schemes,
            selected_power_scheme,
            power_engine_error: power_engine_error.or(journal_error),
            power_status_message: None,
            pending_power_action: None,
            power_plan_journal_path,
            rollback_change,
            iso_source_path: String::new(),
            iso_workspace_path: String::new(),
            iso_output_path: String::new(),
            iso_oscdimg_path: find_oscdimg()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            iso_inspection: None,
            iso_selected_image_indices: Vec::new(),
            iso_status_message: None,
            iso_progress: None,
            iso_build_report: None,
            iso_worker_rx: None,
            iso_worker_running: false,
        }
    }
}

impl eframe::App for OurWindowsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_iso_worker();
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
            Page::Optimisation => self.show_optimisation(ui),
            Page::IsoBuilder => self.show_iso_builder(ui),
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

    fn show_optimisation(&mut self, ui: &mut egui::Ui) {
        ui.heading("Оптимизация системы");
        ui.label("Первый доступный инструмент: выбор встроенной схемы электропитания Windows.");
        ui.label("OurWindows не меняет параметры схем, службы, реестр или настройки защиты.");
        ui.add_space(12.0);

        if let Some(error) = &self.power_engine_error {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                format!("Не удалось получить данные: {error}"),
            );
        }

        let active_scheme = self.power_schemes.iter().find(|scheme| scheme.is_active);
        if let Some(active) = active_scheme {
            ui.group(|ui| {
                ui.strong("Активная схема");
                ui.label(&active.name);
                ui.small(&active.id);
            });
        } else if self.power_engine_error.is_none() {
            ui.label("Windows не вернула активную схему электропитания.");
        }

        ui.add_space(12.0);
        ui.heading("Доступные схемы");
        if self.power_schemes.is_empty() {
            ui.label("Список схем электропитания недоступен.");
        } else {
            let selected_name = self
                .selected_power_scheme
                .as_deref()
                .and_then(|id| self.power_schemes.iter().find(|scheme| scheme.id == id))
                .map(|scheme| scheme.name.clone())
                .unwrap_or_else(|| "Выберите схему".to_owned());

            egui::ComboBox::from_label("Схема электропитания")
                .selected_text(selected_name)
                .show_ui(ui, |ui| {
                    for scheme in &self.power_schemes {
                        let label = if scheme.is_active {
                            format!("{} (активна)", scheme.name)
                        } else {
                            scheme.name.clone()
                        };
                        ui.selectable_value(
                            &mut self.selected_power_scheme,
                            Some(scheme.id.clone()),
                            label,
                        );
                    }
                });

            let can_apply = self
                .selected_power_scheme
                .as_deref()
                .is_some_and(|selected| {
                    self.power_schemes
                        .iter()
                        .any(|scheme| scheme.id.eq_ignore_ascii_case(selected) && !scheme.is_active)
                })
                && self.rollback_change.is_none()
                && self.power_engine_error.is_none();

            if ui
                .add_enabled(can_apply, egui::Button::new("Применить схему"))
                .clicked()
                && let Some(selected) = self.selected_power_scheme.clone()
            {
                self.pending_power_action = Some(PendingPowerAction::Apply(selected));
            }
        }

        if let Some(change) = &self.rollback_change {
            let active_id = self
                .power_schemes
                .iter()
                .find(|scheme| scheme.is_active)
                .map(|scheme| scheme.id.as_str());
            let rollback_conflict = active_id.is_some_and(|active| {
                !active.eq_ignore_ascii_case(&change.applied_scheme)
                    && !active.eq_ignore_ascii_case(&change.previous_scheme)
            });

            ui.add_space(10.0);
            ui.group(|ui| {
                if rollback_conflict {
                    ui.strong("Запись отката устарела");
                    ui.label("Текущую схему выбрал пользователь или другая программа. OurWindows не будет менять её автоматически.");
                    if ui.button("Удалить только запись отката").clicked() {
                        self.pending_power_action = Some(PendingPowerAction::DiscardRollback);
                    }
                } else {
                    ui.strong("Доступен возврат к предыдущей схеме");
                    ui.label("Исходная схема сохранена в журнале OurWindows.");
                    ui.label("Откат будет выполнен только если активной остаётся схема, установленная приложением.");
                    if ui.button("Вернуть предыдущую схему").clicked() {
                        self.pending_power_action = Some(PendingPowerAction::Rollback);
                    }
                }
            });
        }

        if let Some(message) = &self.power_status_message {
            ui.add_space(10.0);
            ui.label(message);
        }

        ui.add_space(16.0);
        ui.separator();
        ui.small("На этом этапе доступны только существующие схемы Windows. Настройка служб и автозагрузки будет добавляться отдельными обратимыми операциями.");

        if let Some(action) = self.pending_power_action.clone() {
            let mut confirm = false;
            let mut cancel = false;
            egui::Window::new("Подтверждение изменения")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    match &action {
                        PendingPowerAction::Apply(id) => {
                            let target = self.power_schemes.iter().find(|scheme| scheme.id == *id);
                            let current = self.power_schemes.iter().find(|scheme| scheme.is_active);
                            ui.label("Будет изменена только активная схема электропитания Windows.");
                            if let Some(current) = current {
                                ui.label(format!("Сейчас: {}", current.name));
                            }
                            if let Some(target) = target {
                                ui.label(format!("Новая схема: {}", target.name));
                            }
                            ui.label("Исходная схема будет сохранена для последующего возврата.");
                        }
                        PendingPowerAction::Rollback => {
                            ui.label("OurWindows вернёт схему, которая была активна до последнего переключения.");
                            ui.label("Если схему уже изменили вручную или другой программой, откат будет остановлен.");
                        }
                        PendingPowerAction::DiscardRollback => {
                            ui.label("Будет удалена только запись, необходимая для автоматического отката.");
                            ui.label("Текущая схема электропитания Windows не изменится.");
                        }
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Отмена").clicked() {
                            cancel = true;
                        }
                        if ui.button("Подтвердить").clicked() {
                            confirm = true;
                        }
                    });
                });

            if cancel {
                self.pending_power_action = None;
            } else if confirm {
                self.pending_power_action = None;
                self.confirm_power_action(action);
            }
        }
    }

    fn confirm_power_action(&mut self, action: PendingPowerAction) {
        self.power_status_message = None;
        match action {
            PendingPowerAction::Apply(scheme_id) => {
                match apply_power_scheme(&scheme_id, &self.power_plan_journal_path) {
                    Ok(change) => {
                        self.power_status_message = Some(
                            "Схема электропитания изменена. Исходная схема сохранена для отката."
                                .to_owned(),
                        );
                        self.rollback_change = Some(change);
                    }
                    Err(error) => {
                        self.power_status_message =
                            Some(format!("Не удалось изменить схему: {error}"));
                    }
                }
            }
            PendingPowerAction::Rollback => {
                match rollback_power_scheme(&self.power_plan_journal_path) {
                    Ok(()) => {
                        self.power_status_message =
                            Some("Предыдущая схема электропитания восстановлена.".to_owned());
                        self.rollback_change = None;
                    }
                    Err(error) => {
                        self.power_status_message =
                            Some(format!("Не удалось выполнить откат: {error}"));
                    }
                }
            }
            PendingPowerAction::DiscardRollback => {
                match discard_power_plan_change(&self.power_plan_journal_path) {
                    Ok(()) => {
                        self.power_status_message = Some(
                            "Устаревшая запись отката удалена. Схема Windows не менялась."
                                .to_owned(),
                        );
                        self.rollback_change = None;
                    }
                    Err(error) => {
                        self.power_status_message =
                            Some(format!("Не удалось удалить запись отката: {error}"));
                    }
                }
            }
        }

        self.refresh_power_schemes();
    }

    fn refresh_power_schemes(&mut self) {
        match list_power_schemes() {
            Ok(schemes) => {
                self.selected_power_scheme = schemes
                    .iter()
                    .find(|scheme| scheme.is_active)
                    .map(|scheme| scheme.id.clone());
                self.power_schemes = schemes;
                self.power_engine_error = None;
            }
            Err(error) => {
                self.power_engine_error = Some(error.to_string());
            }
        }

        match pending_power_plan_change(&self.power_plan_journal_path) {
            Ok(change) => self.rollback_change = change,
            Err(error) => self.power_engine_error = Some(error.to_string()),
        }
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
