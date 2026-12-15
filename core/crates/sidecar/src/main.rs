use adapter_dashboard_web::dashboard_router;
use adapter_kg_sqlite::{SqliteKnowledgeGraph, SqliteSessionAuditLog};
use adapter_llm::{MockLlmAdapter, OllamaClient, OpenAiCompatibleLlm};
use adapter_mcp_world::PortableWorldMcpAdapter;
use adapter_transport_ws::{
    maybe_debug_router, maybe_harness_llm_router, ws_router, EnvHttpDebugCallback,
    HarnessLlmBridge, LlmEndpointInfo, SidecarRuntime,
};
use adapter_tts::{AndroidTtsBridge, CompositeTtsAdapter};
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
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

    let raw_kg: Arc<dyn KnowledgeGraphPort> = match std::env::var("KG_DB_PATH") {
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

    let (raw_llm, npc_llm_info) = resolve_llm_from_env("", debug_cb.as_ref()).await;
    let llm: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
        raw_llm,
        session_audit.clone(),
    ));

    // M25-1 (journal#491): Optional independent LLM adapter for ConsequenceDirector
    // (`DIRECTOR_LLM_PROVIDER` / `DIRECTOR_LLM_BASE_URL` / `DIRECTOR_LLM_MODEL`), falling back to NPC LLM.
    let has_director_override = ["DIRECTOR_LLM_PROVIDER", "DIRECTOR_LLM_BASE_URL", "DIRECTOR_LLM_MODEL"]
        .iter()
        .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()));
    let (director_llm_opt, director_llm_info) = if has_director_override {
        let (raw_dir, info) = resolve_llm_from_env("DIRECTOR_", debug_cb.as_ref()).await;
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
        director_provider = %director_llm_info.provider,
        director_model = %director_llm_info.model,
        "Configured dual-role LLM adapters"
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
    let tts_adapter = Arc::new(CompositeTtsAdapter::from_bridge(
        tts_bridge.clone(),
        debug_cb.clone(),
    ));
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

    let orchestrator = Arc::new(
        AgentOrchestrator::new(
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
        .with_debug_callback(debug_cb.clone()),
    );

    let runtime = Arc::new(
        SidecarRuntime::new_with_audit_and_director_llm(
            world_pack,
            kg,
            orchestrator,
            debug_cb.clone(),
            session_audit.clone(),
            director_llm_opt,
        )
        .with_tts_bridge(tts_bridge)
        .with_kg_activity_bus(kg_activity_bus)
        .with_rumor_propagation_mode(rumor_mode),
    );
    runtime
        .set_llm_info(npc_llm_info, director_llm_info)
        .await;
    // M11-2: Start Save-Load-Gated AI Life Loop (strictly dormant until SessionLoad / SessionNewGame).
    runtime.spawn_ai_life_loop();
    // M24-3 (#459): Initialize live sidecar with Extreme preset (5s world tick, 40s courier cooldown);
    // user can switch to Normal (300s / 5-min courier cooldown) anytime from Android app or /api/sim/cadence.
    runtime.update_sim_cadence(adapter_transport_ws::SimCadenceUpdateRequest {
        preset: Some(adapter_transport_ws::SimCadencePreset::Extreme),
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
/// (`""` for NPCs & Memory Scribe, `"DIRECTOR_"` for `ConsequenceDirector`, M25-1 / journal#491).
async fn resolve_llm_from_env(
    prefix: &str,
    debug_cb: &dyn DebugCallbackPort,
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
            let _ = oc.health_check(Some(debug_cb)).await;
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
                    let _ = oc.health_check(Some(debug_cb)).await;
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
