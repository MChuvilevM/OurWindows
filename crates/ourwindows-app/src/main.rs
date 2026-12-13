#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod system_info;

use eframe::egui;
use system_info::{collect_system_snapshot, SystemSnapshot};

struct OurWindowsApp {
    snapshot: SystemSnapshot,
    refreshed_at: std::time::Instant,
    page: Page,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Optimisation,
    IsoBuilder,
    Benchmarks,
    Recovery,
}

impl Default for OurWindowsApp {
    fn default() -> Self {
        Self {
            snapshot: collect_system_snapshot(),
            refreshed_at: std::time::Instant::now(),
            page: Page::Overview,
        }
    }
}

impl eframe::App for OurWindowsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.refreshed_at.elapsed() >= std::time::Duration::from_secs(3) {
            self.snapshot = collect_system_snapshot();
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
                    ui.label("В этой версии системные настройки не изменяются.");
                });
            });

        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Overview => self.show_overview(ui),
            Page::Optimisation => planned(
                ui,
                "Модуль оптимизации",
                "Анализ служб, автозагрузки, схем электропитания и обратимые профили находятся в планах. Изменение настроек пока недоступно.",
            ),
            Page::IsoBuilder => planned(
                ui,
                "Создание образа Windows",
                "Выбор официального ISO пользователя, проверка целостности и обслуживание через DISM запланированы. Эта версия не изменяет образы.",
            ),
            Page::Benchmarks => planned(
                ui,
                "Тестирование производительности",
                "Сбор реальных показателей и сравнение результатов до и после оптимизации запланированы. Тесты пока не запускаются, фиктивные результаты не отображаются.",
            ),
            Page::Recovery => planned(
                ui,
                "Восстановление системы",
                "Журнал изменений и механизм отката запланированы. Эта версия не изменяет системные настройки.",
            ),
        });

        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
}

impl OurWindowsApp {
    fn show_overview(&self, ui: &mut egui::Ui) {
        ui.heading("Сведения о компьютере");
        ui.label("Только чтение | обновление каждые три секунды");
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
                fact(
                    ui,
                    "Видеокарта",
                    "Нет данных: сбор информации пока не реализован",
                );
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
