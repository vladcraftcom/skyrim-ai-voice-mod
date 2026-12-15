#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use skyrim_ai_installer::{
    detect_skyrim_se_dir, install_mod, validate_skyrim_dir, InstallReport,
};
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardStep {
    Welcome,
    SelectFolder,
    Installing,
    Finish,
}

struct InstallerWizardApp {
    step: WizardStep,
    payload_dir: PathBuf,
    target_dir: String,
    register_windows: bool,
    launch_after_finish: bool,
    status_error: Option<String>,
    report: Option<InstallReport>,
}

impl InstallerWizardApp {
    fn new(payload_dir: PathBuf) -> Self {
        let detected = detect_skyrim_se_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition".to_string()
            });
        Self {
            step: WizardStep::Welcome,
            payload_dir,
            target_dir: detected,
            register_windows: true,
            launch_after_finish: true,
            status_error: None,
            report: None,
        }
    }

    fn run_install(&mut self) {
        self.status_error = None;
        let target = PathBuf::from(self.target_dir.trim());
        match install_mod(&self.payload_dir, &target, self.register_windows) {
            Ok(rep) => {
                self.report = Some(rep);
                self.step = WizardStep::Finish;
            }
            Err(err) => {
                self.status_error = Some(err);
                self.step = WizardStep::SelectFolder;
            }
        }
    }
}

impl eframe::App for InstallerWizardApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Skyrim AI Voice Mod — Setup Wizard");
            ui.separator();
            ui.add_space(8.0);

            match self.step {
                WizardStep::Welcome => {
                    ui.label("Welcome to the Skyrim AI Voice Mod Setup Wizard.");
                    ui.add_space(6.0);
                    ui.label("This wizard will install:");
                    ui.label("  • SKSE64 Plugin (Data\\SKSE\\Plugins\\SkyrimAIVoiceMod.dll)");
                    ui.label("  • Wax Seal & Universal Cyrillic/Latin Font Assets");
                    ui.label("  • AI Sidecar & Desktop Control Center (SkyrimAIVoiceMod\\)");
                    ui.label("  • Clean Uninstaller (Uninstall_SkyrimAIVoiceMod.exe in game folder)");
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                        if ui.button("Next >").clicked() {
                            self.step = WizardStep::SelectFolder;
                        }
                        if ui.button("Cancel").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
                WizardStep::SelectFolder => {
                    ui.label("Select your Skyrim Special Edition installation folder:");
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.target_dir)
                            .desired_width(440.0),
                    );
                    let valid = validate_skyrim_dir(&PathBuf::from(self.target_dir.trim()));
                    if valid {
                        ui.colored_label(
                            egui::Color32::from_rgb(76, 195, 118),
                            "✓ Valid Skyrim Special Edition directory detected.",
                        );
                    } else {
                        ui.colored_label(
                            egui::Color32::from_rgb(235, 185, 75),
                            "Folder does not contain SkyrimSE.exe or Data\\ yet.",
                        );
                    }
                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut self.register_windows,
                        "Register in Windows Add/Remove Programs",
                    );
                    if let Some(ref err) = self.status_error {
                        ui.add_space(6.0);
                        ui.colored_label(egui::Color32::from_rgb(230, 95, 95), err);
                    }
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                        if ui.button("Install").clicked() {
                            self.step = WizardStep::Installing;
                            self.run_install();
                        }
                        if ui.button("< Back").clicked() {
                            self.step = WizardStep::Welcome;
                        }
                    });
                }
                WizardStep::Installing => {
                    ui.label("Installing Skyrim AI Voice Mod...");
                    ui.add(egui::ProgressBar::new(0.75).animate(true));
                }
                WizardStep::Finish => {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        "Skyrim AI Voice Mod has been installed successfully!",
                    );
                    if let Some(ref rep) = self.report {
                        ui.add_space(6.0);
                        ui.label(format!(
                            "Installed {} file(s) (backed up {} pre-existing file(s)).",
                            rep.installed_files_count, rep.backed_up_files_count
                        ));
                        ui.label(format!("Target: {}", rep.target_dir.display()));
                        ui.label("To remove cleanly anytime, run Uninstall_SkyrimAIVoiceMod.exe in your Skyrim folder or Windows Add/Remove Programs.");
                    }
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.launch_after_finish, "Launch Skyrim AI Control Center");
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                        if ui.button("Finish").clicked() {
                            if self.launch_after_finish {
                                let launcher = PathBuf::from(self.target_dir.trim())
                                    .join("SkyrimAIVoiceMod")
                                    .join("skyrim-ai-launcher.exe");
                                if launcher.is_file() {
                                    let _ = Command::new(&launcher).spawn();
                                }
                            }
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
            }
        });
    }
}

fn default_payload_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let p = parent.join("payload");
            if p.is_dir() {
                return p;
            }
        }
    }
    PathBuf::from("payload")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--silent-install") {
        let target = args
            .get(pos + 1)
            .ok_or("Missing target directory after --silent-install")?;
        let payload = args
            .iter()
            .position(|a| a == "--payload-dir")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(default_payload_dir);
        let no_reg = args.iter().any(|a| a == "--no-registry");
        let rep = install_mod(&payload, &PathBuf::from(target), !no_reg)?;
        println!(
            "Installed {} files (backed up {}) to {}",
            rep.installed_files_count,
            rep.backed_up_files_count,
            rep.target_dir.display()
        );
        return Ok(());
    }

    let payload_dir = args
        .iter()
        .position(|a| a == "--payload-dir")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(default_payload_dir);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([520.0, 320.0])
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "Skyrim AI Voice Mod Setup",
        options,
        Box::new(|_cc| Ok(Box::new(InstallerWizardApp::new(payload_dir)))),
    )?;
    Ok(())
}
