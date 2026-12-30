use adapter_dashboard_web::dashboard_router;
use adapter_kg_sqlite::{SqliteKnowledgeGraph, SqliteSessionAuditLog};
use adapter_llm::{
    DEFAULT_REALTIME_MODEL, DEFAULT_REALTIME_URL, MockLlmAdapter, OllamaClient,
    OpenAiCompatibleLlm, OpenAiRealtimeLlm, OpenAiRealtimeStreamingAdapter,
};
use adapter_mcp_world::PortableWorldMcpAdapter;
use adapter_transport_ws::{
    maybe_debug_router, maybe_harness_llm_router, ws_router, EnvHttpDebugCallback,
    HarnessLlmBridge, LlmEndpointInfo, SidecarRuntime,
};
use adapter_tts::{
    AndroidTtsBridge, CompositeTtsAdapter, DEFAULT_OMNIVOICE_SERVER_URL, DEFAULT_RVC_SERVER_URL,
    DEFAULT_XTTS_SERVER_URL, LightweightCpuVoiceTtsAdapter, OmniVoiceTtsAdapter, RvcModelManifest,
    RvcStreamingVoiceConverter, VoiceReferenceManifest, XttsLocalCloneTtsAdapter,
};
use domain::{
    AgentOrchestrator, AuditingKgWrapper, AuditingLlmWrapper, DailyHopPropagator,
    DebugCallbackPort, GraphDistancePropagator, KnowledgeGraphPort, LLMPort, LanguageTracker,
    LlmMemoryExtractor, PropagationPolicyPort, RumorPropagationMode, SessionAuditPort, WorldPack,
};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

fn resolve_world_pack_path() -> PathBuf {
    if let Ok(p) = std::env::var("WORLD_PACK_PATH") {
        return PathBuf::from(p);
    }
    let candidates = [
        PathBuf::from("worlds/skyrim/world_pack.json"),
        PathBuf::from("../worlds/skyrim/world_pack.json"),
        PathBuf::from("../../worlds/skyrim/world_pack.json"),
    ];
    for c in candidates {
        if c.exists() {
            return c;
        }
    }
    PathBuf::from("worlds/skyrim/world_pack.json")
}

fn load_dotenv_if_present() {
    let candidates = [
        PathBuf::from(".env"),
        PathBuf::from("../.env"),
        PathBuf::from("../../.env"),
    ];
    for p in candidates {
        if let Ok(content) = std::fs::read_to_string(&p) {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once('=') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"');
                    if std::env::var_os(key).is_none() {
                        // SAFETY: called once at process startup before spawning worker threads.
                        unsafe {
                            std::env::set_var(key, val);
                        }
                    }
                }
            }
            break;
        }
    }
}

fn set_env_if_missing(key: &str, val: &str) {
    if !val.trim().is_empty() && std::env::var_os(key).is_none() {
        // SAFETY: called once at process startup before spawning worker threads.
        unsafe {
            std::env::set_var(key, val.trim());
        }
    }
}

/// Loads `data/launcher_config.json` as fallback defaults for any env var not explicitly
/// passed by `skyrim-ai-launcher.exe`, so standalone `sidecar.exe` restarts NEVER lose the
/// user's selected voice engine (OmniVoice), KG DB (`data/skyrim_kg.sqlite`), LLM model,
/// language, or speech speed.
fn load_launcher_config_defaults() {
    let candidates = [
        PathBuf::from("data/launcher_config.json"),
        PathBuf::from("../data/launcher_config.json"),
        PathBuf::from("../../data/launcher_config.json"),
    ];
    let Some(raw) = candidates
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
    else {
        return;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim();
    set_env_if_missing("KG_DB_PATH", s("kg_db_path"));
    set_env_if_missing("SIDECAR_ADDR", s("sidecar_addr"));
    set_env_if_missing("DASHBOARD_ADDR", s("dashboard_addr"));
    if let Some(um) = v.get("universal_mortality").and_then(|x| x.as_bool()) {
        set_env_if_missing("SKYRIM_AI_UNIVERSAL_MORTALITY", if um { "1" } else { "0" });
    }
    let lang = s("language");
    if !lang.is_empty() && !lang.eq_ignore_ascii_case("auto") {
        set_env_if_missing("SKYRIM_AI_LANGUAGE", lang);
    }
    let tts_engine = match s("voice_engine") {
        "local_omni_voice" | "local_omnivoice" => "local_omnivoice",
        "local_xtts_cuda" => "local_xtts_cuda",
        "local_lightweight_cpu" => "local_lightweight_cpu",
        "cloud_openai" | "cloud_open_ai" => "cloud_openai",
        _ => "",
    };
    set_env_if_missing("TTS_ENGINE", tts_engine);
    set_env_if_missing("OMNIVOICE_URL", s("omnivoice_server_url"));
    set_env_if_missing("XTTS_SERVER_URL", s("xtts_server_url"));
    if let Some(rvc) = v.get("rvc_enabled").and_then(|x| x.as_bool()) {
        set_env_if_missing("RVC_ENABLED", if rvc { "1" } else { "0" });
    }
    set_env_if_missing("RVC_SERVER_URL", s("rvc_server_url"));
    if let Some(spd) = v.get("voice_speech_speed").and_then(|x| x.as_f64())
        && spd.is_finite()
    {
        set_env_if_missing("VOICE_SPEECH_SPEED", &format!("{:.2}", spd.clamp(0.25, 1.50)));
    }
    match s("adapter") {
        "ollama" => {
            set_env_if_missing("LLM_PROVIDER", "ollama");
            set_env_if_missing("DIRECTOR_LLM_PROVIDER", "ollama");
            let host = s("ollama_host");
            if !host.is_empty() {
                set_env_if_missing("OLLAMA_HOST", host);
                let v1 = format!("{}/v1", host.trim_end_matches('/'));
                set_env_if_missing("LLM_BASE_URL", &v1);
                set_env_if_missing("DIRECTOR_LLM_BASE_URL", &v1);
            }
            let model = s("ollama_model");
            set_env_if_missing("LLM_MODEL", model);
            set_env_if_missing("DIRECTOR_LLM_MODEL", model);
            set_env_if_missing("LLM_API_KEY", "ollama");
            set_env_if_missing("DIRECTOR_LLM_API_KEY", "ollama");
        }
        "open_ai" | "openai" => {
            set_env_if_missing("LLM_PROVIDER", "openai");
            set_env_if_missing("DIRECTOR_LLM_PROVIDER", "openai");
            let host = s("openai_host");
            set_env_if_missing("LLM_BASE_URL", host);
            set_env_if_missing("DIRECTOR_LLM_BASE_URL", host);
            let model = s("openai_model");
            set_env_if_missing("LLM_MODEL", model);
            set_env_if_missing("DIRECTOR_LLM_MODEL", model);
            let key = s("openai_api_key");
            set_env_if_missing("LLM_API_KEY", key);
            set_env_if_missing("OPENAI_API_KEY", key);
            set_env_if_missing("DIRECTOR_LLM_API_KEY", key);
        }
        _ => {}
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("[PANIC] {:?} | {}\n", std::thread::current().name(), info);
        let _ = std::fs::create_dir_all("data/logs");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("data/logs/sidecar_panics.log")
        {
            use std::io::Write;
            let _ = f.write_all(msg.as_bytes());
        }
        eprintln!("{msg}");
    }));
    load_launcher_config_defaults();
    load_dotenv_if_present();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sidecar=debug,adapter_transport_ws=debug".into()),
        )
        .init();

    let wp_path = resolve_world_pack_path();
    let wp_raw = std::fs::read_to_string(&wp_path)?;
    let world_pack: WorldPack = serde_json::from_str(&wp_raw)?;
    world_pack.validate()?;
    let world_pack = Arc::new(world_pack);

    let debug_enabled = std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() == Some("1");
    let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());

    // M20: Per-session immutable append-only SQLite raw audit log (one file per save load).
    let session_audit: Arc<dyn SessionAuditPort> = Arc::new(
        SqliteSessionAuditLog::from_env()?.with_debug_callback(debug_cb.clone()),
    );

    let sqlite_kg: Arc<SqliteKnowledgeGraph> = match std::env::var("KG_DB_PATH") {
        Ok(path) if path != ":memory:" => Arc::new(
            SqliteKnowledgeGraph::open(&path)?
                .with_world_pack(world_pack.clone())
                .with_debug_callback(debug_cb.clone()),
        ),
        _ => Arc::new(
            SqliteKnowledgeGraph::in_memory()?
                .with_world_pack(world_pack.clone())
                .with_debug_callback(debug_cb.clone()),
        ),
    };
    let pipeline_store: Arc<dyn domain::ActionPipelineStorePort> = sqlite_kg.clone();
    let artifact_store: Arc<dyn domain::ArtifactStorePort> = sqlite_kg.clone();
    let acquaintance_store_port: Arc<dyn domain::AcquaintanceStorePort> = sqlite_kg.clone();
    let raw_kg: Arc<dyn KnowledgeGraphPort> = sqlite_kg;
    let audited_kg: Arc<dyn KnowledgeGraphPort> = Arc::new(AuditingKgWrapper::new(
        raw_kg,
        session_audit.clone(),
    ));
    // M31-1 (journal#615): Wrap KG in hexagonal ObservingKnowledgeGraph for real-time map pulses.
    let kg_activity_bus = Arc::new(adapter_transport_ws::KgActivityBus::new());
    let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
        domain::ObservingKnowledgeGraph::new(audited_kg, kg_activity_bus.clone())
            .with_debug_callback(debug_cb.clone()),
    );

    if kg.head().await?.is_none() {
        let root = kg.init_from_world_pack(&world_pack, 0.0).await?;
        tracing::info!(commit_id = %root, "Initialized Knowledge Graph from WorldPack");
    }

    let (raw_llm, npc_llm_info) = resolve_llm_from_env("", debug_cb.clone()).await;
    let llm: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
        raw_llm,
        session_audit.clone(),
    ));

    // M37-3 / M39-2: Optional dedicated fast/Realtime LLM (`openai-realtime` buffered OR
    // `openai-realtime-stream` ultra-low-latency direct PCM streaming).
    let live_provider_raw = std::env::var("LIVE_LLM_PROVIDER")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let has_live_override = ["LIVE_LLM_PROVIDER", "LIVE_LLM_BASE_URL", "LIVE_LLM_MODEL"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()));
    let mut streaming_voice_opt: Option<Arc<dyn domain::StreamingVoicePort>> = None;
    let (live_llm_opt, live_llm_info) = if matches!(
        live_provider_raw.as_deref(),
        Some("openai-realtime-stream") | Some("realtime-stream")
    ) {
        let url = std::env::var("LIVE_LLM_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REALTIME_URL.to_string());
        let chosen_model = std::env::var("LIVE_LLM_MODEL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REALTIME_MODEL.to_string());
        let api_key = std::env::var("LIVE_LLM_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var("OPENAI_API_KEY").ok().filter(|v| !v.trim().is_empty()))
            .or_else(|| {
                std::env::var("LLM_API_KEY")
                    .ok()
                    .filter(|v| v.trim().starts_with("sk-"))
            });
        tracing::info!(
            base_url = %url,
            model = %chosen_model,
            "Using OpenAiRealtimeStreamingAdapter (zero-STT chunked PCM streaming lane)"
        );
        let stream_adapter = Arc::new(
            OpenAiRealtimeStreamingAdapter::new(url.clone(), chosen_model.clone(), api_key)
                .with_debug_callback(debug_cb.clone()),
        );
        streaming_voice_opt = Some(stream_adapter.clone());
        let audited: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
            stream_adapter,
            session_audit.clone(),
        ));
        (
            Some(audited),
            LlmEndpointInfo {
                provider: "openai-realtime-stream".into(),
                model: chosen_model,
                base_url: Some(url),
            },
        )
    } else if has_live_override {
        let (raw_live, info) = resolve_llm_from_env("LIVE_", debug_cb.clone()).await;
        let audited: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
            raw_live,
            session_audit.clone(),
        ));
        (Some(audited), info)
    } else {
        (None, npc_llm_info.clone())
    };

    // M25-1 (journal#491): Optional independent LLM adapter for ConsequenceDirector
    // (`DIRECTOR_LLM_PROVIDER` / `DIRECTOR_LLM_BASE_URL` / `DIRECTOR_LLM_MODEL`), falling back to NPC LLM.
    let has_director_override = ["DIRECTOR_LLM_PROVIDER", "DIRECTOR_LLM_BASE_URL", "DIRECTOR_LLM_MODEL"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()));
    let (director_llm_opt, director_llm_info) = if has_director_override {
        let (raw_dir, info) = resolve_llm_from_env("DIRECTOR_", debug_cb.clone()).await;
        let audited: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
            raw_dir,
            session_audit.clone(),
        ));
        (Some(audited), info)
    } else {
        (None, npc_llm_info.clone())
    };
    tracing::info!(
        npc_provider = %npc_llm_info.provider,
        npc_model = %npc_llm_info.model,
        live_provider = %live_llm_info.provider,
        live_model = %live_llm_info.model,
        director_provider = %director_llm_info.provider,
        director_model = %director_llm_info.model,
        "Configured dual-speed & dual-role LLM adapters"
    );

    // M21: Shared 3-tier automatic player language tracker (override > auto-detect > Skyrim.ini/OS).
    let language_tracker = Arc::new(LanguageTracker::from_env());
    let lang_state = language_tracker.effective();
    tracing::info!(
        effective = %lang_state.effective_code,
        source = ?lang_state.source,
        "Initialized global player LanguageTracker"
    );

    let mcp = Arc::new(PortableWorldMcpAdapter::new(
        world_pack.supported_tools.clone(),
    ));
    let npc_sessions = Arc::new(domain::NpcConversationStore::open(
        std::path::PathBuf::from("data/npc_sessions.json"),
        24,
    ));
    let tts_bridge = Arc::new(AndroidTtsBridge::from_env(debug_cb.clone()));
    let tts_engine = std::env::var("TTS_ENGINE")
        .unwrap_or_else(|_| "cloud_openai".to_string())
        .trim()
        .to_ascii_lowercase();
    let tts_out_dir = std::env::temp_dir().join("skyrim_ai_tts");
    let tts_adapter: Arc<dyn domain::TTSPort> = match tts_engine.as_str() {
        "local_omnivoice" | "omnivoice" => {
            let omni_url = std::env::var("OMNIVOICE_URL")
                .or_else(|_| std::env::var("OMNIVOICE_SERVER_URL"))
                .unwrap_or_else(|_| DEFAULT_OMNIVOICE_SERVER_URL.to_string());
            let fallback = Arc::new(
                LightweightCpuVoiceTtsAdapter::new(tts_out_dir.clone())
                    .with_debug_callback(debug_cb.clone()),
            );
            tracing::info!(
                omnivoice_url = %omni_url,
                "Using OmniVoiceTtsAdapter (k2-fsa/OmniVoice local zero-shot cloning with CPU fallback)"
            );
            Arc::new(
                OmniVoiceTtsAdapter::new(omni_url, tts_out_dir)
                    .with_fallback(fallback)
                    .with_debug_callback(debug_cb.clone()),
            )
        }
        "local_xtts_cuda" => {
            let xtts_url = std::env::var("XTTS_SERVER_URL")
                .unwrap_or_else(|_| DEFAULT_XTTS_SERVER_URL.to_string());
            let manifest_path = std::path::PathBuf::from("data/voice_references/manifest.json");
            let manifest = VoiceReferenceManifest::load(&manifest_path).unwrap_or_default();
            tracing::info!(
                xtts_url = %xtts_url,
                en_refs = manifest.en.len(),
                ru_refs = manifest.ru.len(),
                "Using XttsLocalCloneTtsAdapter (RTX CUDA 1-to-1 Skyrim voice cloning)"
            );
            Arc::new(
                XttsLocalCloneTtsAdapter::new(xtts_url, manifest, tts_out_dir)
                    .with_debug_callback(debug_cb.clone()),
            )
        }
        "local_lightweight_cpu" => {
            tracing::info!(
                "Using LightweightCpuVoiceTtsAdapter (zero-VRAM CPU per-VoiceType DSP voices)"
            );
            Arc::new(
                LightweightCpuVoiceTtsAdapter::new(tts_out_dir)
                    .with_debug_callback(debug_cb.clone()),
            )
        }
        _ => Arc::new(CompositeTtsAdapter::from_bridge(
            tts_bridge.clone(),
            debug_cb.clone(),
        )),
    };
    let rumor_mode = match std::env::var("RUMOR_PROPAGATION_MODE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "road_hours" | "legacy" => RumorPropagationMode::RoadHours,
        _ => RumorPropagationMode::DailyCron,
    };
    let propagator: Arc<dyn PropagationPolicyPort> = match rumor_mode {
        RumorPropagationMode::DailyCron => Arc::new(DailyHopPropagator),
        RumorPropagationMode::RoadHours => Arc::new(GraphDistancePropagator),
    };
    tracing::info!(mode = ?rumor_mode, "Initialized rumor propagator");

    let mut orch_builder = AgentOrchestrator::new(
        world_pack.clone(),
        kg.clone(),
        propagator,
        llm.clone(),
        tts_adapter,
        mcp,
    )
    .with_language_tracker(language_tracker.clone())
    .with_npc_sessions(npc_sessions)
    .with_memory_extractor(Arc::new(
        LlmMemoryExtractor::new(llm)
            .with_language_tracker(language_tracker)
            .with_debug_cb(debug_cb.clone()),
    ))
    .with_debug_callback(debug_cb.clone());
    if let Some(live_llm) = live_llm_opt {
        orch_builder = orch_builder.with_live_llm(live_llm);
    }
    let orchestrator = Arc::new(orch_builder);
    orchestrator.set_acquaintance_persistence(acquaintance_store_port);

    let mut runtime_builder = SidecarRuntime::new_with_audit_and_director_llm(
        world_pack,
        kg,
        orchestrator,
        debug_cb.clone(),
        session_audit.clone(),
        director_llm_opt,
    )
    .with_pipeline_store(pipeline_store)
    .with_artifact_store(artifact_store)
    .with_tts_bridge(tts_bridge)
    .with_kg_activity_bus(kg_activity_bus)
    .with_rumor_propagation_mode(rumor_mode);
    if let Some(sv) = streaming_voice_opt {
        runtime_builder = runtime_builder.with_streaming_voice(sv);
    }
    let rvc_enabled = std::env::var("RVC_ENABLED")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if rvc_enabled {
        let rvc_url = std::env::var("RVC_SERVER_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_RVC_SERVER_URL.to_string());
        let rvc_manifest_path = std::path::PathBuf::from("data/rvc_models/manifest.json");
        let rvc_manifest = RvcModelManifest::load(&rvc_manifest_path)
            .unwrap_or_else(|_| RvcModelManifest::scan_directory(std::path::Path::new("data/rvc_models")));
        tracing::info!(
            rvc_url = %rvc_url,
            en_models = rvc_manifest.en.len(),
            ru_models = rvc_manifest.ru.len(),
            "Enabling RvcStreamingVoiceConverter (optional Streaming RVC Voice-to-Voice)"
        );
        let rvc = Arc::new(
            RvcStreamingVoiceConverter::new(rvc_url, rvc_manifest)
                .with_debug_callback(debug_cb.clone()),
        );
        runtime_builder = runtime_builder.with_voice_converter(rvc);
    }
    let runtime = Arc::new(runtime_builder);
    runtime
        .set_llm_info(npc_llm_info, director_llm_info)
        .await;
    runtime.set_live_llm_info(live_llm_info).await;
    // M11-2: Start Save-Load-Gated AI Life Loop (strictly dormant until SessionLoad / SessionNewGame).
    runtime.spawn_ai_life_loop();
    // Default live sidecar cadence to Normal (5-min courier cooldown) instead of Extreme (40s spam);
    // user can switch to Extreme / Fast / Normal anytime from Android app or /api/sim/cadence.
    runtime.update_sim_cadence(adapter_transport_ws::SimCadenceUpdateRequest {
        preset: Some(adapter_transport_ws::SimCadencePreset::Normal),
        world_tick_interval_secs: None,
        courier_cooldown_secs: None,
        director_cooldown_secs: None,
        per_arc_cooldown_secs: None,
        courier_batch_size: None,
        courier_batch_interval_secs: None,
    });
    // M13-2 / M24-3: Start Stateful Living World Ticker.
    runtime.spawn_world_sim_ticker(5);

    let bridge_enabled = debug_enabled
        || std::env::var("HARNESS_LLM_BRIDGE").ok().as_deref() == Some("1");
    let harness_bridge = Arc::new(HarnessLlmBridge::from_env().with_debug_callback(debug_cb.clone()));

    let ws_app = ws_router(runtime.clone())
        .merge(maybe_debug_router(runtime.debug_gate.clone(), debug_enabled));
    let dash_app = dashboard_router(runtime.clone())
        .merge(maybe_harness_llm_router(harness_bridge, bridge_enabled));

    let ws_addr = std::env::var("SIDECAR_ADDR").unwrap_or_else(|_| "127.0.0.1:17420".into());
    let dash_addr = std::env::var("DASHBOARD_ADDR").unwrap_or_else(|_| "127.0.0.1:17421".into());

    let ws_listener = TcpListener::bind(&ws_addr).await?;
    let dash_listener = TcpListener::bind(&dash_addr).await?;
    tracing::info!(%ws_addr, debug_enabled, "Skyrim AI Sidecar WS listening on ws://{ws_addr}/ws/game");
    tracing::info!(%dash_addr, bridge_enabled, "Multitool-style Dashboard listening on http://{dash_addr}/");
    if bridge_enabled {
        tracing::info!(
            "Harness-in-the-Loop LLM Bridge mounted at http://{dash_addr}/harness-llm/v1/chat/completions"
        );
    }

    tokio::select! {
        res = async {
            tokio::try_join!(
                axum::serve(ws_listener, ws_app),
                axum::serve(dash_listener, dash_app),
            )
        } => {
            res?;
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("Shutdown signal received; sealing active SQLite session audit log...");
            let _ = session_audit.seal_active_session().await;
        }
    }
    Ok(())
}

/// Resolves an `LLMPort` + `LlmEndpointInfo` from environment variables with optional `prefix`
/// (`""` for background NPCs & Memory Scribe, `"LIVE_"` for fast/Realtime live & crowd dialogues,
/// `"DIRECTOR_"` for `ConsequenceDirector`, M25-1 / M37-3).
async fn resolve_llm_from_env(
    prefix: &str,
    debug_cb: Arc<dyn DebugCallbackPort>,
) -> (Arc<dyn LLMPort>, LlmEndpointInfo) {
    let provider_var = format!("{prefix}LLM_PROVIDER");
    let base_url_var = format!("{prefix}LLM_BASE_URL");
    let model_var = format!("{prefix}LLM_MODEL");
    let api_key_var = format!("{prefix}LLM_API_KEY");

    let provider = std::env::var(&provider_var)
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let base_url = std::env::var(&base_url_var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let model = std::env::var(&model_var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let api_key = std::env::var(&api_key_var)
        .ok()
        .or_else(|| std::env::var("LLM_API_KEY").ok())
        .or_else(|| std::env::var("OPENAI_API_KEY").ok())
        .filter(|v| !v.trim().is_empty());

    match provider.as_deref() {
        Some("ollama") => {
            let explicit_ollama_url =
                base_url.filter(|u| !u.to_ascii_lowercase().contains("api.openai.com"));
            let ollama_host = explicit_ollama_url
                .or_else(|| {
                    std::env::var("OLLAMA_HOST")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                })
                .unwrap_or_else(|| "http://127.0.0.1:11434".into());
            let chosen_model = model.unwrap_or_else(|| "qwen2.5:7b".into());
            let oc = OllamaClient::new(&ollama_host);
            let _ = oc.health_check(Some(debug_cb.as_ref())).await;
            let v1_url = oc.openai_base_url();
            tracing::info!(prefix, base_url = %v1_url, model = %chosen_model, "Using local Ollama LLM adapter");
            (
                Arc::new(OpenAiCompatibleLlm::ollama(&ollama_host, chosen_model.clone())),
                LlmEndpointInfo {
                    provider: "ollama".into(),
                    model: chosen_model,
                    base_url: Some(v1_url),
                },
            )
        }
        Some("openai-realtime") | Some("realtime") => {
            let url = base_url.unwrap_or_else(|| DEFAULT_REALTIME_URL.to_string());
            let chosen_model = model.unwrap_or_else(|| DEFAULT_REALTIME_MODEL.to_string());
            tracing::info!(prefix, base_url = %url, model = %chosen_model, "Using OpenAiRealtimeLlm WebSocket adapter");
            (
                Arc::new(
                    OpenAiRealtimeLlm::new(url.clone(), chosen_model.clone(), api_key)
                        .with_debug_callback(debug_cb),
                ),
                LlmEndpointInfo {
                    provider: "openai-realtime".into(),
                    model: chosen_model,
                    base_url: Some(url),
                },
            )
        }
        Some("openai") => {
            let url = base_url.unwrap_or_else(|| "https://api.openai.com/v1".into());
            let chosen_model = model.unwrap_or_else(|| "gpt-4o-mini".into());
            tracing::info!(prefix, base_url = %url, model = %chosen_model, "Using OpenAI LLM adapter");
            (
                Arc::new(OpenAiCompatibleLlm::new(url.clone(), chosen_model.clone(), api_key)),
                LlmEndpointInfo {
                    provider: "openai".into(),
                    model: chosen_model,
                    base_url: Some(url),
                },
            )
        }
        Some("mock") => {
            tracing::info!(prefix, "Using MockLlmAdapter (explicit LLM_PROVIDER=mock)");
            (
                Arc::new(MockLlmAdapter),
                LlmEndpointInfo {
                    provider: "mock".into(),
                    model: "mock".into(),
                    base_url: None,
                },
            )
        }
        _ => {
            if let Some(url) = base_url {
                let chosen_model = model.unwrap_or_else(|| "local-model".into());
                let inferred_provider = if url.contains("11434") || url.to_ascii_lowercase().contains("ollama") {
                    "ollama"
                } else {
                    "openai_compatible"
                };
                if inferred_provider == "ollama" {
                    let oc = OllamaClient::new(&url);
                    let _ = oc.health_check(Some(debug_cb.as_ref())).await;
                }
                tracing::info!(prefix, base_url = %url, model = %chosen_model, "Using OpenAiCompatibleLlm adapter");
                let llm_inst = if inferred_provider == "ollama" {
                    OpenAiCompatibleLlm::new(url.clone(), chosen_model.clone(), api_key)
                        .without_timeout()
                } else {
                    OpenAiCompatibleLlm::new(url.clone(), chosen_model.clone(), api_key)
                };
                (
                    Arc::new(llm_inst),
                    LlmEndpointInfo {
                        provider: inferred_provider.into(),
                        model: chosen_model,
                        base_url: Some(url),
                    },
                )
            } else {
                tracing::info!(prefix, "Using MockLlmAdapter (set LLM_PROVIDER or LLM_BASE_URL)");
                (
                    Arc::new(MockLlmAdapter),
                    LlmEndpointInfo {
                        provider: "mock".into(),
                        model: "mock".into(),
                        base_url: None,
                    },
                )
            }
        }
    }
}
