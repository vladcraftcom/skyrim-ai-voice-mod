#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod process_manager;

use adapter_transport_ws::EnvHttpDebugCallback;
use config::{
    detect_ollama_binary, detect_project_root, is_local_host, AdapterChoice, LauncherConfig,
    OPENAI_MODELS, RECOMMENDED_OLLAMA_MODELS,
};
use domain::DebugCallbackPort;
use eframe::egui;
use process_manager::{ConnectionTestResult, LauncherController, StackStatus};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

enum AsyncEvent {
    ConnectionTested(ConnectionTestResult),
    StartFinished(Result<StackStatus, String>),
    StopFinished,
    PullFinished(Result<String, String>),
}

struct SkyrimAiLauncherApp {
    project_root: PathBuf,
    cfg: LauncherConfig,
    controller: Arc<tokio::sync::Mutex<LauncherController>>,
    logs: Arc<Mutex<VecDeque<String>>>,
    runtime: Arc<tokio::runtime::Runtime>,
    debug_cb: Arc<dyn DebugCallbackPort>,

    ollama_models: Vec<String>,
    connection_result: Option<ConnectionTestResult>,
    busy_action: Option<String>,
    show_logs: bool,

    tx: std::sync::mpsc::Sender<AsyncEvent>,
    rx: std::sync::mpsc::Receiver<AsyncEvent>,
}

impl SkyrimAiLauncherApp {
    fn new() -> Self {
        let project_root = detect_project_root();
        let cfg = LauncherConfig::load_or_default(&project_root);
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let controller = LauncherController::new(debug_cb.clone());
        let logs = controller.logs_handle();
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to create tokio runtime"),
        );
        let (tx, rx) = std::sync::mpsc::channel();

        let mut app = Self {
            project_root,
            cfg,
            controller: Arc::new(tokio::sync::Mutex::new(controller)),
            logs,
            runtime,
            debug_cb,
            ollama_models: Vec::new(),
            connection_result: None,
            busy_action: None,
            show_logs: true,
            tx,
            rx,
        };

        if app.cfg.adapter == AdapterChoice::Ollama {
            app.trigger_test_connection();
        }
        app
    }

    fn trigger_test_connection(&mut self) {
        self.busy_action = Some("Testing connection...".to_string());
        let adapter = self.cfg.adapter;
        let host = self.cfg.active_host().to_string();
        let api_key = self.cfg.openai_api_key.clone();
        let debug_cb = self.debug_cb.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let res = LauncherController::test_connection(adapter, &host, &api_key, debug_cb).await;
            let _ = tx.send(AsyncEvent::ConnectionTested(res));
        });
    }

    fn trigger_start(&mut self) {
        let _ = self.cfg.save(&self.project_root);
        self.busy_action = Some("Starting AI stack...".to_string());
        let cfg = self.cfg.clone();
        let root = self.project_root.clone();
        let controller = self.controller.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let result = {
                let mut guard = controller.lock().await;
                guard.start_stack(&cfg, &root).await
            };
            let _ = tx.send(AsyncEvent::StartFinished(result));
        });
    }

    fn trigger_stop(&mut self) {
        self.busy_action = Some("Stopping stack...".to_string());
        let controller = self.controller.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            {
                let mut guard = controller.lock().await;
                guard.stop_all().await;
            }
            let _ = tx.send(AsyncEvent::StopFinished);
        });
    }

    fn trigger_pull_ollama_model(&mut self) {
        let model = self.cfg.ollama_model.trim().to_string();
        if model.is_empty() {
            return;
        }
        let Some(ollama_bin) = detect_ollama_binary(self.cfg.ollama_bin_path.as_deref()) else {
            self.connection_result = Some(ConnectionTestResult {
                ok: false,
                summary: "ollama.exe not found locally".to_string(),
                models: Vec::new(),
                elapsed_ms: 0,
            });
            return;
        };
        self.busy_action = Some(format!("Pulling {model}..."));
        let host = self.cfg.ollama_host.clone();
        let logs = self.logs.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            if let Ok(mut g) = logs.lock() {
                g.push_back(format!("[launcher] Running `ollama pull {model}`..."));
            }
            let mut cmd = Command::new(ollama_bin);
            cmd.args(["pull", &model]).env("OLLAMA_HOST", &host);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let res = match cmd.output() {
                Ok(out) if out.status.success() => Ok(model),
                Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AsyncEvent::PullFinished(res));
        });
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AsyncEvent::ConnectionTested(res) => {
                    self.busy_action = None;
                    if self.cfg.adapter == AdapterChoice::Ollama && res.ok {
                        self.ollama_models = res.models.clone();
                        if !self.ollama_models.is_empty()
                            && !self.ollama_models.contains(&self.cfg.ollama_model)
                        {
                            self.cfg.ollama_model = self.ollama_models[0].clone();
                        }
                    }
                    self.connection_result = Some(res);
                }
                AsyncEvent::StartFinished(res) => {
                    self.busy_action = None;
                    if let Err(err) = res {
                        if let Ok(mut g) = self.logs.lock() {
                            g.push_back(format!("[launcher] START ERROR: {err}"));
                        }
                    }
                }
                AsyncEvent::StopFinished => {
                    self.busy_action = None;
                }
                AsyncEvent::PullFinished(res) => {
                    self.busy_action = None;
                    match res {
                        Ok(model) => {
                            if let Ok(mut g) = self.logs.lock() {
                                g.push_back(format!("[launcher] Pulled model `{model}`."));
                            }
                            self.trigger_test_connection();
                        }
                        Err(e) => {
                            if let Ok(mut g) = self.logs.lock() {
                                g.push_back(format!("[launcher] Pull failed: {e}"));
                            }
                        }
                    }
                }
            }
        }
    }

    fn model_options(&self) -> Vec<String> {
        match self.cfg.adapter {
            AdapterChoice::Ollama => {
                if !self.ollama_models.is_empty() {
                    self.ollama_models.clone()
                } else {
                    RECOMMENDED_OLLAMA_MODELS
                        .iter()
                        .map(|s| s.to_string())
                        .collect()
                }
            }
            AdapterChoice::OpenAi => OPENAI_MODELS.iter().map(|s| s.to_string()).collect(),
        }
    }
}

impl eframe::App for SkyrimAiLauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();

        let status = self
            .controller
            .try_lock()
            .map(|mut c| c.status())
            .unwrap_or_default();

        if status.running || self.busy_action.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Skyrim AI Control Center");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, color) = if status.running && status.sidecar_ready {
                        ("RUNNING", egui::Color32::from_rgb(76, 195, 118))
                    } else if self.busy_action.is_some() {
                        ("WORKING...", egui::Color32::from_rgb(235, 185, 75))
                    } else {
                        ("STOPPED", egui::Color32::from_rgb(155, 160, 170))
                    };
                    ui.colored_label(color, egui::RichText::new(label).strong());
                });
            });
            ui.separator();
            ui.add_space(6.0);

            let inputs_enabled = !status.running && self.busy_action.is_none();

            egui::Grid::new("launcher_form")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    // Row 1: AI Adapter Dropdown
                    ui.label("AI Adapter:");
                    let prev_adapter = self.cfg.adapter;
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        egui::ComboBox::from_id_salt("adapter_combo")
                            .selected_text(self.cfg.adapter.label())
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.cfg.adapter,
                                    AdapterChoice::Ollama,
                                    AdapterChoice::Ollama.label(),
                                );
                                ui.selectable_value(
                                    &mut self.cfg.adapter,
                                    AdapterChoice::OpenAi,
                                    AdapterChoice::OpenAi.label(),
                                );
                            });
                    });
                    if self.cfg.adapter != prev_adapter {
                        self.connection_result = None;
                        let _ = self.cfg.save(&self.project_root);
                    }
                    ui.end_row();

                    // Row 2: Host URL + Test Connection
                    ui.label("Host URL:");
                    ui.horizontal(|ui| {
                        ui.add_enabled(
                            inputs_enabled,
                            egui::TextEdit::singleline(self.cfg.active_host_mut())
                                .desired_width(210.0),
                        );
                        if ui
                            .add_enabled(
                                self.busy_action.is_none(),
                                egui::Button::new("Test Connection"),
                            )
                            .clicked()
                        {
                            let _ = self.cfg.save(&self.project_root);
                            self.trigger_test_connection();
                        }
                    });
                    ui.end_row();

                    // Row 3: Model Dropdown (dynamic by adapter)
                    ui.label("Model:");
                    let options = self.model_options();
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(inputs_enabled, |ui| {
                            let current = self.cfg.active_model().to_string();
                            egui::ComboBox::from_id_salt("model_combo")
                                .selected_text(current)
                                .width(210.0)
                                .show_ui(ui, |ui| {
                                    for m in &options {
                                        ui.selectable_value(
                                            self.cfg.active_model_mut(),
                                            m.clone(),
                                            m,
                                        );
                                    }
                                });
                        });
                        if self.cfg.adapter == AdapterChoice::Ollama
                            && is_local_host(&self.cfg.ollama_host)
                            && self.ollama_models.is_empty()
                        {
                            if ui
                                .add_enabled(inputs_enabled, egui::Button::new("Pull"))
                                .on_hover_text("Download selected model into local Ollama")
                                .clicked()
                            {
                                self.trigger_pull_ollama_model();
                            }
                        }
                    });
                    ui.end_row();

                    // Row 4: Debug Mode boolean toggle (off by default so harness callbacks never flood during play)
                    ui.label("Debug Mode:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        if ui
                            .checkbox(&mut self.cfg.debug_mode, "Send harness debug callbacks")
                            .on_hover_text("Off by default (MULTITOOL_DEBUG_MODE=0) so play sessions do not flood callbacks into the harness.")
                            .changed()
                        {
                            let _ = self.cfg.save(&self.project_root);
                        }
                    });
                    ui.end_row();

                    // Row 5: Optional Morrowind/Fallout-style Universal NPC Mortality toggle (M29-2, #540)
                    ui.label("Mortality:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        if ui
                            .checkbox(
                                &mut self.cfg.universal_mortality,
                                "Universal NPC Mortality (Morrowind/Fallout Mode)",
                            )
                            .on_hover_text("Removes essential/protected immortality from quest NPCs. Killing key characters triggers emergent succession/retaliation arcs.")
                            .changed()
                        {
                            let _ = self.cfg.save(&self.project_root);
                        }
                    });
                    ui.end_row();
                });

            // Inline connection test feedback
            if let Some(ref conn) = self.connection_result {
                ui.add_space(4.0);
                let color = if conn.ok {
                    egui::Color32::from_rgb(76, 195, 118)
                } else {
                    egui::Color32::from_rgb(230, 95, 95)
                };
                ui.colored_label(color, &conn.summary);
            }
            if let Some(ref busy) = self.busy_action {
                ui.add_space(4.0);
                ui.colored_label(egui::Color32::from_rgb(235, 185, 75), busy);
            }

            ui.add_space(12.0);

            // Primary Start / Stop buttons
            ui.horizontal(|ui| {
                let start_btn = egui::Button::new(
                    egui::RichText::new("  Start  ").size(16.0).strong(),
                )
                .fill(egui::Color32::from_rgb(42, 138, 82))
                .min_size(egui::vec2(140.0, 36.0));
                if ui.add_enabled(inputs_enabled, start_btn).clicked() {
                    self.trigger_start();
                }

                ui.add_space(10.0);

                let stop_btn = egui::Button::new(
                    egui::RichText::new("  Stop  ").size(16.0).strong(),
                )
                .fill(egui::Color32::from_rgb(175, 52, 52))
                .min_size(egui::vec2(140.0, 36.0));
                if ui
                    .add_enabled(status.running && self.busy_action.is_none(), stop_btn)
                    .clicked()
                {
                    self.trigger_stop();
                }
            });

            // Compact live process & endpoint status strip
            ui.add_space(10.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if let Some(pid) = status.sidecar_pid {
                    ui.label(format!("Sidecar PID: {pid}"));
                    ui.label("|");
                }
                if let Some(pid) = status.ollama_pid {
                    ui.label(format!("Ollama PID: {pid}"));
                    ui.label("|");
                } else if status.running && status.ollama_external {
                    ui.label("Ollama: external");
                    ui.label("|");
                }
                ui.label(format!("WS: {}", self.cfg.sidecar_addr));
                ui.label("|");
                ui.label(format!("API: {}", self.cfg.dashboard_addr));
            });

            // Collapsible live logs
            ui.add_space(6.0);
            ui.checkbox(&mut self.show_logs, "Logs");
            if self.show_logs {
                let log_lines: Vec<String> = self
                    .logs
                    .lock()
                    .map(|g| g.iter().cloned().collect())
                    .unwrap_or_default();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for line in &log_lines {
                            ui.monospace(line);
                        }
                    });
            }
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Strict zero-orphan guarantee on window close.
        let _ = self.cfg.save(&self.project_root);
        let controller = self.controller.clone();
        self.runtime.block_on(async move {
            let mut ctrl = controller.lock().await;
            let _ = ctrl.stop_all_sync();
        });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([490.0, 460.0])
            .with_min_inner_size([450.0, 380.0])
            .with_title("Skyrim AI Control Center"),
        ..Default::default()
    };
    eframe::run_native(
        "Skyrim AI Control Center",
        options,
        Box::new(|_cc| Ok(Box::new(SkyrimAiLauncherApp::new()))),
    )
}
