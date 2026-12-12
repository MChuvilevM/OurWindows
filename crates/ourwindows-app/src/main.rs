#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod system_info;
use eframe::egui;
use system_info::{SystemSnapshot, collect_system_snapshot};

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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.refreshed_at.elapsed() >= std::time::Duration::from_secs(3) {
            self.snapshot = collect_system_snapshot();
            self.refreshed_at = std::time::Instant::now();
        }
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("OurWindows");
                ui.label("System workspace");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label("FOUNDATION | 0.1.0");
                });
            });
        });
        egui::SidePanel::left("navigation")
            .resizable(false)
            .default_width(180.0)
            .show(ctx, |ui| {
                ui.add_space(12.0);
                ui.heading("Workspace");
                ui.separator();
                for (page, title) in [
                    (Page::Overview, "Overview"),
                    (Page::Optimisation, "Optimisation"),
                    (Page::IsoBuilder, "ISO Builder"),
                    (Page::Benchmarks, "Benchmarks"),
                    (Page::Recovery, "Recovery"),
                ] {
                    if ui.selectable_label(self.page == page, title).clicked() {
                        self.page = page;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label("This build makes no system changes.");
                });
            });
        egui::CentralPanel::default().show(ctx, |ui| match self.page {
            Page::Overview => self.show_overview(ui),
            Page::Optimisation => planned(ui, "Performance Engine", "Service analysis, startup review, power plans and reversible profiles are planned. No tuning actions are available."),
            Page::IsoBuilder => planned(ui, "ISO Builder", "Official user-provided Windows media, integrity checks and DISM servicing are planned. No image is modified."),
            Page::Benchmarks => planned(ui, "Benchmark Engine", "Real measurements and before/after comparisons are planned. No benchmark is run and no synthetic result is displayed."),
            Page::Recovery => planned(ui, "Recovery System", "Change journaling and rollback are planned. This build does not change system settings."),
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}
impl OurWindowsApp {
    fn show_overview(&self, ui: &mut egui::Ui) {
        ui.heading("System overview");
        ui.label("Read-only inventory | refreshes every three seconds");
        ui.add_space(12.0);
        egui::Grid::new("system_facts")
            .num_columns(2)
            .spacing([24.0, 12.0])
            .show(ui, |ui| {
                fact(ui, "Operating system", &self.snapshot.os_name);
                fact(ui, "Host", &self.snapshot.host_name);
                fact(ui, "CPU", &self.snapshot.cpu_name);
                fact(
                    ui,
                    "Logical processors",
                    &self.snapshot.logical_processors.to_string(),
                );
                fact(ui, "Memory", &self.snapshot.memory_summary);
                fact(ui, "GPU", "Unavailable: provider not implemented");
            });
        ui.add_space(18.0);
        ui.heading("Storage");
        if self.snapshot.disks.is_empty() {
            ui.label("No disk information returned by the system provider.");
        } else {
            for disk in &self.snapshot.disks {
                ui.group(|ui| {
                    ui.strong(&disk.name);
                    ui.label(format!(
                        "{} | {} free of {}",
                        disk.mount_point, disk.available, disk.total
                    ));
                });
            }
        }
        ui.add_space(18.0);
        ui.label("Live resource snapshot");
        ui.add(
            egui::ProgressBar::new(self.snapshot.cpu_usage / 100.0)
                .text(format!("CPU {:.1}%", self.snapshot.cpu_usage)),
        );
        ui.add(
            egui::ProgressBar::new(self.snapshot.memory_usage)
                .text(format!("RAM {}", self.snapshot.memory_usage_text)),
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
    ui.colored_label(egui::Color32::LIGHT_BLUE, "PLANNED | Not implemented");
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
