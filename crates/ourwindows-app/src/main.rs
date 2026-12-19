#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod gpu_info;
mod iso_discovery;
mod system_info;

use eframe::egui;
use iso_builder::{
    APPX_REMOVAL_OPTIONS, BuildProgress, BuildStage, IsoBuildPlan, IsoBuildReport, IsoInspection,
    WINDOWS_FEATURE_OPTIONS, build_iso, find_oscdimg, inspect_iso,
};
use iso_discovery::{
    DiscoveryEvent, DiscoverySummary, DriveKind, IsoCandidate, ScanRoot, discover_iso_images,
};
use ourwindows_core::config::AppConfig;
use performance_engine::{
    PowerPlanChange, PowerScheme, apply_power_scheme, discard_power_plan_change,
    list_power_schemes, pending_power_plan_change, rollback_power_scheme,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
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
    iso_laptop_profile: bool,
    iso_oscdimg_path: String,
    iso_inspection: Option<IsoInspection>,
    iso_selected_image_indices: Vec<u32>,
    iso_appx_removal_families: Vec<String>,
    iso_feature_disable_names: Vec<String>,
    iso_driver_directory: String,
    iso_update_manifest: String,
    iso_status_message: Option<String>,
    iso_progress: Option<BuildProgress>,
    iso_build_report: Option<IsoBuildReport>,
    iso_worker_rx: Option<Receiver<IsoWorkerMessage>>,
    iso_worker_running: bool,
    auto_inspect_iso: bool,
    close_after_elevation: bool,
    iso_candidates: Vec<IsoCandidate>,
    iso_discovery_roots: Vec<ScanRoot>,
    iso_discovery_rx: Option<Receiver<DiscoveryEvent>>,
    iso_discovery_cancel: Arc<AtomicBool>,
    iso_discovery_running: bool,
    iso_discovery_started: bool,
    iso_discovery_filter: String,
    iso_discovery_summary: Option<DiscoverySummary>,
    iso_discovery_progress: Option<(PathBuf, u64, u64, u64)>,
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

#[derive(Clone, Copy)]
enum IsoPickerKind {
    SourceIso,
    Workspace,
    OutputIso,
    Oscdimg,
    DriverDirectory,
    UpdateManifest,
}

enum IsoWorkerMessage {
    Picked(IsoPickerKind, Result<Option<PathBuf>, String>),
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
            iso_laptop_profile: false,
            iso_oscdimg_path: find_oscdimg()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
            iso_inspection: None,
            iso_selected_image_indices: Vec::new(),
            iso_appx_removal_families: Vec::new(),
            iso_feature_disable_names: Vec::new(),
            iso_driver_directory: String::new(),
            iso_update_manifest: String::new(),
            iso_status_message: None,
            iso_progress: None,
            iso_build_report: None,
            iso_worker_rx: None,
            iso_worker_running: false,
            auto_inspect_iso: false,
            close_after_elevation: false,
            iso_candidates: Vec::new(),
            iso_discovery_roots: Vec::new(),
            iso_discovery_rx: None,
            iso_discovery_cancel: Arc::new(AtomicBool::new(false)),
            iso_discovery_running: false,
            iso_discovery_started: false,
            iso_discovery_filter: String::new(),
            iso_discovery_summary: None,
            iso_discovery_progress: None,
        }
    }
}

impl eframe::App for OurWindowsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.auto_inspect_iso {
            self.auto_inspect_iso = false;
            self.start_iso_inspection();
        }
        self.poll_iso_worker();
        self.poll_iso_discovery();
        if self.close_after_elevation {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.page == Page::IsoBuilder && !self.iso_discovery_started {
            self.start_iso_discovery();
        }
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
                        if page == Page::IsoBuilder {
                            self.start_iso_discovery();
                        }
                    }
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label("Системные настройки не изменяются без отдельного действия.");
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("main_content_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| match self.page {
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
        });

        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
}

impl OurWindowsApp {
    fn start_iso_discovery(&mut self) {
        if self.iso_discovery_running {
            return;
        }

        self.iso_discovery_cancel.store(false, Ordering::Relaxed);
        self.iso_discovery_started = true;
        self.iso_candidates.clear();
        self.iso_discovery_roots.clear();
        self.iso_discovery_summary = None;
        self.iso_discovery_progress = None;

        let (sender, receiver) = mpsc::channel();
        self.iso_discovery_rx = Some(receiver);
        self.iso_discovery_running = true;

        let cancel = Arc::clone(&self.iso_discovery_cancel);
        thread::spawn(move || {
            discover_iso_images(&cancel, |event| {
                let _ = sender.send(event);
            });
        });
    }

    fn cancel_iso_discovery(&mut self) {
        self.iso_discovery_cancel.store(true, Ordering::Relaxed);
    }

    fn poll_iso_discovery(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;

        if let Some(receiver) = self.iso_discovery_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        for event in events {
            match event {
                DiscoveryEvent::Started { roots } => {
                    self.iso_discovery_roots = roots;
                }
                DiscoveryEvent::Found(candidate) => {
                    self.iso_candidates.push(candidate);
                }
                DiscoveryEvent::Progress {
                    current_root,
                    directories_scanned,
                    entries_checked,
                    inaccessible_entries,
                } => {
                    self.iso_discovery_progress = Some((
                        current_root,
                        directories_scanned,
                        entries_checked,
                        inaccessible_entries,
                    ));
                }
                DiscoveryEvent::Completed(summary) => {
                    self.iso_candidates.sort_by(|left, right| {
                        left.drive_kind
                            .sort_order()
                            .cmp(&right.drive_kind.sort_order())
                            .then_with(|| left.path.file_name().cmp(&right.path.file_name()))
                            .then_with(|| left.path.cmp(&right.path))
                    });
                    self.iso_discovery_summary = Some(summary);
                    self.iso_discovery_running = false;
                }
            }
        }

        if disconnected && self.iso_discovery_running {
            self.iso_discovery_running = false;
        }

        if !self.iso_discovery_running {
            self.iso_discovery_rx = None;
        }
    }

    fn show_iso_discovery_panel(&mut self, ui: &mut egui::Ui) {
        let dark_mode = ui.visuals().dark_mode;
        let panel_fill = if dark_mode {
            egui::Color32::from_rgb(24, 29, 40)
        } else {
            egui::Color32::from_rgb(238, 243, 251)
        };
        let panel_stroke = if dark_mode {
            egui::Color32::from_rgb(52, 65, 88)
        } else {
            egui::Color32::from_rgb(184, 199, 220)
        };
        let muted = if dark_mode {
            egui::Color32::from_rgb(166, 178, 197)
        } else {
            egui::Color32::from_rgb(91, 105, 126)
        };
        let mut selected_path = None;
        let mut open_manual_picker = false;

        egui::Frame::group(ui.style())
            .fill(panel_fill)
            .stroke(egui::Stroke::new(1.0, panel_stroke))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.heading("БИБЛИОТЕКА ISO");
                        ui.label(
                            egui::RichText::new(
                                "Найденные образы Windows на компьютере и подключённых накопителях",
                            )
                            .color(muted),
                        );
                    });

                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui
                                .add_enabled(
                                    !self.iso_worker_running,
                                    egui::Button::new("Выбрать файл вручную")
                                        .min_size(egui::vec2(170.0, 34.0)),
                                )
                                .clicked()
                            {
                                open_manual_picker = true;
                            }

                            if self.iso_discovery_running {
                                if ui.button("Остановить поиск").clicked() {
                                    self.cancel_iso_discovery();
                                }
                                ui.spinner();
                            } else if ui.button("Обновить").clicked() {
                                self.start_iso_discovery();
                            }
                        },
                    );
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let count = self.iso_candidates.len();
                    let total_size = self
                        .iso_candidates
                        .iter()
                        .fold(0_u64, |sum, item| sum.saturating_add(item.size_bytes));
                    ui.colored_label(
                        egui::Color32::from_rgb(73, 202, 168),
                        format!("● {count} образов"),
                    );
                    ui.label(format!("Общий размер: {}", format_size(total_size)));
                    if self.iso_discovery_running {
                        ui.colored_label(
                            egui::Color32::from_rgb(98, 169, 255),
                            "Поиск выполняется",
                        );
                    } else if self.iso_discovery_summary.is_some() {
                        ui.colored_label(
                            egui::Color32::from_rgb(73, 202, 168),
                            "Поиск завершён",
                        );
                    }
                });

                if !self.iso_discovery_roots.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("Диски:").color(muted));
                        for root in &self.iso_discovery_roots {
                            let (label, accent) = match root.kind {
                                DriveKind::Fixed => (
                                    format!("{} ПК", root.path.display()),
                                    egui::Color32::from_rgb(98, 169, 255),
                                ),
                                DriveKind::Removable => (
                                    format!("{} USB", root.path.display()),
                                    egui::Color32::from_rgb(73, 202, 168),
                                ),
                            };
                            ui.colored_label(accent, label);
                        }
                    });
                }

                if let Some((root, directories, entries, inaccessible)) =
                    &self.iso_discovery_progress
                {
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(format!(
                            "Сканируется {} · папок: {} · файлов и каталогов: {}",
                            root.display(),
                            directories,
                            entries
                        ));
                        if *inaccessible > 0 {
                            ui.label(
                                egui::RichText::new(format!("Пропущено: {inaccessible}"))
                                    .color(muted),
                            );
                        }
                    });
                }

                if let Some(summary) = &self.iso_discovery_summary {
                    ui.add_space(3.0);
                    ui.small(format!(
                        "Проверено дисков: {}/{} · папок: {} · элементов: {} · недоступных каталогов: {}",
                        summary.roots_scanned,
                        summary.roots_total,
                        summary.directories_scanned,
                        summary.entries_checked,
                        summary.inaccessible_entries
                    ));
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Поиск по найденным файлам");
                    ui.add_sized(
                        [ui.available_width().min(340.0), 30.0],
                        egui::TextEdit::singleline(&mut self.iso_discovery_filter)
                            .hint_text("Например: Windows 11, Pro, E:\\"),
                    );
                });

                let query = self.iso_discovery_filter.trim().to_lowercase();
                let filtered = self
                    .iso_candidates
                    .iter()
                    .filter(|candidate| {
                        query.is_empty()
                            || candidate
                                .path
                                .to_string_lossy()
                                .to_lowercase()
                                .contains(&query)
                    })
                    .cloned()
                    .collect::<Vec<_>>();

                ui.add_space(8.0);
                let columns: usize = if ui.available_width() >= 900.0 { 2 } else { 1 };

                egui::ScrollArea::vertical()
                    .id_salt("iso_discovery_results")
                    .max_height(310.0)
                    .auto_shrink([false, false])
                    .show(ui, |list_ui| {
                        if filtered.is_empty() {
                            if self.iso_discovery_running {
                                list_ui.centered_and_justified(|ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.spinner();
                                        ui.label("Ищем ISO на подключённых дисках...");
                                        ui.small("Найденные образы появятся здесь автоматически.");
                                    });
                                });
                            } else if !query.is_empty() && !self.iso_candidates.is_empty() {
                                list_ui.label("По этому фильтру ничего не найдено.");
                            } else if let Some(summary) = &self.iso_discovery_summary {
                                if summary.roots_total == 0 {
                                    list_ui.label(
                                        "Не удалось обнаружить доступные локальные или USB-диски.",
                                    );
                                } else {
                                    list_ui.label(
                                        "ISO пока не найдены. Подключите накопитель или выберите файл вручную.",
                                    );
                                }
                            } else {
                                list_ui.label("Результаты поиска появятся здесь.");
                            }
                        } else {
                            list_ui.columns(columns, |column_uis| {
                                for (index, candidate) in filtered.iter().enumerate() {
                                    let card_ui = &mut column_uis[index % columns];
                                    let accent = match candidate.drive_kind {
                                        DriveKind::Fixed => {
                                            egui::Color32::from_rgb(98, 169, 255)
                                        }
                                        DriveKind::Removable => {
                                            egui::Color32::from_rgb(73, 202, 168)
                                        }
                                    };
                                    let card_fill = if dark_mode {
                                        match candidate.drive_kind {
                                            DriveKind::Fixed => {
                                                egui::Color32::from_rgb(31, 42, 60)
                                            }
                                            DriveKind::Removable => {
                                                egui::Color32::from_rgb(25, 49, 46)
                                            }
                                        }
                                    } else {
                                        match candidate.drive_kind {
                                            DriveKind::Fixed => {
                                                egui::Color32::from_rgb(239, 246, 255)
                                            }
                                            DriveKind::Removable => {
                                                egui::Color32::from_rgb(235, 250, 245)
                                            }
                                        }
                                    };
                                    let file_name = candidate
                                        .path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| "ISO-образ".to_owned());
                                    let full_path = candidate.path.display().to_string();
                                    let is_selected = self
                                        .iso_source_path
                                        .eq_ignore_ascii_case(&full_path);
                                    let drive_label = match candidate.drive_kind {
                                        DriveKind::Fixed => "ЛОКАЛЬНЫЙ ДИСК",
                                        DriveKind::Removable => "USB / СЪЁМНЫЙ ДИСК",
                                    };

                                    egui::Frame::group(card_ui.style())
                                        .fill(card_fill)
                                        .stroke(egui::Stroke::new(
                                            if is_selected { 2.0 } else { 1.0 },
                                            if is_selected {
                                                egui::Color32::from_rgb(100, 220, 184)
                                            } else {
                                                accent
                                            },
                                        ))
                                        .show(card_ui, |card| {
                                            let card_width = card.available_width();
                                            card.set_min_width(card_width);
                                            card.set_max_width(card_width);

                                            card.horizontal(|card| {
                                                card.colored_label(accent, drive_label);
                                                card.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |card| {
                                                        card.strong(format_size(
                                                            candidate.size_bytes,
                                                        ));
                                                    },
                                                );
                                            });

                                            card.add_space(6.0);
                                            card.add(
                                                egui::Label::new(
                                                    egui::RichText::new(file_name)
                                                        .size(17.0)
                                                        .strong(),
                                                )
                                                .wrap(),
                                            );
                                            card.add(
                                                egui::Label::new(
                                                    egui::RichText::new(full_path)
                                                        .small()
                                                        .color(muted),
                                                )
                                                .wrap(),
                                            );
                                            card.add_space(5.0);
                                            card.small(format!(
                                                "{} · Том {}",
                                                candidate.drive_kind.label(),
                                                candidate.drive_root.display()
                                            ));
                                            card.horizontal_wrapped(|card| {
                                                if let Some(modified) = candidate.modified
                                                    && let Ok(age) =
                                                        std::time::SystemTime::now()
                                                            .duration_since(modified)
                                                {
                                                    card.small(format!(
                                                        "Изменён {} дн. назад",
                                                        age.as_secs() / 86_400
                                                    ));
                                                }
                                                if is_selected {
                                                    card.colored_label(
                                                        egui::Color32::from_rgb(100, 220, 184),
                                                        "ВЫБРАН",
                                                    );
                                                }
                                            });
                                            card.add_space(8.0);

                                            let button_width = card.available_width();
                                            if card
                                                .add_sized(
                                                    [button_width, 36.0],
                                                    egui::Button::new("Выбрать и проверить")
                                                        .fill(accent),
                                                )
                                                .clicked()
                                            {
                                                selected_path = Some(candidate.path.clone());
                                            }
                                        });
                                    card_ui.add_space(8.0);
                                }
                            });
                        }
                    });
            });

        if let Some(path) = selected_path {
            self.iso_source_path = path.to_string_lossy().into_owned();
            self.iso_inspection = None;
            self.iso_selected_image_indices.clear();
            self.iso_appx_removal_families.clear();
            self.iso_feature_disable_names.clear();
            self.start_iso_inspection();
        } else if open_manual_picker {
            self.start_iso_picker(IsoPickerKind::SourceIso);
        }
    }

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

    fn show_iso_builder(&mut self, ui: &mut egui::Ui) {
        ui.heading("Создание установочного ISO");
        ui.label("Исходный ISO не изменяется. Рабочая копия создаётся отдельно, а выбранные редакции экспортируются в новый install.wim.");
        ui.add_space(8.0);
        self.show_iso_discovery_panel(ui);
        ui.add_space(12.0);

        ui.label("Исходный ISO Windows");
        if iso_path_picker_row(
            ui,
            &mut self.iso_source_path,
            r"C:\ISO\Windows.iso",
            "Обзор...",
            96.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::SourceIso);
        }

        ui.label("Рабочая папка (должна быть пустой)");
        if iso_path_picker_row(
            ui,
            &mut self.iso_workspace_path,
            r"D:\OurWindowsWork",
            "Обзор...",
            96.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::Workspace);
        }

        ui.label("Путь итогового ISO");
        if iso_path_picker_row(
            ui,
            &mut self.iso_output_path,
            r"D:\OurWindows-Custom.iso",
            "Сохранить как...",
            144.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::OutputIso);
        }

        ui.label("Резервный механизм создания ISO (необязательно)");
        if iso_path_picker_row(
            ui,
            &mut self.iso_oscdimg_path,
            "Автоматический поиск oscdimg.exe (если установлен)",
            "Обзор...",
            96.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::Oscdimg);
        }

        ui.label("Папка с INF-драйверами (необязательно)");
        if iso_path_picker_row(
            ui,
            &mut self.iso_driver_directory,
            r"C:\Drivers",
            "Обзор...",
            96.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::DriverDirectory);
        }
        ui.small("Будут обработаны INF-пакеты во всех подпапках. DISM проверяет применимость и подпись; неподписанные x64-драйверы не форсируются. Рекурсивный импорт может увеличить WIM, поэтому выбирайте только нужный набор.");
        ui.small("Одна папка INF-драйверов применяется к выбранным редакциям install.wim и ко всем индексам sources/boot.wim (Windows Setup/WinPE). DISM проверяет применимость и подпись для каждого образа.");

        ui.add_space(8.0);
        ui.separator();
        ui.heading("Профиль устанавливаемой Windows");
        ui.checkbox(&mut self.iso_laptop_profile, "Для ноутбуков");
        ui.small("Включает сбалансированную схему питания, раздельные тайм-ауты экрана и сна для сети и батареи, сон при закрытии крышки и автоматическую экономию энергии при 20% заряда. Настройки применяются при установке Windows; на устройствах без батареи профиль пропускается.");

        ui.add_space(8.0);
        ui.label("Манифест CAB/MSU-обновлений (необязательно)");
        if iso_path_picker_row(
            ui,
            &mut self.iso_update_manifest,
            r"C:\Updates\updates.toml",
            "Обзор...",
            96.0,
            !self.iso_worker_running,
        ) {
            self.start_iso_picker(IsoPickerKind::UpdateManifest);
        }
        ui.small("Пакеты перечисляются в TOML-манифесте в явном порядке; для каждого обязателен SHA-256. Поддерживаются только CAB/MSU. DISM не выполняет полный анализ зависимостей: проверьте prerequisites, архитектуру и порядок по инструкциям Microsoft.");
        ui.small("Чтобы системные диалоги открывались в RustyFiles, включите в RustyFiles: Settings → Advanced → Open/Save dialogs.");

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.iso_worker_running && !self.iso_source_path.trim().is_empty(),
                    egui::Button::new("Проверить ISO"),
                )
                .clicked()
            {
                self.start_iso_inspection();
            }

            if self.iso_worker_running {
                ui.spinner();
                ui.label("Идёт операция. Не закрывайте приложение и не удаляйте рабочую папку.");
            }
        });

        if let Some(inspection) = self.iso_inspection.clone() {
            let selected_source_matches = PathBuf::from(self.iso_source_path.trim())
                .canonicalize()
                .is_ok_and(|selected| selected == inspection.source_iso);

            ui.add_space(12.0);
            ui.separator();
            ui.heading("Содержимое исходного образа");
            ui.label(format!(
                "Установочный файл: install.{}",
                inspection.install_image_kind.extension()
            ));
            ui.label(format!("Найдено редакций: {}", inspection.images.len()));
            ui.label(format!(
                "Загрузка: BIOS {} | UEFI {}",
                yes_no(inspection.has_bios_boot),
                yes_no(inspection.has_uefi_boot)
            ));
            if let Some(label) = &inspection.volume_label {
                ui.label(format!("Метка тома: {label}"));
            }

            ui.add_space(8.0);
            ui.strong("Выберите редакции для итогового ISO");
            for image in &inspection.images {
                let mut selected = self.iso_selected_image_indices.contains(&image.index);
                let mut label = format!("{}  [индекс {}]", image.name, image.index);
                if let Some(architecture) = &image.architecture {
                    label.push_str(&format!(" | {architecture}"));
                }
                if let Some(version) = &image.version {
                    label.push_str(&format!(" | {version}"));
                }
                if let Some(size) = image.size_bytes {
                    label.push_str(&format!(" | {}", format_size(size)));
                }

                if ui.checkbox(&mut selected, label).changed() {
                    if selected {
                        self.iso_selected_image_indices.push(image.index);
                    } else {
                        self.iso_selected_image_indices
                            .retain(|index| *index != image.index);
                    }
                }
                if let Some(description) = &image.description
                    && description != &image.name
                {
                    ui.small(format!("    {description}"));
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.heading("Необязательные приложения");
            ui.label("По умолчанию все приложения сохраняются. Отметьте только то, что хотите убрать из создаваемого образа.");
            for option in APPX_REMOVAL_OPTIONS {
                let mut selected = self
                    .iso_appx_removal_families
                    .iter()
                    .any(|family| family.eq_ignore_ascii_case(option.package_family));
                if ui.checkbox(&mut selected, option.label).changed() {
                    if selected {
                        self.iso_appx_removal_families
                            .push(option.package_family.to_owned());
                    } else {
                        self.iso_appx_removal_families
                            .retain(|family| !family.eq_ignore_ascii_case(option.package_family));
                    }
                }
                ui.small(option.description);
            }
            if !self.iso_appx_removal_families.is_empty() {
                ui.label(format!(
                    "Выбрано действий удаления Appx: {}",
                    self.iso_appx_removal_families.len()
                ));
            }

            ui.add_space(12.0);
            ui.separator();
            ui.heading("Необязательные компоненты Windows");
            ui.label("Все пункты выключены по умолчанию. Выбирайте только те компоненты, которые точно не используете.");
            for option in WINDOWS_FEATURE_OPTIONS {
                let mut selected = self
                    .iso_feature_disable_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(option.feature_name));
                if ui.checkbox(&mut selected, option.label).changed() {
                    if selected {
                        self.iso_feature_disable_names
                            .push(option.feature_name.to_owned());
                    } else {
                        self.iso_feature_disable_names
                            .retain(|name| !name.eq_ignore_ascii_case(option.feature_name));
                    }
                }
                ui.small(option.description);
            }
            if !self.iso_feature_disable_names.is_empty() {
                ui.label(format!(
                    "Выбрано компонентов для отключения: {}",
                    self.iso_feature_disable_names.len()
                ));
                ui.small("Компоненты будут только отключены. Payload не удаляется, чтобы сохранить возможность восстановления.");
            }

            if !selected_source_matches {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    "Путь исходного ISO изменился. Проверьте новый файл повторно.",
                );
            }

            let build_ready = !self.iso_worker_running
                && selected_source_matches
                && !self.iso_selected_image_indices.is_empty()
                && !self.iso_workspace_path.trim().is_empty()
                && !self.iso_output_path.trim().is_empty();

            ui.add_space(10.0);
            if ui
                .add_enabled(build_ready, egui::Button::new("Собрать ISO"))
                .clicked()
            {
                self.start_iso_build();
            }
        }

        if let Some(progress) = &self.iso_progress {
            ui.add_space(12.0);
            ui.separator();
            ui.strong(&progress.message);
            if let (Some(completed), Some(total)) = (progress.completed, progress.total)
                && total > 0
            {
                let fraction = (completed as f32 / total as f32).clamp(0.0, 1.0);
                let detail = if progress.stage == BuildStage::CopyingMedia {
                    format!("{} / {}", format_size(completed), format_size(total))
                } else {
                    format!("{completed} / {total}")
                };
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .text(format!("{detail} ({:.1}%)", fraction * 100.0)),
                );
            }
        }

        if let Some(message) = &self.iso_status_message {
            ui.add_space(8.0);
            ui.label(message);
        }

        if let Some(report) = &self.iso_build_report {
            ui.add_space(8.0);
            ui.group(|ui| {
                ui.strong("ISO создан и прошёл проверку");
                ui.label(format!("Файл: {}", report.output_iso.display()));
                ui.label(format!("Размер: {}", format_size(report.output_size_bytes)));
                ui.label(format!(
                    "Рабочие файлы сохранены: {}",
                    report.workspace_directory.display()
                ));
                ui.label(format!(
                    "Редакций в install.wim: {}",
                    report.exported_images.len()
                ));
                ui.label(format!(
                    "Инвентаризация: {}",
                    report.inventory_path.display()
                ));
                for inventory in &report.inventories {
                    ui.small(format!(
                        "{}: Appx {}, удалено Appx {}, компонентов {}, отключено компонентов {}, драйверов {}, добавлено драйверов {}, пакетов {}",
                        inventory.image_name,
                        inventory.provisioned_appx_packages.len(),
                        inventory.removed_provisioned_appx_packages.len(),
                        inventory.optional_features.len(),
                        inventory.disabled_optional_features.len(),
                        inventory.driver_packages.len(),
                        inventory.added_driver_packages.len(),
                        inventory.servicing_packages.len()
                    ));
                }
                ui.label(format!("Манифест: {}", report.manifest_path.display()));
                ui.small(format!("SHA-256 исходника: {}", report.source_sha256));
                ui.small(format!("SHA-256 результата: {}", report.output_sha256));
            });
        }

        ui.add_space(16.0);
        ui.separator();
        ui.small("Требуется Windows и DISM. Для создания загрузочного ISO нужен oscdimg.exe из Windows ADK (Deployment Tools). На диске должно быть достаточно места для копии установочных файлов, нового WIM и итогового ISO.");
        ui.small("Appx удаляются только из provisioning в копии install.wim. Компоненты Windows отключаются только по явному выбору, без удаления payload. Драйверы добавляются только из выбранной INF-папки. Исходный ISO не меняется.");
    }

    fn start_iso_picker(&mut self, kind: IsoPickerKind) {
        if self.iso_worker_running {
            return;
        }

        let (sender, receiver) = mpsc::channel();
        self.iso_worker_rx = Some(receiver);
        self.iso_worker_running = true;
        self.iso_status_message = Some("Открыто системное окно выбора файла...".to_owned());

        thread::spawn(move || {
            let result = run_iso_picker(kind);
            let _ = sender.send(IsoWorkerMessage::Picked(kind, result));
        });
    }

    fn write_elevated_inspection_request(&self) -> Result<PathBuf, String> {
        const HEADER: &str = "OURWINDOWS_ISO_INSPECTION_V1";
        let values = [
            &self.iso_source_path,
            &self.iso_workspace_path,
            &self.iso_output_path,
            &self.iso_oscdimg_path,
            &self.iso_driver_directory,
            &self.iso_update_manifest,
        ];

        if values
            .iter()
            .any(|value| value.contains('\r') || value.contains('\n'))
        {
            return Err("пути не должны содержать символы новой строки".to_owned());
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let request_file = std::env::temp_dir().join(format!(
            "ourwindows-iso-inspect-{}-{nonce}.txt",
            std::process::id()
        ));

        let mut contents = HEADER.to_owned();
        for value in values {
            contents.push('\n');
            contents.push_str(value);
        }
        std::fs::write(&request_file, contents).map_err(|error| error.to_string())?;
        Ok(request_file)
    }

    fn start_iso_inspection(&mut self) {
        if self.iso_worker_running {
            return;
        }

        let source_iso = PathBuf::from(self.iso_source_path.trim());

        #[cfg(windows)]
        {
            let mut elevation_available = false;
            match is_process_elevated() {
                Ok(true) => elevation_available = true,
                Ok(false) => match self.write_elevated_inspection_request() {
                    Ok(request_file) => match relaunch_elevated_for_inspection(&request_file) {
                        Ok(()) => {
                            self.iso_status_message = Some(
                                "Запущена копия OurWindows с правами администратора. Подтвердите запрос UAC.".to_owned(),
                            );
                            self.close_after_elevation = true;
                        }
                        Err(error) => {
                            let _ = std::fs::remove_file(&request_file);
                            self.iso_status_message = Some(format!(
                                "Для DISM нужны права администратора. Не удалось запросить повышение прав: {error}"
                            ));
                        }
                    },
                    Err(error) => {
                        self.iso_status_message = Some(format!(
                            "Не удалось сохранить выбранные пути перед запросом UAC: {error}"
                        ));
                    }
                },
                Err(error) => {
                    self.iso_status_message = Some(format!(
                        "Не удалось проверить права администратора перед запуском DISM: {error}"
                    ));
                }
            }

            if !elevation_available || self.close_after_elevation {
                return;
            }
        }

        let (sender, receiver) = mpsc::channel();
        self.iso_worker_rx = Some(receiver);
        self.iso_worker_running = true;
        self.iso_inspection = None;
        self.iso_selected_image_indices.clear();
        self.iso_appx_removal_families.clear();
        self.iso_feature_disable_names.clear();
        self.iso_progress = None;
        self.iso_build_report = None;
        self.iso_status_message =
            Some("Проверка ISO и чтение списка редакций через DISM...".to_owned());

        thread::spawn(move || {
            let result = inspect_iso(&source_iso).map_err(|error| error.to_string());
            let _ = sender.send(IsoWorkerMessage::Inspected(result));
        });
    }

    fn start_iso_build(&mut self) {
        if self.iso_worker_running {
            return;
        }

        let Some(inspection) = self.iso_inspection.as_ref() else {
            return;
        };

        let plan = IsoBuildPlan {
            source_iso: inspection.source_iso.clone(),
            selected_image_indices: self.iso_selected_image_indices.clone(),
            remove_provisioned_appx_families: self.iso_appx_removal_families.clone(),
            disable_optional_features: self.iso_feature_disable_names.clone(),
            driver_directory: if self.iso_driver_directory.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.iso_driver_directory.trim()))
            },
            update_manifest: if self.iso_update_manifest.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.iso_update_manifest.trim()))
            },
            workspace_directory: PathBuf::from(self.iso_workspace_path.trim()),
            output_iso: PathBuf::from(self.iso_output_path.trim()),
            laptop_profile: self.iso_laptop_profile,
            oscdimg_path: if self.iso_oscdimg_path.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(self.iso_oscdimg_path.trim()))
            },
        };

        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        self.iso_worker_rx = Some(receiver);
        self.iso_worker_running = true;
        self.iso_progress = None;
        self.iso_build_report = None;
        self.iso_status_message =
            Some("Подготовка рабочей папки и экспорт выбранных редакций...".to_owned());

        thread::spawn(move || {
            let mut last_bytes = 0u64;
            let mut last_update = Instant::now();
            let mut last_stage = None;

            let result = build_iso(&plan, |progress| {
                let should_send = if progress.stage == BuildStage::CopyingMedia {
                    let current = progress.completed.unwrap_or_default();
                    let finished = progress.completed == progress.total;
                    Some(progress.stage) != last_stage
                        || current.saturating_sub(last_bytes) >= 64 * 1024 * 1024
                        || last_update.elapsed() >= std::time::Duration::from_secs(1)
                        || finished
                } else {
                    true
                };

                if should_send {
                    last_stage = Some(progress.stage);
                    last_bytes = progress.completed.unwrap_or(last_bytes);
                    last_update = Instant::now();
                    let _ = progress_sender.send(IsoWorkerMessage::Progress(progress));
                }
            })
            .map_err(|error| error.to_string());

            let _ = sender.send(IsoWorkerMessage::Built(result));
        });
    }

    fn poll_iso_worker(&mut self) {
        let mut messages = Vec::new();
        let mut disconnected = false;

        if let Some(receiver) = self.iso_worker_rx.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(message) => messages.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        for message in messages {
            match message {
                IsoWorkerMessage::Picked(kind, Ok(Some(path))) => {
                    let selected_path = path.to_string_lossy().into_owned();
                    match kind {
                        IsoPickerKind::SourceIso => {
                            self.iso_source_path = selected_path;
                            self.iso_inspection = None;
                            self.iso_selected_image_indices.clear();
                            self.iso_appx_removal_families.clear();
                            self.iso_feature_disable_names.clear();
                            self.auto_inspect_iso = true;
                        }
                        IsoPickerKind::Workspace => self.iso_workspace_path = selected_path,
                        IsoPickerKind::OutputIso => self.iso_output_path = selected_path,
                        IsoPickerKind::Oscdimg => self.iso_oscdimg_path = selected_path,
                        IsoPickerKind::DriverDirectory => self.iso_driver_directory = selected_path,
                        IsoPickerKind::UpdateManifest => self.iso_update_manifest = selected_path,
                    }
                    self.iso_status_message = Some("Путь выбран.".to_owned());
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Picked(_, Ok(None)) => {
                    self.iso_status_message = Some("Выбор отменён.".to_owned());
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Picked(_, Err(error)) => {
                    self.iso_status_message =
                        Some(format!("Не удалось открыть диалог выбора: {error}"));
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Inspected(Ok(inspection)) => {
                    self.iso_selected_image_indices = inspection
                        .images
                        .first()
                        .map(|image| vec![image.index])
                        .unwrap_or_default();
                    self.iso_status_message = Some(format!(
                        "ISO прочитан. Найдено редакций: {}. Выберите нужные перед сборкой.",
                        inspection.images.len()
                    ));
                    self.iso_inspection = Some(inspection);
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Inspected(Err(error)) => {
                    self.iso_status_message = Some(format!("Не удалось прочитать ISO: {error}"));
                    self.iso_inspection = None;
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Progress(progress) => {
                    self.iso_progress = Some(progress);
                }
                IsoWorkerMessage::Built(Ok(report)) => {
                    self.iso_status_message = Some("Сборка завершена.".to_owned());
                    self.iso_progress = None;
                    self.iso_build_report = Some(report);
                    self.iso_worker_running = false;
                }
                IsoWorkerMessage::Built(Err(error)) => {
                    self.iso_status_message = Some(format!("Сборка не завершена: {error}"));
                    self.iso_progress = None;
                    self.iso_build_report = None;
                    self.iso_worker_running = false;
                }
            }
        }

        if disconnected && self.iso_worker_running {
            self.iso_status_message =
                Some("Фоновая операция завершилась без итогового сообщения.".to_owned());
            self.iso_worker_running = false;
        }

        if !self.iso_worker_running {
            self.iso_worker_rx = None;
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

fn startup_iso_request_argument() -> Option<PathBuf> {
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == std::ffi::OsStr::new("--iso-startup-request") {
            return arguments.next().map(PathBuf::from);
        }
    }
    None
}

fn read_iso_startup_request(request_file: &std::path::Path) -> Result<[String; 6], String> {
    const HEADER: &str = "OURWINDOWS_ISO_INSPECTION_V1";
    let contents = std::fs::read_to_string(request_file).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(request_file);

    let mut lines = contents.split('\n');
    if lines.next() != Some(HEADER) {
        return Err("неверный формат файла восстановления параметров".to_owned());
    }

    let mut values = Vec::with_capacity(6);
    for _ in 0..6 {
        values.push(
            lines
                .next()
                .ok_or_else(|| "файл восстановления содержит не все поля".to_owned())?
                .to_owned(),
        );
    }

    if lines.next().is_some() {
        return Err("файл восстановления содержит лишние данные".to_owned());
    }

    values
        .try_into()
        .map_err(|_| "не удалось восстановить параметры сборки".to_owned())
}

#[cfg(windows)]
fn is_process_elevated() -> Result<bool, String> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Security.Principal.WindowsPrincipal]::new(
    [Security.Principal.WindowsIdentity]::GetCurrent()
).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
"#;

    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SCRIPT,
        ])
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .trim()
        .to_owned());
    }

    match String::from_utf8_lossy(&output.stdout)
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("неожиданный ответ проверки прав: {other}")),
    }
}

#[cfg(windows)]
fn relaunch_elevated_for_inspection(request_file: &std::path::Path) -> Result<(), String> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$arguments = '--iso-startup-request "' + $env:OURWINDOWS_REQUEST_FILE + '"'
$workingDirectory = Split-Path -Parent $env:OURWINDOWS_APP_EXE
Start-Process -FilePath $env:OURWINDOWS_APP_EXE -ArgumentList $arguments -WorkingDirectory $workingDirectory -Verb RunAs | Out-Null
"#;

    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SCRIPT,
        ])
        .env("OURWINDOWS_APP_EXE", executable)
        .env("OURWINDOWS_REQUEST_FILE", request_file)
        .output()
        .map_err(|error| error.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .trim()
        .to_owned())
    }
}

fn iso_path_picker_row(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    button_label: &str,
    button_width: f32,
    enabled: bool,
) -> bool {
    let field_width =
        (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(140.0);

    ui.horizontal(|ui| {
        ui.add_sized(
            [field_width, ui.spacing().interact_size.y],
            egui::TextEdit::singleline(value).hint_text(hint),
        );
        ui.add_enabled(
            enabled,
            egui::Button::new(button_label)
                .min_size(egui::vec2(button_width, ui.spacing().interact_size.y)),
        )
        .clicked()
    })
    .inner
}

fn run_iso_picker(kind: IsoPickerKind) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        let script = match kind {
            IsoPickerKind::SourceIso => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = 'Выберите исходный ISO Windows'
$dialog.Filter = 'Образы Windows (*.iso)|*.iso|Все файлы (*.*)|*.*'
$dialog.Multiselect = $false
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.FileName)
}
"#
            }
            IsoPickerKind::Workspace => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Выберите пустую рабочую папку для сборки ISO'
$dialog.ShowNewFolderButton = $true
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.SelectedPath)
}
"#
            }
            IsoPickerKind::OutputIso => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.SaveFileDialog
$dialog.Title = 'Сохранить установочный ISO'
$dialog.Filter = 'Образы ISO (*.iso)|*.iso'
$dialog.DefaultExt = 'iso'
$dialog.AddExtension = $true
$dialog.FileName = 'OurWindows-Custom.iso'
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.FileName)
}
"#
            }
            IsoPickerKind::Oscdimg => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = 'Выберите oscdimg.exe из Windows ADK'
$dialog.Filter = 'oscdimg.exe|oscdimg.exe|Исполняемые файлы (*.exe)|*.exe'
$dialog.FileName = 'oscdimg.exe'
$dialog.Multiselect = $false
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.FileName)
}
"#
            }
            IsoPickerKind::DriverDirectory => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Выберите папку с INF-пакетами драйверов'
$dialog.ShowNewFolderButton = $false
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.SelectedPath)
}
"#
            }
            IsoPickerKind::UpdateManifest => {
                r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = 'Выберите манифест CAB/MSU-обновлений'
$dialog.Filter = 'Манифест TOML (*.toml)|*.toml|Все файлы (*.*)|*.*'
$dialog.Multiselect = $false
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.FileName)
}
"#
            }
        };

        let output = std::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                script,
            ])
            .output()
            .map_err(|error| error.to_string())?;

        if !output.status.success() {
            return Err(format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .trim()
            .to_owned());
        }

        let selected = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(PathBuf::from);

        Ok(selected)
    }

    #[cfg(not(windows))]
    {
        let _ = kind;
        Err("системные диалоги выбора ISO доступны только в Windows".to_owned())
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "есть" } else { "нет" }
}

fn format_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;

    if bytes as f64 >= GIB {
        format!("{:.2} ГиБ", bytes as f64 / GIB)
    } else {
        format!("{:.1} МиБ", bytes as f64 / MIB)
    }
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

    let startup_request = startup_iso_request_argument();

    eframe::run_native(
        "OurWindows",
        options,
        Box::new(move |_cc| {
            let mut app = OurWindowsApp::default();
            if let Some(request_file) = startup_request {
                match read_iso_startup_request(&request_file) {
                    Ok([source_iso, workspace, output, oscdimg, drivers, updates]) => {
                        app.iso_source_path = source_iso;
                        app.iso_workspace_path = workspace;
                        app.iso_output_path = output;
                        app.iso_oscdimg_path = oscdimg;
                        app.iso_driver_directory = drivers;
                        app.iso_update_manifest = updates;
                        app.page = Page::IsoBuilder;
                        app.auto_inspect_iso = true;
                    }
                    Err(error) => {
                        app.page = Page::IsoBuilder;
                        app.iso_status_message = Some(format!(
                            "Не удалось восстановить параметры после запроса UAC: {error}"
                        ));
                    }
                }
            }
            Ok(Box::new(app))
        }),
    )
}
