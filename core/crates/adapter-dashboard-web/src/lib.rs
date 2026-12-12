use adapter_transport_ws::{SessionJournalEntry, SidecarRuntime};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::{GameEvent, InputMode, SceneContext, WorldEvent};
use futures_util::stream::{self, Stream};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use uuid::Uuid;

const INDEX_HTML: &str = include_str!("../static/index.html");

#[derive(Deserialize)]
pub struct GraphQuery {
    pub commit_id: Option<String>,
    pub view_as_npc: Option<String>,
}

#[derive(Deserialize)]
pub struct JournalQuery {
    pub commit_id: Option<String>,
}

#[derive(Serialize)]
pub struct PipelineStatusResponse {
    pub game_id: String,
    pub world_name: String,
    pub head_commit_id: Option<String>,
    pub commit_count: usize,
    pub journal_count: usize,
}

#[derive(Deserialize)]
pub struct SimUtteranceRequest {
    pub npc_id: String,
    pub text: String,
    pub mode: InputMode,
    pub game_time_hours: f64,
}

#[derive(Deserialize)]
pub struct SimAdvanceTimeRequest {
    pub new_game_time_hours: f64,
}

#[derive(Deserialize)]
pub struct SimSaveRequest {
    pub save_name: String,
    pub game_time_hours: f64,
}

#[derive(Deserialize)]
pub struct SimWorldEventRequest {
    pub event_kind: String,
    pub location_id: String,
    pub game_time: f64,
    pub summary: String,
    pub significance: f32,
    #[serde(default)]
    pub witnesses: Vec<String>,
}

/// Builds the Multitool-style local Web Dashboard router (embedded SPA + REST + SSE).
pub fn dashboard_router(runtime: Arc<SidecarRuntime>) -> Router {
    Router::new()
        .route("/", get(index_handler))
        .route("/api/commits", get(commits_handler))
        .route("/api/graph", get(graph_handler))
        .route("/api/journal", get(journal_handler))
        .route("/api/pipeline/status", get(status_handler))
        .route("/api/events/stream", get(sse_handler))
        .route("/api/sim/utterance", post(sim_utterance_handler))
        .route("/api/sim/advance_time", post(sim_advance_time_handler))
        .route("/api/sim/save", post(sim_save_handler))
        .route("/api/sim/world_event", post(sim_world_event_handler))
        .with_state(runtime)
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn commits_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    match rt.kg.list_commits().await {
        Ok(commits) => (StatusCode::OK, Json(commits)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn graph_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<GraphQuery>,
) -> impl IntoResponse {
    let commit_id = match q.commit_id {
        Some(c) if !c.is_empty() => c,
        _ => match rt.kg.head().await {
            Ok(Some(h)) => h,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({ "error": "no commits yet" })),
                )
                    .into_response()
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": e.to_string() })),
                )
                    .into_response()
            }
        },
    };

    let result = match q.view_as_npc {
        Some(npc_id) if !npc_id.is_empty() => rt.kg.query_for_npc(&commit_id, &npc_id).await,
        _ => rt.kg.query_full(&commit_id).await,
    };

    match result {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn journal_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<JournalQuery>,
) -> Json<Vec<SessionJournalEntry>> {
    Json(rt.list_journal(q.commit_id.as_deref()))
}

async fn status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let head_commit_id = rt.kg.head().await.ok().flatten();
    let commit_count = rt.kg.list_commits().await.map(|v| v.len()).unwrap_or(0);
    let journal_count = rt.list_journal(None).len();
    Json(PipelineStatusResponse {
        game_id: rt.world_pack.game_id.clone(),
        world_name: rt.world_pack.name.clone(),
        head_commit_id,
        commit_count,
        journal_count,
    })
}

async fn sse_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = rt.subscribe_events();
    let stream = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(entry) => {
                    let data = serde_json::to_string(&entry).unwrap_or_default();
                    return Some((Ok(Event::default().data(data)), rx));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn sim_utterance_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimUtteranceRequest>,
) -> impl IntoResponse {
    let loc = rt
        .kg
        .head()
        .await
        .ok()
        .flatten()
        .and_then(|h| {
            let npc_id = req.npc_id.clone();
            let kg = rt.kg.clone();
            Some((h, npc_id, kg))
        });

    let location_id = if let Some((h, npc_id, kg)) = loc {
        kg.get_npc(&h, &npc_id)
            .await
            .ok()
            .flatten()
            .map(|n| n.current_location)
            .unwrap_or_else(|| "whiterun".into())
    } else {
        "whiterun".into()
    };

    let ev = GameEvent::PlayerUtterance {
        npc_id: req.npc_id,
        text: req.text,
        mode: req.mode,
        scene: SceneContext {
            location_id,
            weather: Some("Clear".into()),
            game_time_hours: req.game_time_hours,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        },
    };
    match rt.process_game_event(ev).await {
        Ok(cmds) => (StatusCode::OK, Json(cmds)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn sim_advance_time_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimAdvanceTimeRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::GameTimeAdvanced {
        new_game_time_hours: req.new_game_time_hours,
    };
    match rt.process_game_event(ev).await {
        Ok(cmds) => (StatusCode::OK, Json(cmds)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn sim_save_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimSaveRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::SessionSave {
        save_name: req.save_name,
        game_time_hours: req.game_time_hours,
    };
    match rt.process_game_event(ev).await {
        Ok(cmds) => (StatusCode::OK, Json(cmds)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn sim_world_event_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimWorldEventRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::WorldEventOccurred(WorldEvent {
        id: format!("ev_{}", Uuid::new_v4().simple()),
        event_kind: req.event_kind,
        actor_id: "player".into(),
        location_id: req.location_id,
        game_time: req.game_time,
        summary: req.summary,
        significance: req.significance,
        witnesses: req.witnesses,
        involved_factions: vec![],
    });
    match rt.process_game_event(ev).await {
        Ok(cmds) => (StatusCode::OK, Json(cmds)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_kg_sqlite::SqliteKnowledgeGraph;
    use adapter_llm::MockLlmAdapter;
    use adapter_mcp_world::PortableWorldMcpAdapter;
    use adapter_transport_ws::EnvHttpDebugCallback;
    use adapter_tts::ProfileStubTtsAdapter;
    use domain::{
        AgentOrchestrator, CommitRecord, DebugCallbackPort, GraphDistancePropagator,
        KnowledgeGraphPort, SubgraphView, WorldPack,
    };
    use std::path::PathBuf;
    use tokio::net::TcpListener;

    fn load_world_pack() -> WorldPack {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn dashboard_api_exposes_dag_commits_per_npc_acl_and_journal() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_debug_callback(cb.clone()),
        );
        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));

        let app = dashboard_router(rt.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();

        // 1. HTML SPA renders 200
        let html = client
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("Skyrim AI World"));

        // 2. Trigger Whiterun dragon event at t=1.0h via API
        client
            .post(format!("http://{addr}/api/sim/world_event"))
            .json(&serde_json::json!({
                "event_kind": "dragon_slain",
                "location_id": "whiterun",
                "game_time": 1.0,
                "summary": "Dragon slain outside Whiterun!",
                "significance": 1.0,
                "witnesses": ["0x0001A677"]
            }))
            .send()
            .await
            .unwrap();

        // 3. Before time advance: Riften guard does NOT see the dragon event!
        let riften_before: SubgraphView = client
            .get(format!("http://{addr}/api/graph?view_as_npc=riften_guard"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!riften_before
            .nodes
            .iter()
            .any(|n| n.summary.contains("Dragon slain")));

        // 4. Advance time +30h -> rumor reaches Riften -> Riften guard NOW sees it!
        client
            .post(format!("http://{addr}/api/sim/advance_time"))
            .json(&serde_json::json!({ "new_game_time_hours": 31.0 }))
            .send()
            .await
            .unwrap();

        let riften_after: SubgraphView = client
            .get(format!("http://{addr}/api/graph?view_as_npc=riften_guard"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(riften_after
            .nodes
            .iter()
            .any(|n| n.summary.contains("Dragon slain")));

        // 5. Save snapshot + verify /api/commits DAG and /api/journal
        client
            .post(format!("http://{addr}/api/sim/save"))
            .json(&serde_json::json!({ "save_name": "Save_RiftenHeard", "game_time_hours": 31.0 }))
            .send()
            .await
            .unwrap();

        let commits: Vec<CommitRecord> = client
            .get(format!("http://{addr}/api/commits"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(commits.len() >= 4);
        assert_eq!(commits[0].commit_id, root);

        let journal: Vec<SessionJournalEntry> = client
            .get(format!("http://{addr}/api/journal"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(journal.iter().any(|e| e.kind == "world_event"));
        assert!(journal.iter().any(|e| e.kind == "rumor_propagated"));
        assert!(journal.iter().any(|e| e.kind == "session_save"));
    }
}
