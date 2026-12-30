use adapter_llm::OllamaClient;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULT_OLLAMA_HOST: &str = "http://127.0.0.1:11434";
pub const DEFAULT_OPENAI_HOST: &str = "https://api.openai.com/v1";

pub const OPENAI_MODELS: &[&str] = &[
    "gpt-5.4-nano",
    "gpt-5.4-mini",
    "gpt-4.1-mini",
    "gpt-4o-mini",
    "gpt-5.4",
    "gpt-4.1",
    "gpt-4o",
];

/// Fast / Realtime models for live 1-on-1 NPC dialogue & public crowd channel (M37-3, M39-4).
/// `(Streaming)` entries select the separate zero-STT chunked PCM streaming adapter (`openai-realtime-stream`),
/// while standard entries keep the buffered `openai-realtime` adapter untouched for instant rollback.
pub const LIVE_FAST_MODELS: &[&str] = &[
    "gpt-realtime-mini (Streaming)",
    "gpt-realtime (Streaming)",
    "gpt-realtime-mini",
    "gpt-realtime",
    "gpt-5.4-nano",
    "gpt-4o-mini",
];

pub const RECOMMENDED_OLLAMA_MODELS: &[&str] = &[
    "qwen2.5:7b",
    "llama3.1:8b",
    "gemma2:9b",
    "qwen2.5:14b",
];

/// World language options for explicit startup language selection in the launcher (journal#714).
/// Passed to `sidecar.exe` via `SKYRIM_AI_LANGUAGE` so quests, letters, HUD, and NPC dialogue
/// use the selected language immediately from startup.
pub const WORLD_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Auto-detect (Skyrim / Player)"),
    ("ru", "Русский (Russian)"),
    ("en", "English"),
    ("uk", "Українська (Ukrainian)"),
    ("de", "Deutsch (German)"),
    ("fr", "Français (French)"),
    ("es", "Español (Spanish)"),
    ("it", "Italiano (Italian)"),
    ("pl", "Polski (Polish)"),
    ("pt", "Português (Portuguese)"),
    ("ja", "日本語 (Japanese)"),
    ("zh", "中文 (Chinese)"),
    ("ko", "한국어 (Korean)"),
    ("tr", "Türkçe (Turkish)"),
    ("ar", "العربية (Arabic)"),
    ("cs", "Čeština (Czech)"),
    ("nl", "Nederlands (Dutch)"),
    ("sv", "Svenska (Swedish)"),
    ("no", "Norsk (Norwegian)"),
    ("da", "Dansk (Danish)"),
    ("fi", "Suomi (Finnish)"),
    ("hu", "Magyar (Hungarian)"),
    ("ro", "Română (Romanian)"),
    ("bg", "Български (Bulgarian)"),
    ("el", "Ελληνικά (Greek)"),
    ("he", "עברית (Hebrew)"),
    ("hi", "हिन्दी (Hindi)"),
    ("th", "ไทย (Thai)"),
    ("vi", "Tiếng Việt (Vietnamese)"),
    ("id", "Bahasa Indonesia (Indonesian)"),
    ("sr", "Српски (Serbian)"),
    ("hr", "Hrvatski (Croatian)"),
    ("sk", "Slovenčina (Slovak)"),
    ("be", "Беларуская (Belarusian)"),
    ("kk", "Қазақша (Kazakh)"),
    ("ka", "ქართული (Georgian)"),
];

pub fn world_language_label(code: &str) -> &'static str {
    WORLD_LANGUAGES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code.trim()))
        .map(|(_, label)| *label)
        .unwrap_or("Auto-detect (Skyrim / Player)")
}

/// Selectable TTS / Voice Engine mode in the launcher (M41-3, journal#570, #763).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEngineChoice {
    CloudOpenAi,
    LocalOmniVoice,
    LocalXttsCuda,
    LocalLightweightCpu,
}

impl Default for VoiceEngineChoice {
    fn default() -> Self {
        VoiceEngineChoice::LocalOmniVoice
    }
}

impl VoiceEngineChoice {
    pub fn label(self) -> &'static str {
        match self {
            VoiceEngineChoice::CloudOpenAi => "Cloud OpenAI (Realtime / TTS)",
            VoiceEngineChoice::LocalOmniVoice => "Local Authentic Skyrim Voices (OmniVoice CUDA)",
            VoiceEngineChoice::LocalXttsCuda => "Local Authentic Skyrim Voices (XTTS-v2 CUDA)",
            VoiceEngineChoice::LocalLightweightCpu => "Local Lightweight Voices (CPU / iGPU)",
        }
    }

    pub fn env_value(self) -> &'static str {
        match self {
            VoiceEngineChoice::CloudOpenAi => "cloud_openai",
            VoiceEngineChoice::LocalOmniVoice => "local_omnivoice",
            VoiceEngineChoice::LocalXttsCuda => "local_xtts_cuda",
            VoiceEngineChoice::LocalLightweightCpu => "local_lightweight_cpu",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterChoice {
    Ollama,
    OpenAi,
}

impl AdapterChoice {
    pub fn label(self) -> &'static str {
        match self {
            AdapterChoice::Ollama => "Ollama",
            AdapterChoice::OpenAi => "OpenAI",
        }
    }

    pub fn provider_env(self) -> &'static str {
        match self {
            AdapterChoice::Ollama => "ollama",
            AdapterChoice::OpenAi => "openai",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherConfig {
    pub adapter: AdapterChoice,
    pub ollama_host: String,
    pub ollama_model: String,
    pub openai_host: String,
    pub openai_model: String,
    #[serde(default)]
    pub openai_api_key: String,
    #[serde(default)]
    pub sidecar_path: Option<String>,
    #[serde(default)]
    pub ollama_bin_path: Option<String>,
    #[serde(default = "default_kg_db_path")]
    pub kg_db_path: String,
    #[serde(default = "default_sidecar_addr")]
    pub sidecar_addr: String,
    #[serde(default = "default_dashboard_addr")]
    pub dashboard_addr: String,
    #[serde(default)]
    pub debug_mode: bool,
    /// M29-2 (journal#540): Optional Morrowind/Fallout-style universal NPC mortality toggle.
    #[serde(default)]
    pub universal_mortality: bool,
    /// M37-3 (journal#687, #690): Route live 1-on-1 & public crowd dialogues to fast OpenAI Realtime / Nano API
    /// while keeping background worldview/banter/Director on the standard adapter.
    #[serde(default)]
    pub fast_live_dialogue_enabled: bool,
    #[serde(default = "default_live_dialogue_model")]
    pub live_dialogue_model: String,
    /// Explicit global language code (`"auto"`, `"ru"`, `"en"`, etc.) passed via `SKYRIM_AI_LANGUAGE`.
    #[serde(default = "default_language")]
    pub language: String,
    /// M41-3 (journal#570, #763): Selectable Voice Engine (`cloud_openai`, `local_xtts_cuda`, `local_lightweight_cpu`).
    #[serde(default)]
    pub voice_engine: VoiceEngineChoice,
    #[serde(default = "default_xtts_server_url")]
    pub xtts_server_url: String,
    /// M55-3 (journal#959, #963): Local k2-fsa/OmniVoice CUDA zero-shot voice cloning server URL.
    #[serde(default = "default_omnivoice_server_url")]
    pub omnivoice_server_url: String,
    /// M42-3 (journal#771, #778): Optional Streaming RVC Voice-to-Voice augmentation (local RTX or remote LAN 48GB Linux host).
    #[serde(default)]
    pub rvc_enabled: bool,
    #[serde(default = "default_rvc_server_url")]
    pub rvc_server_url: String,
    /// M49-1 (journal#868): Natural NPC speech speed multiplier (`0.75..=1.50`, default `1.28`),
    /// exported as `VOICE_SPEECH_SPEED` for OpenAI Realtime (`audio.output.speed`) & OpenAI TTS.
    #[serde(default = "default_voice_speech_speed")]
    pub voice_speech_speed: f32,
}

fn default_voice_speech_speed() -> f32 {
    1.28
}

fn default_xtts_server_url() -> String {
    "http://127.0.0.1:17425".to_string()
}

fn default_omnivoice_server_url() -> String {
    "http://127.0.0.1:8789".to_string()
}

fn default_rvc_server_url() -> String {
    "http://127.0.0.1:17426".to_string()
}

fn default_live_dialogue_model() -> String {
    LIVE_FAST_MODELS[0].to_string()
}

fn default_language() -> String {
    "auto".to_string()
}

fn default_kg_db_path() -> String {
    "data/skyrim_kg.sqlite".to_string()
}

fn default_sidecar_addr() -> String {
    "127.0.0.1:17420".to_string()
}

fn default_dashboard_addr() -> String {
    "0.0.0.0:17421".to_string()
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            adapter: AdapterChoice::Ollama,
            ollama_host: DEFAULT_OLLAMA_HOST.to_string(),
            ollama_model: RECOMMENDED_OLLAMA_MODELS[0].to_string(),
            openai_host: DEFAULT_OPENAI_HOST.to_string(),
            openai_model: OPENAI_MODELS[0].to_string(),
            openai_api_key: String::new(),
            sidecar_path: None,
            ollama_bin_path: None,
            kg_db_path: default_kg_db_path(),
            sidecar_addr: default_sidecar_addr(),
            dashboard_addr: default_dashboard_addr(),
            debug_mode: false,
            universal_mortality: false,
            fast_live_dialogue_enabled: false,
            live_dialogue_model: default_live_dialogue_model(),
            language: default_language(),
            voice_engine: VoiceEngineChoice::LocalOmniVoice,
            xtts_server_url: default_xtts_server_url(),
            omnivoice_server_url: default_omnivoice_server_url(),
            rvc_enabled: false,
            rvc_server_url: default_rvc_server_url(),
            voice_speech_speed: default_voice_speech_speed(),
        }
    }
}

impl LauncherConfig {
    pub fn active_host(&self) -> &str {
        match self.adapter {
            AdapterChoice::Ollama => &self.ollama_host,
            AdapterChoice::OpenAi => &self.openai_host,
        }
    }

    pub fn active_host_mut(&mut self) -> &mut String {
        match self.adapter {
            AdapterChoice::Ollama => &mut self.ollama_host,
            AdapterChoice::OpenAi => &mut self.openai_host,
        }
    }

    pub fn active_model(&self) -> &str {
        match self.adapter {
            AdapterChoice::Ollama => &self.ollama_model,
            AdapterChoice::OpenAi => &self.openai_model,
        }
    }

    pub fn active_model_mut(&mut self) -> &mut String {
        match self.adapter {
            AdapterChoice::Ollama => &mut self.ollama_model,
            AdapterChoice::OpenAi => &mut self.openai_model,
        }
    }

    pub fn dashboard_port(&self) -> u16 {
        self.dashboard_addr
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .unwrap_or(17421)
    }

    /// Resolves the effective OpenAI API key from GUI config, process env, or `.env`
    /// (`OPENAI_API_KEY` or `LLM_API_KEY` starting with `sk-`).
    pub fn resolved_openai_api_key(&self, project_root: &Path) -> String {
        if !self.openai_api_key.trim().is_empty() {
            return self.openai_api_key.trim().to_string();
        }
        if let Ok(v) = std::env::var("OPENAI_API_KEY")
            && !v.trim().is_empty()
        {
            return v.trim().to_string();
        }
        read_dotenv_key(project_root, "OPENAI_API_KEY")
            .or_else(|| {
                read_dotenv_key(project_root, "LLM_API_KEY")
                    .filter(|k| k.starts_with("sk-"))
            })
            .unwrap_or_default()
    }

    /// Loads `data/launcher_config.json` (falling back to defaults) and populates `openai_api_key` from `.env` if empty.
    pub fn load_or_default(project_root: &Path) -> Self {
        let cfg_path = config_file_path(project_root);
        let mut cfg = std::fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<LauncherConfig>(&raw).ok())
            .unwrap_or_default();

        if cfg.openai_model.trim().eq_ignore_ascii_case("gpt-5-nano")
            || cfg.openai_model.trim().eq_ignore_ascii_case("gpt-4.1-nano")
        {
            cfg.openai_model = "gpt-5.4-nano".to_string();
        }
        if cfg.live_dialogue_model.trim().eq_ignore_ascii_case("gpt-5-nano")
            || cfg.live_dialogue_model.trim().eq_ignore_ascii_case("gpt-4.1-nano")
        {
            cfg.live_dialogue_model = "gpt-5.4-nano".to_string();
        }
        if cfg.openai_api_key.trim().is_empty() {
            let resolved = cfg.resolved_openai_api_key(project_root);
            if !resolved.is_empty() {
                cfg.openai_api_key = resolved;
            }
        }
        cfg
    }

    /// Saves launcher settings to `data/launcher_config.json` (never writes raw API key if sourced from `.env`).
    pub fn save(&self, project_root: &Path) -> Result<(), String> {
        let cfg_path = config_file_path(project_root);
        if let Some(parent) = cfg_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut sanitized = self.clone();
        if read_dotenv_key(project_root, "OPENAI_API_KEY")
            .as_deref()
            == Some(sanitized.openai_api_key.as_str())
        {
            sanitized.openai_api_key.clear();
        }
        let json = serde_json::to_string_pretty(&sanitized).map_err(|e| e.to_string())?;
        std::fs::write(&cfg_path, json).map_err(|e| e.to_string())
    }

    /// Builds environment variables for `sidecar.exe` so BOTH NPCs and the Consequence/Quest Orchestrator use the selected adapter, host, and model.
    pub fn build_sidecar_env(&self, project_root: &Path) -> Vec<(String, String)> {
        let mut env = vec![
            ("KG_DB_PATH".to_string(), self.kg_db_path.clone()),
            ("SIDECAR_ADDR".to_string(), self.sidecar_addr.clone()),
            ("DASHBOARD_ADDR".to_string(), self.dashboard_addr.clone()),
            ("LLM_PROVIDER".to_string(), self.adapter.provider_env().to_string()),
            ("DIRECTOR_LLM_PROVIDER".to_string(), self.adapter.provider_env().to_string()),
            (
                "MULTITOOL_DEBUG_MODE".to_string(),
                if self.debug_mode { "1" } else { "0" }.to_string(),
            ),
            ("MULTITOOL_STEP_DEBUG".to_string(), "0".to_string()),
            (
                "SKYRIM_AI_UNIVERSAL_MORTALITY".to_string(),
                if self.universal_mortality { "1" } else { "0" }.to_string(),
            ),
        ];

        match self.adapter {
            AdapterChoice::Ollama => {
                let host = normalize_host(&self.ollama_host, DEFAULT_OLLAMA_HOST);
                let v1_url = OllamaClient::new(&host).openai_base_url();
                let model = if self.ollama_model.trim().is_empty() {
                    RECOMMENDED_OLLAMA_MODELS[0].to_string()
                } else {
                    self.ollama_model.trim().to_string()
                };
                env.push(("OLLAMA_HOST".to_string(), host));
                env.push(("LLM_BASE_URL".to_string(), v1_url.clone()));
                env.push(("LLM_MODEL".to_string(), model.clone()));
                env.push(("LLM_API_KEY".to_string(), "ollama".to_string()));
                env.push(("DIRECTOR_LLM_BASE_URL".to_string(), v1_url));
                env.push(("DIRECTOR_LLM_MODEL".to_string(), model));
                env.push(("DIRECTOR_LLM_API_KEY".to_string(), "ollama".to_string()));
            }
            AdapterChoice::OpenAi => {
                let base_url = normalize_host(&self.openai_host, DEFAULT_OPENAI_HOST);
                let model = if self.openai_model.trim().is_empty() {
                    OPENAI_MODELS[0].to_string()
                } else {
                    self.openai_model.trim().to_string()
                };
                let api_key = self.resolved_openai_api_key(project_root);
                env.push(("LLM_BASE_URL".to_string(), base_url.clone()));
                env.push(("LLM_MODEL".to_string(), model.clone()));
                env.push(("LLM_API_KEY".to_string(), api_key.clone()));
                env.push(("OPENAI_API_KEY".to_string(), api_key.clone()));
                env.push(("DIRECTOR_LLM_BASE_URL".to_string(), base_url));
                env.push(("DIRECTOR_LLM_MODEL".to_string(), model));
                env.push(("DIRECTOR_LLM_API_KEY".to_string(), api_key));
            }
        }

        if self.fast_live_dialogue_enabled {
            let raw_live_model = if self.live_dialogue_model.trim().is_empty() {
                LIVE_FAST_MODELS[0].to_string()
            } else {
                self.live_dialogue_model.trim().to_string()
            };
            let is_streaming = raw_live_model.to_ascii_lowercase().contains("(streaming)");
            let live_model = raw_live_model
                .replace(" (Streaming)", "")
                .replace(" (streaming)", "")
                .trim()
                .to_string();
            let is_realtime = live_model.to_ascii_lowercase().contains("realtime");
            let live_provider = if is_realtime && is_streaming {
                "openai-realtime-stream"
            } else if is_realtime {
                "openai-realtime"
            } else {
                "openai"
            };
            let live_base_url = if is_realtime {
                "wss://api.openai.com/v1/realtime".to_string()
            } else {
                normalize_host(&self.openai_host, DEFAULT_OPENAI_HOST)
            };
            let live_api_key = self.resolved_openai_api_key(project_root);
            env.push(("LIVE_LLM_PROVIDER".to_string(), live_provider.to_string()));
            env.push(("LIVE_LLM_MODEL".to_string(), live_model));
            env.push(("LIVE_LLM_BASE_URL".to_string(), live_base_url));
            if !live_api_key.is_empty() {
                env.push(("LIVE_LLM_API_KEY".to_string(), live_api_key));
            }
        }

        let lang = self.language.trim();
        if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
            env.push(("SKYRIM_AI_LANGUAGE".to_string(), lang.to_string()));
        }

        env.push((
            "TTS_ENGINE".to_string(),
            self.voice_engine.env_value().to_string(),
        ));
        if !self.xtts_server_url.trim().is_empty() {
            env.push((
                "XTTS_SERVER_URL".to_string(),
                self.xtts_server_url.trim().to_string(),
            ));
        }
        if !self.omnivoice_server_url.trim().is_empty() {
            env.push((
                "OMNIVOICE_URL".to_string(),
                self.omnivoice_server_url.trim().to_string(),
            ));
        }

        env.push((
            "RVC_ENABLED".to_string(),
            if self.rvc_enabled { "1" } else { "0" }.to_string(),
        ));
        if !self.rvc_server_url.trim().is_empty() {
            env.push((
                "RVC_SERVER_URL".to_string(),
                self.rvc_server_url.trim().to_string(),
            ));
        }

        let clamped_speed = if self.voice_speech_speed.is_finite() {
            self.voice_speech_speed.clamp(0.25, 1.50)
        } else {
            default_voice_speech_speed()
        };
        env.push((
            "VOICE_SPEECH_SPEED".to_string(),
            format!("{clamped_speed:.2}"),
        ));

        env
    }
}

pub fn config_file_path(project_root: &Path) -> PathBuf {
    project_root.join("data").join("launcher_config.json")
}

/// Resolves the project root containing `worlds/skyrim/world_pack.json` or `core/Cargo.toml`.
pub fn detect_project_root() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join("worlds").join("skyrim").join("world_pack.json").exists() {
                return ancestor.to_path_buf();
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            if ancestor.join("worlds").join("skyrim").join("world_pack.json").exists() {
                return ancestor.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn detect_sidecar_binary(project_root: &Path, configured: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = configured {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("sidecar.exe");
            if sibling.exists() {
                return Some(sibling);
            }
        }
    }
    let candidates = [
        project_root.join("core").join("target").join("release").join("sidecar.exe"),
        project_root.join("core").join("target").join("debug").join("sidecar.exe"),
        project_root.join("sidecar.exe"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn detect_ollama_binary(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = configured {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let candidate = PathBuf::from(local_app_data)
            .join("Programs")
            .join("Ollama")
            .join("ollama.exe");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ollama.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn normalize_host(raw: &str, default_host: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return default_host.to_string();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

/// Returns `true` when `url` points to the local machine (`localhost`, `127.0.0.1`, `[::1]`, `0.0.0.0`).
/// Remote LAN/WAN hosts (e.g. `http://192.168.1.50:11434`) return `false` so the launcher connects directly without spawning a local `ollama serve`.
pub fn is_local_host(url: &str) -> bool {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim());
    let authority = stripped.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | ""
    )
}

/// Extracts the TCP port from an HTTP/WS URL (e.g. `http://127.0.0.1:17426` -> `17426`),
/// falling back to `default_port` if omitted or invalid.
pub fn url_port(url: &str, default_port: u16) -> u16 {
    let stripped = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .or_else(|| url.trim().strip_prefix("ws://"))
        .or_else(|| url.trim().strip_prefix("wss://"))
        .unwrap_or(url.trim());
    let authority = stripped.split('/').next().unwrap_or("");
    let port_part = if let Some((_, after_bracket)) = authority.rsplit_once(']') {
        after_bracket.strip_prefix(':')
    } else {
        authority.rsplit_once(':').map(|(_, p)| p)
    };
    port_part
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(default_port)
}

/// Detects the Python executable inside `tools/rvc_server/.venv`.
pub fn detect_rvc_python(project_root: &Path) -> Option<PathBuf> {
    let candidates = [
        project_root
            .join("tools")
            .join("rvc_server")
            .join(".venv")
            .join("Scripts")
            .join("python.exe"),
        project_root
            .join("tools")
            .join("rvc_server")
            .join(".venv")
            .join("bin")
            .join("python"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn detect_rvc_server_script(project_root: &Path) -> Option<PathBuf> {
    let p = project_root.join("tools").join("rvc_server").join("server.py");
    p.exists().then_some(p)
}

/// Detects the Python executable inside `tools/xtts_server/.venv`.
pub fn detect_xtts_python(project_root: &Path) -> Option<PathBuf> {
    let candidates = [
        project_root
            .join("tools")
            .join("xtts_server")
            .join(".venv")
            .join("Scripts")
            .join("python.exe"),
        project_root
            .join("tools")
            .join("xtts_server")
            .join(".venv")
            .join("bin")
            .join("python"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn detect_xtts_server_script(project_root: &Path) -> Option<PathBuf> {
    let p = project_root.join("tools").join("xtts_server").join("server.py");
    p.exists().then_some(p)
}

/// Detects the Python executable inside `tools/omnivoice_server/.venv`.
pub fn detect_omnivoice_python(project_root: &Path) -> Option<PathBuf> {
    let candidates = [
        project_root
            .join("tools")
            .join("omnivoice_server")
            .join(".venv")
            .join("Scripts")
            .join("python.exe"),
        project_root
            .join("tools")
            .join("omnivoice_server")
            .join(".venv")
            .join("bin")
            .join("python"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

pub fn detect_omnivoice_server_script(project_root: &Path) -> Option<PathBuf> {
    let p = project_root
        .join("tools")
        .join("omnivoice_server")
        .join("server.py");
    p.exists().then_some(p)
}

/// Detects Skyrim SE `skse64_loader.exe` in standard Steam library locations.
pub fn detect_skse_loader() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\skse64_loader.exe"),
        PathBuf::from(r"D:\SteamLibrary\steamapps\common\Skyrim Special Edition\skse64_loader.exe"),
        PathBuf::from(r"E:\SteamLibrary\steamapps\common\Skyrim Special Edition\skse64_loader.exe"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

/// Snapshot of which local adapters/binaries are currently installed on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterInstallStatus {
    pub sidecar_installed: bool,
    pub ollama_installed: bool,
    pub rvc_installed: bool,
    pub xtts_installed: bool,
    pub omnivoice_installed: bool,
    pub skse_found: bool,
}

impl AdapterInstallStatus {
    pub fn detect(project_root: &Path, cfg: &LauncherConfig) -> Self {
        Self {
            sidecar_installed: detect_sidecar_binary(project_root, cfg.sidecar_path.as_deref())
                .is_some(),
            ollama_installed: detect_ollama_binary(cfg.ollama_bin_path.as_deref()).is_some(),
            rvc_installed: detect_rvc_python(project_root).is_some()
                && detect_rvc_server_script(project_root).is_some(),
            xtts_installed: detect_xtts_python(project_root).is_some()
                && detect_xtts_server_script(project_root).is_some(),
            omnivoice_installed: detect_omnivoice_python(project_root).is_some()
                && detect_omnivoice_server_script(project_root).is_some(),
            skse_found: detect_skse_loader().is_some(),
        }
    }
}

pub fn read_dotenv_key(project_root: &Path, key: &str) -> Option<String> {
    let dotenv = project_root.join(".env");
    let content = std::fs::read_to_string(dotenv).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == key {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m25_2_config_roundtrip_and_env_builder_for_local_remote_ollama_and_openai() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_launcher_cfg_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // 1. Remote Ollama config roundtrip
        let mut cfg = LauncherConfig::default();
        cfg.adapter = AdapterChoice::Ollama;
        cfg.ollama_host = "http://192.168.1.50:11434".to_string();
        cfg.ollama_model = "qwen2.5:14b".to_string();
        cfg.save(&tmp).unwrap();

        let loaded = LauncherConfig::load_or_default(&tmp);
        assert_eq!(loaded.adapter, AdapterChoice::Ollama);
        assert_eq!(loaded.ollama_host, "http://192.168.1.50:11434");
        assert_eq!(loaded.ollama_model, "qwen2.5:14b");
        assert!(!is_local_host(&loaded.ollama_host));
        assert!(is_local_host("http://127.0.0.1:11434"));
        assert!(is_local_host("http://localhost:11434"));

        let env: std::collections::HashMap<_, _> =
            loaded.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(env.get("LLM_PROVIDER").map(String::as_str), Some("ollama"));
        assert_eq!(
            env.get("DIRECTOR_LLM_PROVIDER").map(String::as_str),
            Some("ollama")
        );
        assert_eq!(
            env.get("LLM_BASE_URL").map(String::as_str),
            Some("http://192.168.1.50:11434/v1")
        );
        assert_eq!(
            env.get("DIRECTOR_LLM_BASE_URL").map(String::as_str),
            Some("http://192.168.1.50:11434/v1")
        );
        assert_eq!(env.get("LLM_MODEL").map(String::as_str), Some("qwen2.5:14b"));
        assert_eq!(
            env.get("DIRECTOR_LLM_MODEL").map(String::as_str),
            Some("qwen2.5:14b")
        );
        assert_eq!(
            env.get("MULTITOOL_DEBUG_MODE").map(String::as_str),
            Some("0")
        );

        // 2. OpenAI config env builder
        let mut oai = LauncherConfig::default();
        oai.adapter = AdapterChoice::OpenAi;
        oai.openai_host = "https://api.openai.com/v1".to_string();
        oai.openai_model = "gpt-4o".to_string();
        oai.openai_api_key = "sk-test-123".to_string();
        let oai_env: std::collections::HashMap<_, _> =
            oai.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(oai_env.get("LLM_PROVIDER").map(String::as_str), Some("openai"));
        assert_eq!(
            oai_env.get("DIRECTOR_LLM_PROVIDER").map(String::as_str),
            Some("openai")
        );
        assert_eq!(
            oai_env.get("LLM_BASE_URL").map(String::as_str),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(oai_env.get("LLM_MODEL").map(String::as_str), Some("gpt-4o"));
        assert_eq!(
            oai_env.get("OPENAI_API_KEY").map(String::as_str),
            Some("sk-test-123")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn m39_4_launcher_maps_streaming_and_buffered_realtime_options_independently() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_launcher_stream_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp);

        // 1. Streaming option -> openai-realtime-stream + stripped model name
        let mut stream_cfg = LauncherConfig::default();
        stream_cfg.fast_live_dialogue_enabled = true;
        stream_cfg.live_dialogue_model = "gpt-realtime-mini (Streaming)".to_string();
        let s_env: std::collections::HashMap<_, _> =
            stream_cfg.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(
            s_env.get("LIVE_LLM_PROVIDER").map(String::as_str),
            Some("openai-realtime-stream")
        );
        assert_eq!(
            s_env.get("LIVE_LLM_MODEL").map(String::as_str),
            Some("gpt-realtime-mini")
        );

        // 2. Buffered rollback option -> openai-realtime untouched
        let mut buf_cfg = LauncherConfig::default();
        buf_cfg.fast_live_dialogue_enabled = true;
        buf_cfg.live_dialogue_model = "gpt-realtime-mini".to_string();
        let b_env: std::collections::HashMap<_, _> =
            buf_cfg.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(
            b_env.get("LIVE_LLM_PROVIDER").map(String::as_str),
            Some("openai-realtime")
        );
        assert_eq!(
            b_env.get("LIVE_LLM_MODEL").map(String::as_str),
            Some("gpt-realtime-mini")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn m42_3_launcher_rvc_toggle_and_remote_lan_url_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_launcher_rvc_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp);

        let mut cfg = LauncherConfig::default();
        cfg.voice_engine = VoiceEngineChoice::LocalXttsCuda;
        cfg.rvc_enabled = true;
        cfg.rvc_server_url = "http://192.168.1.48:17426".to_string();
        cfg.save(&tmp).expect("save launcher config with RVC");

        let loaded = LauncherConfig::load_or_default(&tmp);
        assert_eq!(loaded.voice_engine, VoiceEngineChoice::LocalXttsCuda);
        assert!(loaded.rvc_enabled);
        assert_eq!(loaded.rvc_server_url, "http://192.168.1.48:17426");

        let env: std::collections::HashMap<_, _> =
            loaded.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(env.get("TTS_ENGINE").map(String::as_str), Some("local_xtts_cuda"));
        assert_eq!(env.get("RVC_ENABLED").map(String::as_str), Some("1"));
        assert_eq!(
            env.get("RVC_SERVER_URL").map(String::as_str),
            Some("http://192.168.1.48:17426")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn m43_1_launcher_all_four_ports_and_urls_roundtrip_and_env() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_launcher_ports_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp);

        let mut cfg = LauncherConfig::default();
        cfg.sidecar_addr = "127.0.0.1:18420".to_string();
        cfg.dashboard_addr = "0.0.0.0:18421".to_string();
        cfg.xtts_server_url = "http://192.168.1.48:18425".to_string();
        cfg.rvc_server_url = "http://192.168.1.48:18426".to_string();
        cfg.rvc_enabled = true;
        cfg.save(&tmp).expect("save custom ports config");

        let loaded = LauncherConfig::load_or_default(&tmp);
        assert_eq!(loaded.sidecar_addr, "127.0.0.1:18420");
        assert_eq!(loaded.dashboard_addr, "0.0.0.0:18421");
        assert_eq!(loaded.xtts_server_url, "http://192.168.1.48:18425");
        assert_eq!(loaded.rvc_server_url, "http://192.168.1.48:18426");

        let env: std::collections::HashMap<_, _> =
            loaded.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(env.get("SIDECAR_ADDR").map(String::as_str), Some("127.0.0.1:18420"));
        assert_eq!(env.get("DASHBOARD_ADDR").map(String::as_str), Some("0.0.0.0:18421"));
        assert_eq!(
            env.get("XTTS_SERVER_URL").map(String::as_str),
            Some("http://192.168.1.48:18425")
        );
        assert_eq!(
            env.get("RVC_SERVER_URL").map(String::as_str),
            Some("http://192.168.1.48:18426")
        );
        assert_eq!(env.get("VOICE_SPEECH_SPEED").map(String::as_str), Some("1.28"));

        let mut fast = loaded;
        fast.voice_speech_speed = 1.35;
        fast.save(&tmp).expect("save fast speed");
        let loaded_fast = LauncherConfig::load_or_default(&tmp);
        assert!((loaded_fast.voice_speech_speed - 1.35).abs() < 1e-4);
        let env_fast: std::collections::HashMap<_, _> =
            loaded_fast.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(env_fast.get("VOICE_SPEECH_SPEED").map(String::as_str), Some("1.35"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn m55_3_launcher_omnivoice_config_and_lifecycle() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_launcher_m55_3_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();

        let mut cfg = LauncherConfig::default();
        assert_eq!(cfg.omnivoice_server_url, "http://127.0.0.1:8789");
        cfg.voice_engine = VoiceEngineChoice::LocalOmniVoice;
        cfg.omnivoice_server_url = "http://127.0.0.1:9789".to_string();
        cfg.save(&tmp).expect("save omnivoice config");

        let loaded = LauncherConfig::load_or_default(&tmp);
        assert_eq!(loaded.voice_engine, VoiceEngineChoice::LocalOmniVoice);
        assert_eq!(loaded.omnivoice_server_url, "http://127.0.0.1:9789");

        let env: std::collections::HashMap<_, _> =
            loaded.build_sidecar_env(&tmp).into_iter().collect();
        assert_eq!(
            env.get("TTS_ENGINE").map(String::as_str),
            Some("local_omnivoice")
        );
        assert_eq!(
            env.get("OMNIVOICE_URL").map(String::as_str),
            Some("http://127.0.0.1:9789")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
