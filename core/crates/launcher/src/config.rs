use adapter_llm::OllamaClient;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULT_OLLAMA_HOST: &str = "http://127.0.0.1:11434";
pub const DEFAULT_OPENAI_HOST: &str = "https://api.openai.com/v1";

pub const OPENAI_MODELS: &[&str] = &[
    "gpt-4o-mini",
    "gpt-4o",
    "gpt-4.1-mini",
    "gpt-4.1",
];

pub const RECOMMENDED_OLLAMA_MODELS: &[&str] = &[
    "qwen2.5:7b",
    "llama3.1:8b",
    "gemma2:9b",
    "qwen2.5:14b",
];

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    /// Loads `data/launcher_config.json` (falling back to defaults) and populates `openai_api_key` from `.env` if empty.
    pub fn load_or_default(project_root: &Path) -> Self {
        let cfg_path = config_file_path(project_root);
        let mut cfg = std::fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<LauncherConfig>(&raw).ok())
            .unwrap_or_default();

        if cfg.openai_api_key.trim().is_empty() {
            if let Ok(k) = std::env::var("OPENAI_API_KEY") {
                if !k.trim().is_empty() {
                    cfg.openai_api_key = k.trim().to_string();
                }
            }
        }
        if cfg.openai_api_key.trim().is_empty() {
            if let Some(k) = read_dotenv_key(project_root, "OPENAI_API_KEY") {
                cfg.openai_api_key = k;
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
                let api_key = if !self.openai_api_key.trim().is_empty() {
                    self.openai_api_key.trim().to_string()
                } else {
                    read_dotenv_key(project_root, "OPENAI_API_KEY").unwrap_or_default()
                };
                env.push(("LLM_BASE_URL".to_string(), base_url.clone()));
                env.push(("LLM_MODEL".to_string(), model.clone()));
                env.push(("LLM_API_KEY".to_string(), api_key.clone()));
                env.push(("OPENAI_API_KEY".to_string(), api_key.clone()));
                env.push(("DIRECTOR_LLM_BASE_URL".to_string(), base_url));
                env.push(("DIRECTOR_LLM_MODEL".to_string(), model));
                env.push(("DIRECTOR_LLM_API_KEY".to_string(), api_key));
            }
        }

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
}
