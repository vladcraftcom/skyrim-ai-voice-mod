use adapter_dashboard_web::dashboard_router;
use adapter_kg_sqlite::{SqliteKnowledgeGraph, SqliteSessionAuditLog};
use adapter_llm::{MockLlmAdapter, OpenAiCompatibleLlm};
use adapter_mcp_world::PortableWorldMcpAdapter;
use adapter_transport_ws::{
    maybe_debug_router, maybe_harness_llm_router, ws_router, EnvHttpDebugCallback,
    HarnessLlmBridge, SidecarRuntime,
};
use adapter_tts::ProfileStubTtsAdapter;
use domain::{
    AgentOrchestrator, AuditingKgWrapper, AuditingLlmWrapper, DebugCallbackPort,
    GraphDistancePropagator, KnowledgeGraphPort, LLMPort, LanguageTracker, LlmMemoryExtractor,
    SessionAuditPort, WorldPack,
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
    let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(AuditingKgWrapper::new(
        raw_kg,
        session_audit.clone(),
    ));

    if kg.head().await?.is_none() {
        let root = kg.init_from_world_pack(&world_pack, 0.0).await?;
        tracing::info!(commit_id = %root, "Initialized Knowledge Graph from WorldPack");
    }

    let raw_llm: Arc<dyn LLMPort> = match std::env::var("LLM_BASE_URL") {
        Ok(base_url) if !base_url.trim().is_empty() => {
            let model = std::env::var("LLM_MODEL").unwrap_or_else(|_| "local-model".into());
            let api_key = std::env::var("LLM_API_KEY").ok();
            tracing::info!(%base_url, %model, "Using OpenAiCompatibleLlm adapter");
            Arc::new(OpenAiCompatibleLlm::new(base_url, model, api_key))
        }
        _ => {
            tracing::info!("Using MockLlmAdapter (set LLM_BASE_URL to connect llama.cpp/Ollama/OpenAI)");
            Arc::new(MockLlmAdapter)
        }
    };
    let llm: Arc<dyn LLMPort> = Arc::new(AuditingLlmWrapper::new(
        raw_llm,
        session_audit.clone(),
    ));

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
    let orchestrator = Arc::new(
        AgentOrchestrator::new(
            world_pack.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        )
        .with_language_tracker(language_tracker.clone())
        .with_memory_extractor(Arc::new(
            LlmMemoryExtractor::new(llm).with_language_tracker(language_tracker),
        ))
        .with_debug_callback(debug_cb.clone()),
    );

    let runtime = Arc::new(SidecarRuntime::new_with_audit(
        world_pack,
        kg,
        orchestrator,
        debug_cb.clone(),
        session_audit.clone(),
    ));
    // M11-2: Start Save-Load-Gated AI Life Loop (strictly dormant until SessionLoad / SessionNewGame).
    runtime.spawn_ai_life_loop();
    // M13-2 / M13B: Start 0-LLM Living World Ticker (every 5s while armed -> native [WORLD] HUD).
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
