#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use skyrim_ai_installer::{uninstall_mod, UninstallReport};
use std::path::PathBuf;

struct UninstallerApp {
    target_dir: PathBuf,
    done: bool,
    error: Option<String>,
    report: Option<UninstallReport>,
}

impl UninstallerApp {
    fn new(target_dir: PathBuf) -> Self {
        Self {
            target_dir,
            done: false,
            error: None,
            report: None,
        }
    }
}

impl eframe::App for UninstallerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Uninstall Skyrim AI Voice Mod");
            ui.separator();
            ui.add_space(8.0);

            if !self.done {
                ui.label("This will cleanly remove all Skyrim AI Voice Mod files from:");
                ui.strong(self.target_dir.display().to_string());
                ui.add_space(6.0);
                ui.label("Any pre-existing backed-up files will be restored to their original state.");
                if let Some(ref err) = self.error {
                    ui.add_space(6.0);
                    ui.colored_label(egui::Color32::from_rgb(230, 95, 95), err);
                }
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                    if ui.button("Uninstall").clicked() {
                        match uninstall_mod(&self.target_dir, true) {
                            Ok(rep) => {
                                self.report = Some(rep);
                                self.done = true;
                            }
                            Err(err) => self.error = Some(err),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            } else {
                ui.colored_label(
                    egui::Color32::from_rgb(76, 195, 118),
                    "Skyrim AI Voice Mod has been completely removed.",
                );
                if let Some(ref rep) = self.report {
                    ui.add_space(6.0);
                    ui.label(format!(
                        "Removed {} file(s) and restored {} backed-up file(s).",
                        rep.removed_files_count, rep.restored_files_count
                    ));
                }
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                    if ui.button("Close").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            }
        });
    }
}

fn default_target_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--silent-uninstall") {
        let target = args
            .get(pos + 1)
            .ok_or("Missing target directory after --silent-uninstall")?;
        let no_reg = args.iter().any(|a| a == "--no-registry");
        let rep = uninstall_mod(&PathBuf::from(target), !no_reg)?;
        println!(
            "Uninstalled {} files (restored {} backups) from {}",
            rep.removed_files_count,
            rep.restored_files_count,
            rep.target_dir.display()
        );
        return Ok(());
    }

    let target_dir = default_target_dir();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 230.0])
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "Uninstall Skyrim AI Voice Mod",
        options,
        Box::new(|_cc| Ok(Box::new(UninstallerApp::new(target_dir)))),
    )?;
    Ok(())
}
