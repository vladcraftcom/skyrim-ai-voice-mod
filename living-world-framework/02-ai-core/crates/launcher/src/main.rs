#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod process_manager;

use adapter_transport_ws::EnvHttpDebugCallback;
use config::{
    detect_ollama_binary, detect_project_root, detect_skse_loader, is_local_host,
    world_language_label, AdapterChoice, AdapterInstallStatus, LIVE_FAST_MODELS, LauncherConfig,
    OPENAI_MODELS, RECOMMENDED_OLLAMA_MODELS, VoiceEngineChoice, WORLD_LANGUAGES,
};
use domain::DebugCallbackPort;
use eframe::egui;
use process_manager::{
    run_installer_script, ConnectionTestResult, LauncherController, StackStatus,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

enum AsyncEvent {
    ConnectionTested(ConnectionTestResult),
    StartFinished(Result<StackStatus, String>),
    StopFinished,
    PullFinished(Result<String, String>),
    VoiceNodesChecked(String),
    InstallFinished {
        adapter: String,
        result: Result<(), String>,
    },
}

struct SkyrimAiLauncherApp {
    project_root: PathBuf,
    cfg: LauncherConfig,
    install_status: AdapterInstallStatus,
    controller: Arc<tokio::sync::Mutex<LauncherController>>,
    logs: Arc<Mutex<VecDeque<String>>>,
    runtime: Arc<tokio::runtime::Runtime>,
    debug_cb: Arc<dyn DebugCallbackPort>,

    ollama_models: Vec<String>,
    connection_result: Option<ConnectionTestResult>,
    voice_nodes_status: Option<String>,
    busy_action: Option<String>,
    show_logs: bool,

    tx: std::sync::mpsc::Sender<AsyncEvent>,
    rx: std::sync::mpsc::Receiver<AsyncEvent>,
}

impl SkyrimAiLauncherApp {
    fn new() -> Self {
        let project_root = detect_project_root();
        let cfg = LauncherConfig::load_or_default(&project_root);
        let install_status = AdapterInstallStatus::detect(&project_root, &cfg);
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
            install_status,
            controller: Arc::new(tokio::sync::Mutex::new(controller)),
            logs,
            runtime,
            debug_cb,
            ollama_models: Vec::new(),
            connection_result: None,
            voice_nodes_status: None,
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

    fn selected_stack_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.cfg.adapter == AdapterChoice::Ollama {
            parts.push("Ollama");
        }
        if self.cfg.voice_engine == VoiceEngineChoice::LocalOmniVoice {
            parts.push("OmniVoice CUDA");
        }
        if self.cfg.voice_engine == VoiceEngineChoice::LocalXttsCuda {
            parts.push("XTTS-v2 CUDA");
        }
        if self.cfg.rvc_enabled {
            parts.push("RVC v2");
        }
        parts.push("Sidecar");
        parts.join(" + ")
    }

    fn trigger_install_adapter(&mut self, adapter: &'static str, script_rel_path: &'static str) {
        self.show_logs = true;
        self.busy_action = Some(format!("Installing {adapter} (see Logs)..."));
        let root = self.project_root.clone();
        let logs = self.logs.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = run_installer_script(adapter, script_rel_path, &root, logs);
            let _ = tx.send(AsyncEvent::InstallFinished {
                adapter: adapter.to_string(),
                result,
            });
        });
    }

    fn trigger_launch_skyrim(&mut self) {
        let Some(skse) = detect_skse_loader() else {
            if let Ok(mut g) = self.logs.lock() {
                g.push_back("[launcher] skse64_loader.exe not found in standard Steam library paths.".to_string());
            }
            return;
        };
        let mut cmd = Command::new(&skse);
        if let Some(dir) = skse.parent() {
            cmd.current_dir(dir);
        }
        match cmd.spawn() {
            Ok(_) => {
                if let Ok(mut g) = self.logs.lock() {
                    g.push_back(format!("[launcher] Launched Skyrim SE via {}", skse.display()));
                }
            }
            Err(e) => {
                if let Ok(mut g) = self.logs.lock() {
                    g.push_back(format!("[launcher] Failed to launch SKSE: {e}"));
                }
            }
        }
    }

    fn emit_ports_configured(&self) {
        let cb = self.debug_cb.clone();
        let payload = serde_json::json!({
            "sidecar_addr": self.cfg.sidecar_addr,
            "dashboard_addr": self.cfg.dashboard_addr,
            "xtts_server_url": self.cfg.xtts_server_url,
            "omnivoice_server_url": self.cfg.omnivoice_server_url,
            "rvc_server_url": self.cfg.rvc_server_url,
        });
        self.runtime.spawn(async move {
            cb.emit("launcher:ports_configured", payload).await;
        });
    }

    fn trigger_check_voice_nodes(&mut self) {
        self.voice_nodes_status = Some("Checking OmniVoice, XTTS & RVC...".to_string());
        let omni_url = self.cfg.omnivoice_server_url.trim_end_matches('/').to_string();
        let xtts_url = self.cfg.xtts_server_url.trim_end_matches('/').to_string();
        let rvc_url = self.cfg.rvc_server_url.trim_end_matches('/').to_string();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(2))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            let probe = |url: String| {
                let c = client.clone();
                async move {
                    if url.is_empty() {
                        return "unset".to_string();
                    }
                    match c.get(format!("{url}/health")).send().await {
                        Ok(r) if r.status().is_success() => {
                            let dev = r
                                .json::<serde_json::Value>()
                                .await
                                .ok()
                                .and_then(|v| v.get("device").and_then(|d| d.as_str()).map(str::to_string))
                                .unwrap_or_else(|| "ok".to_string());
                            format!("OK ({dev})")
                        }
                        Ok(r) => format!("HTTP {}", r.status().as_u16()),
                        Err(_) => "offline".to_string(),
                    }
                }
            };
            let (omni_st, xtts_st, rvc_st) = tokio::join!(probe(omni_url), probe(xtts_url), probe(rvc_url));
            let _ = tx.send(AsyncEvent::VoiceNodesChecked(format!(
                "OmniVoice: {omni_st}  |  XTTS: {xtts_st}  |  RVC: {rvc_st}"
            )));
        });
    }

    fn trigger_test_connection(&mut self) {
        self.busy_action = Some("Testing connection...".to_string());
        let adapter = self.cfg.adapter;
        let host = self.cfg.active_host().to_string();
        let api_key = self.cfg.resolved_openai_api_key(&self.project_root);
        let debug_cb = self.debug_cb.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let res = LauncherController::test_connection(adapter, &host, &api_key, debug_cb).await;
            let _ = tx.send(AsyncEvent::ConnectionTested(res));
        });
    }

    fn trigger_start(&mut self) {
        let _ = self.cfg.save(&self.project_root);
        self.emit_ports_configured();
        let stack_label = self.selected_stack_summary();
        self.busy_action = Some(format!("Starting {stack_label}..."));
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
                AsyncEvent::VoiceNodesChecked(status) => {
                    self.voice_nodes_status = Some(status);
                }
                AsyncEvent::InstallFinished { adapter, result } => {
                    self.busy_action = None;
                    self.install_status = AdapterInstallStatus::detect(&self.project_root, &self.cfg);
                    if let Err(err) = result {
                        if let Ok(mut g) = self.logs.lock() {
                            g.push_back(format!("[installer:{adapter}] FAILED: {err}"));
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

                    // Row 4: Language Dropdown (all major world languages + Auto-detect)
                    ui.label("Language:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        let prev_lang = self.cfg.language.clone();
                        egui::ComboBox::from_id_salt("language_combo")
                            .selected_text(world_language_label(&self.cfg.language))
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for (code, label) in WORLD_LANGUAGES {
                                    ui.selectable_value(
                                        &mut self.cfg.language,
                                        (*code).to_string(),
                                        *label,
                                    );
                                }
                            });
                        if self.cfg.language != prev_lang {
                            let _ = self.cfg.save(&self.project_root);
                        }
                    });
                    ui.end_row();

                    // Row 4b: Voice Engine Dropdown (Cloud OpenAI / Local XTTS-v2 CUDA / Local Lightweight CPU)
                    ui.label("Voice Engine:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        ui.horizontal(|ui| {
                            let prev_ve = self.cfg.voice_engine;
                            egui::ComboBox::from_id_salt("voice_engine_combo")
                                .selected_text(self.cfg.voice_engine.label())
                                .width(235.0)
                                .show_ui(ui, |ui| {
                                    for choice in [
                                        VoiceEngineChoice::CloudOpenAi,
                                        VoiceEngineChoice::LocalOmniVoice,
                                        VoiceEngineChoice::LocalXttsCuda,
                                        VoiceEngineChoice::LocalLightweightCpu,
                                    ] {
                                        ui.selectable_value(
                                            &mut self.cfg.voice_engine,
                                            choice,
                                            choice.label(),
                                        );
                                    }
                                });
                            if self.cfg.voice_engine != prev_ve {
                                let _ = self.cfg.save(&self.project_root);
                            }
                            if self.cfg.voice_engine == VoiceEngineChoice::LocalOmniVoice {
                                let (badge, color, btn_lbl) =
                                    if self.install_status.omnivoice_installed {
                                        ("Installed", egui::Color32::from_rgb(76, 195, 118), "Reinstall")
                                    } else {
                                        ("Missing", egui::Color32::from_rgb(235, 185, 75), "Install OmniVoice")
                                    };
                                ui.colored_label(color, badge);
                                if ui.small_button(btn_lbl).clicked() {
                                    self.trigger_install_adapter(
                                        "OmniVoice",
                                        "scripts/setup-omnivoice-cuda.ps1",
                                    );
                                }
                            }
                            if self.cfg.voice_engine == VoiceEngineChoice::LocalXttsCuda {
                                let (badge, color, btn_lbl) = if self.install_status.xtts_installed {
                                    ("Installed", egui::Color32::from_rgb(76, 195, 118), "Reinstall")
                                } else {
                                    ("Missing", egui::Color32::from_rgb(235, 185, 75), "Install XTTS")
                                };
                                ui.colored_label(color, badge);
                                if ui.small_button(btn_lbl).clicked() {
                                    self.trigger_install_adapter("XTTS", "scripts/setup-xtts-cuda.ps1");
                                }
                            }
                        });
                    });
                    ui.end_row();

                    // Row 4c: Optional Streaming RVC Voice-to-Voice (local RTX GPU or remote LAN Linux host)
                    ui.label("RVC Voice-to-Voice:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(&mut self.cfg.rvc_enabled, "Enable RVC (.pth)")
                                .on_hover_text("Pipes NPC voice through local/Docker RVC v2 Skyrim voice models. Pressing Start automatically launches local rvc_server when enabled!")
                                .changed()
                            {
                                let _ = self.cfg.save(&self.project_root);
                            }
                            let (badge, color, btn_lbl) = if self.install_status.rvc_installed {
                                ("Installed", egui::Color32::from_rgb(76, 195, 118), "Reinstall")
                            } else {
                                ("Missing", egui::Color32::from_rgb(235, 185, 75), "Install RVC")
                            };
                            ui.colored_label(color, badge);
                            if ui.small_button(btn_lbl).clicked() {
                                self.trigger_install_adapter("RVC", "scripts/setup-rvc-cuda.ps1");
                            }
                        });
                    });
                    ui.end_row();

                    // Row 4c-2: Natural NPC Speech Speed (M49-1, journal#868)
                    ui.label("Speech Speed:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Slider::new(&mut self.cfg.voice_speech_speed, 0.75..=1.50)
                                        .step_by(0.02)
                                        .suffix("x"),
                                )
                                .on_hover_text("Controls OpenAI Realtime & TTS speaking tempo (1.28x default for snappy natural Skyrim dialogue; RVC preserves this tempo).")
                                .changed()
                            {
                                let _ = self.cfg.save(&self.project_root);
                            }
                            if ui.small_button("Reset 1.28x").clicked() {
                                self.cfg.voice_speech_speed = 1.28;
                                let _ = self.cfg.save(&self.project_root);
                            }
                        });
                    });
                    ui.end_row();

                    // Row 4d: Editable Ports & Voice Node Endpoints (Sidecar, Dashboard, XTTS, RVC + Health Probe)
                    ui.label("Ports & Nodes:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        egui::CollapsingHeader::new("Edit All Ports & Voice Node URLs")
                            .id_salt("ports_and_nodes_header")
                            .default_open(false)
                            .show(ui, |ui| {
                                egui::Grid::new("ports_nodes_grid")
                                    .num_columns(2)
                                    .spacing([8.0, 4.0])
                                    .show(ui, |ui| {
                                        let mut changed = false;
                                        ui.label("Sidecar WS:");
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.cfg.sidecar_addr)
                                                    .desired_width(190.0)
                                                    .hint_text("127.0.0.1:17420"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        ui.label("Dashboard HTTP:");
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.cfg.dashboard_addr)
                                                    .desired_width(190.0)
                                                    .hint_text("0.0.0.0:17421"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        ui.label("OmniVoice URL:");
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.cfg.omnivoice_server_url)
                                                    .desired_width(190.0)
                                                    .hint_text("http://127.0.0.1:8789"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        ui.label("XTTS Server URL:");
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.cfg.xtts_server_url)
                                                    .desired_width(190.0)
                                                    .hint_text("http://127.0.0.1:17425"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        ui.label("RVC Server URL:");
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.cfg.rvc_server_url)
                                                    .desired_width(190.0)
                                                    .hint_text("http://127.0.0.1:17426"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        if changed {
                                            let _ = self.cfg.save(&self.project_root);
                                            self.emit_ports_configured();
                                        }
                                    });
                                ui.horizontal(|ui| {
                                    if ui.button("Check XTTS / RVC Health").clicked() {
                                        self.trigger_check_voice_nodes();
                                    }
                                    if let Some(st) = &self.voice_nodes_status {
                                        ui.label(st);
                                    }
                                });
                            });
                    });
                    ui.end_row();

                    // Row 5: Debug Mode boolean toggle (off by default so harness callbacks never flood during play)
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

                    // Row 6: Live Dialogue Adapter (Fast Realtime / Nano vs Same as Background, M37-3 #687)
                    ui.label("Live Dialogue:");
                    ui.add_enabled_ui(inputs_enabled, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.cfg.fast_live_dialogue_enabled,
                                    "Fast Live API",
                                )
                                .on_hover_text("Routes 1-on-1 live dialogues & street crowd chat to ultra-fast OpenAI Realtime/Nano API while keeping background worldview/Director on the AI Adapter above (shared per-NPC history).")
                                .changed()
                            {
                                let _ = self.cfg.save(&self.project_root);
                            }
                            if self.cfg.fast_live_dialogue_enabled {
                                egui::ComboBox::from_id_salt("live_fast_model_combo")
                                    .selected_text(&self.cfg.live_dialogue_model)
                                    .width(175.0)
                                    .show_ui(ui, |ui| {
                                        for m in LIVE_FAST_MODELS {
                                            if ui
                                                .selectable_label(
                                                    self.cfg.live_dialogue_model == *m,
                                                    *m,
                                                )
                                                .clicked()
                                            {
                                                self.cfg.live_dialogue_model = (*m).to_string();
                                                let _ = self.cfg.save(&self.project_root);
                                            }
                                        }
                                    });
                            } else {
                                ui.weak("(same as AI Adapter)");
                            }
                        });
                    });
                    ui.end_row();

                    // Row 7: Optional OpenAI API Key field when OpenAI or Fast Live API is active
                    if self.cfg.adapter == AdapterChoice::OpenAi
                        || self.cfg.fast_live_dialogue_enabled
                    {
                        ui.label("OpenAI Key:");
                        ui.add_enabled_ui(inputs_enabled, |ui| {
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.cfg.openai_api_key)
                                        .password(true)
                                        .hint_text("sk-... (or from .env)")
                                        .desired_width(260.0),
                                )
                                .changed()
                            {
                                let _ = self.cfg.save(&self.project_root);
                            }
                        });
                        ui.end_row();
                    }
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

            // Primary Start / Stop / Launch Skyrim buttons
            let stack_summary = self.selected_stack_summary();
            ui.horizontal(|ui| {
                let start_btn = egui::Button::new(
                    egui::RichText::new("  Start Stack  ").size(15.0).strong(),
                )
                .fill(egui::Color32::from_rgb(42, 138, 82))
                .min_size(egui::vec2(140.0, 36.0));
                if ui
                    .add_enabled(inputs_enabled, start_btn)
                    .on_hover_text(format!("Starts all selected adapters: {stack_summary}"))
                    .clicked()
                {
                    self.trigger_start();
                }

                ui.add_space(8.0);

                let stop_btn = egui::Button::new(
                    egui::RichText::new("  Stop All  ").size(15.0).strong(),
                )
                .fill(egui::Color32::from_rgb(175, 52, 52))
                .min_size(egui::vec2(120.0, 36.0));
                if ui
                    .add_enabled(self.busy_action.is_none(), stop_btn)
                    .on_hover_text("Stops Sidecar, OmniVoice, RVC, XTTS, and Ollama cleanly (zero orphans)")
                    .clicked()
                {
                    self.trigger_stop();
                }

                ui.add_space(8.0);

                let game_btn = egui::Button::new(
                    egui::RichText::new(" Launch Skyrim (SKSE) ").size(14.0).strong(),
                )
                .fill(egui::Color32::from_rgb(56, 102, 168))
                .min_size(egui::vec2(165.0, 36.0));
                if ui
                    .add_enabled(self.install_status.skse_found, game_btn)
                    .on_hover_text("Launches Skyrim Special Edition via skse64_loader.exe")
                    .clicked()
                {
                    self.trigger_launch_skyrim();
                }
            });

            // Compact live process & endpoint status strip
            ui.add_space(10.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if let Some(pid) = status.sidecar_pid {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        format!("Sidecar PID: {pid}"),
                    );
                    ui.label("|");
                }
                if let Some(pid) = status.rvc_pid {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        format!("RVC PID: {pid}"),
                    );
                    ui.label("|");
                } else if status.running && status.rvc_external {
                    ui.colored_label(egui::Color32::from_rgb(76, 195, 118), "RVC: external");
                    ui.label("|");
                }
                if let Some(pid) = status.omnivoice_pid {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        format!("OmniVoice PID: {pid}"),
                    );
                    ui.label("|");
                } else if status.running && status.omnivoice_external {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        "OmniVoice: external",
                    );
                    ui.label("|");
                }
                if let Some(pid) = status.xtts_pid {
                    ui.colored_label(
                        egui::Color32::from_rgb(76, 195, 118),
                        format!("XTTS PID: {pid}"),
                    );
                    ui.label("|");
                } else if status.running && status.xtts_external {
                    ui.colored_label(egui::Color32::from_rgb(76, 195, 118), "XTTS: external");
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
            .with_inner_size([560.0, 640.0])
            .with_min_inner_size([520.0, 500.0])
            .with_title("Skyrim AI Control Center"),
        ..Default::default()
    };
    eframe::run_native(
        "Skyrim AI Control Center",
        options,
        Box::new(|_cc| Ok(Box::new(SkyrimAiLauncherApp::new()))),
    )
}
