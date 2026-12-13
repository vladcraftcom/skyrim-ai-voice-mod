use adapter_transport_ws::{CommandAckRecord, SessionJournalEntry, SidecarRuntime};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use domain::{
    AclGrant, GameEvent, GraphNode, InputMode, NodeKind, PerceptionChannel, PropagationRadius,
    SceneContext, WorldEvent,
};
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
    pub game_time: Option<f64>,
}

#[derive(Deserialize)]
pub struct CommitQuery {
    pub commit_id: Option<String>,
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
    #[serde(default)]
    pub propagation_radius: PropagationRadius,
    #[serde(default)]
    pub reputation_delta: f32,
}

#[derive(Deserialize)]
pub struct SimOfflineTickRequest {
    pub player_location: String,
    pub game_time_hours: f64,
    pub seed: u64,
}

#[derive(Deserialize)]
pub struct SimEnterLocationRequest {
    pub location_id: String,
    pub game_time_hours: f64,
}

#[derive(Deserialize)]
pub struct SimQuestStageRequest {
    pub quest_id: String,
    pub stage: u32,
    pub location_id: String,
    pub game_time_hours: f64,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub witnesses: Vec<String>,
}

#[derive(Deserialize)]
pub struct SimRadiantBanterRequest {
    pub npc_a: String,
    pub npc_b: String,
    pub location_id: String,
    pub game_time_hours: f64,
    #[serde(default)]
    pub witnesses: Vec<String>,
}

#[derive(Deserialize)]
pub struct SimGossipTickRequest {
    pub game_time_hours: f64,
}

#[derive(Serialize, Deserialize)]
pub struct GossipMemoryResponse {
    pub nodes: Vec<GraphNode>,
    pub grants: Vec<AclGrant>,
}

/// Builds the Multitool-style local Web Dashboard router (embedded SPA + REST + SSE).
pub fn dashboard_router(runtime: Arc<SidecarRuntime>) -> Router {
    Router::new()
        .route("/", get(index_handler))
        .route("/api/commits", get(commits_handler))
        .route("/api/graph", get(graph_handler))
        .route("/api/quests", get(quests_handler))
        .route("/api/aftermath", get(aftermath_handler))
        .route("/api/gossip", get(gossip_handler))
        .route("/api/awareness", get(awareness_list_handler))
        .route("/api/awareness/{npc_id}", get(awareness_one_handler))
        .route("/api/dev/status", get(dev_status_handler))
        .route("/api/dev/command", post(dev_command_handler))
        .route(
            "/api/dev/template_quests",
            get(dev_list_template_quests_handler).post(dev_start_template_quest_handler),
        )
        .route("/api/journal", get(journal_handler))
        .route("/api/pipeline/status", get(status_handler))
        .route("/api/events/stream", get(sse_handler))
        .route("/api/sim/utterance", post(sim_utterance_handler))
        .route("/api/sim/advance_time", post(sim_advance_time_handler))
        .route("/api/sim/save", post(sim_save_handler))
        .route("/api/sim/world_event", post(sim_world_event_handler))
        .route("/api/sim/offline_tick", post(sim_offline_tick_handler))
        .route("/api/sim/enter_location", post(sim_enter_location_handler))
        .route("/api/sim/quest_stage", post(sim_quest_stage_handler))
        .route("/api/sim/radiant_banter", post(sim_radiant_banter_handler))
        .route("/api/sim/gossip_tick", post(sim_gossip_tick_handler))
        .route("/api/debug/scheduler", get(debug_scheduler_list_handler))
        .route("/api/sim/tick-scheduler", post(sim_tick_scheduler_handler))
        .route("/api/telemetry/cost", get(telemetry_cost_handler))
        .route("/api/telemetry/model", post(telemetry_set_model_handler))
        .route("/api/telemetry/reset", post(telemetry_reset_handler))
        .route(
            "/api/telemetry/budget",
            get(telemetry_get_budget_handler).post(telemetry_set_budget_handler),
        )
        .route("/api/prompts", get(prompts_list_handler))
        .route("/api/prompts/block", post(prompts_upsert_block_handler))
        .route("/api/prompts/preview", post(prompts_preview_handler))
        .route("/api/worldview/{npc_id}", get(worldview_get_npc_handler))
        .route("/api/sim/worldview-tick", post(sim_worldview_tick_handler))
        .with_state(runtime)
}

#[derive(Deserialize)]
pub struct SetModelRequest {
    pub model: String,
}

async fn telemetry_cost_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.orchestrator.cost_tracker().snapshot())).into_response()
}

async fn telemetry_set_model_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SetModelRequest>,
) -> impl IntoResponse {
    match rt.orchestrator.set_active_model(req.model).await {
        Ok(active_model) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "active_model": active_model,
                "snapshot": rt.orchestrator.cost_tracker().snapshot(),
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn telemetry_reset_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let snap = rt.orchestrator.cost_tracker().reset();
    (StatusCode::OK, Json(snap)).into_response()
}

async fn telemetry_get_budget_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.orchestrator.token_budget().get())).into_response()
}

async fn telemetry_set_budget_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(policy): Json<domain::TokenBudgetPolicy>,
) -> impl IntoResponse {
    let updated = rt.orchestrator.token_budget().set(policy);
    (StatusCode::OK, Json(updated)).into_response()
}

#[derive(Deserialize)]
pub struct PromptPreviewRequest {
    pub npc_id: String,
    #[serde(default)]
    pub commit_id: Option<String>,
    #[serde(default)]
    pub game_time_hours: Option<f64>,
    #[serde(default)]
    pub directives: Option<String>,
}

async fn prompts_list_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let blocks = rt.orchestrator.prompt_engine().list_blocks();
    (StatusCode::OK, Json(serde_json::json!({ "blocks": blocks }))).into_response()
}

async fn prompts_upsert_block_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(block): Json<domain::PromptTemplateBlock>,
) -> impl IntoResponse {
    let updated = rt.orchestrator.upsert_prompt_block(block).await;
    (StatusCode::OK, Json(serde_json::json!({ "ok": true, "block": updated }))).into_response()
}

async fn prompts_preview_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<PromptPreviewRequest>,
) -> impl IntoResponse {
    let cid = match req.commit_id {
        Some(c) => c,
        None => match rt.kg.head().await {
            Ok(Some(c)) => c,
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "no active commit" })),
                )
                    .into_response();
            }
        },
    };
    let gt = req.game_time_hours.unwrap_or(10.0);
    let npc = match rt.kg.get_npc(&cid, &req.npc_id).await {
        Ok(Some(n)) => n,
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("NPC '{}' not found", req.npc_id) })),
            )
                .into_response();
        }
    };
    let knowledge = match rt.kg.query_for_npc(&cid, &req.npc_id, gt).await {
        Ok(k) => k,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let scene = SceneContext {
        location_id: npc.current_location.clone(),
        weather: Some("Clear".into()),
        game_time_hours: gt,
        player_activity: None,
        npc_activity: None,
        nearby_npcs: vec![],
        nearby_items: vec![],
    };
    let directives = req
        .directives
        .unwrap_or_else(|| "Respond naturally in-character.".into());
    let rendered = rt
        .orchestrator
        .prompt_engine()
        .compose(&npc, &knowledge, &scene, &directives, None);
    (StatusCode::OK, Json(rendered)).into_response()
}

#[derive(Deserialize, Default)]
pub struct SimWorldviewTickRequest {
    #[serde(default)]
    pub npc_id: Option<String>,
    #[serde(default)]
    pub location_id: Option<String>,
    #[serde(default)]
    pub game_time_hours: Option<f64>,
}

async fn worldview_get_npc_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path(npc_id): Path<String>,
) -> impl IntoResponse {
    let cid = match rt.kg.head().await {
        Ok(Some(c)) => c,
        _ => {
            return (
                StatusCode::OK,
                Json(serde_json::json!({ "npc_id": npc_id, "opinions": [] })),
            )
                .into_response();
        }
    };
    let view = match rt.kg.query_for_npc(&cid, &npc_id, 9999.0).await {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let opinions = domain::extract_worldview_opinions(&view);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "npc_id": npc_id,
            "commit_id": cid,
            "count": opinions.len(),
            "opinions": opinions,
        })),
    )
        .into_response()
}

async fn sim_worldview_tick_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimWorldviewTickRequest>,
) -> impl IntoResponse {
    match rt
        .run_worldview_tick(
            req.location_id.as_deref(),
            req.npc_id.as_deref(),
            req.game_time_hours,
        )
        .await
    {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct SimTickSchedulerRequest {
    #[serde(default)]
    pub now_wall_ms: Option<u64>,
    #[serde(default)]
    pub game_time_hours: Option<f64>,
}

async fn debug_scheduler_list_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let callbacks = rt.orchestrator.callback_scheduler().list_all();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "active_count": callbacks.len(),
            "callbacks": callbacks,
        })),
    )
        .into_response()
}

async fn sim_tick_scheduler_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    payload: Option<Json<SimTickSchedulerRequest>>,
) -> impl IntoResponse {
    let req = payload.map(|Json(p)| p).unwrap_or_default();
    match rt
        .tick_scheduler(req.now_wall_ms, req.game_time_hours)
        .await
    {
        Ok(commands) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "commands": commands,
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

#[derive(Deserialize)]
pub struct DevCommandRequest {
    pub command: domain::GameCommand,
    #[serde(default)]
    pub wait_request_id: Option<String>,
    #[serde(default = "default_dev_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_dev_timeout_ms() -> u64 {
    5000
}

#[derive(Serialize)]
pub struct DevStatusResponse {
    pub connected_ws_clients: usize,
    pub head_commit_id: Option<String>,
    pub recent_acks: Vec<CommandAckRecord>,
}

async fn dev_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let head = rt.kg.head().await.ok().flatten();
    (
        StatusCode::OK,
        Json(DevStatusResponse {
            connected_ws_clients: rt.connected_ws_clients(),
            head_commit_id: head,
            recent_acks: rt.recent_command_acks(),
        }),
    )
        .into_response()
}

async fn dev_command_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<DevCommandRequest>,
) -> impl IntoResponse {
    let mut ack_rx = rt.subscribe_acks();
    let pushed_to_clients = rt.push_game_command(req.command).await;
    let mut ack: Option<CommandAckRecord> = None;

    if let Some(wait_id) = req.wait_request_id {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(req.timeout_ms.clamp(200, 30_000));
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, ack_rx.recv()).await {
                Ok(Ok(rec)) if rec.request_id == wait_id => {
                    ack = Some(rec);
                    break;
                }
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                _ => break,
            }
        }
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "pushed_to_clients": pushed_to_clients,
            "ack": ack,
        })),
    )
        .into_response()
}

async fn dev_list_template_quests_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "quests": rt.list_template_quests(),
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct DevStartTemplateQuestPayload {
    pub request: domain::QuestTemplateRequest,
    #[serde(default = "default_dev_timeout_ms")]
    pub timeout_ms: u64,
}

async fn dev_start_template_quest_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(payload): Json<DevStartTemplateQuestPayload>,
) -> impl IntoResponse {
    let mut ack_rx = rt.subscribe_acks();
    let (active, pushed_to_clients) = rt.start_template_quest(payload.request).await;
    let mut spawn_ack: Option<CommandAckRecord> = None;

    if let Some(wait_id) = active.spawn_request_id.clone() {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(payload.timeout_ms.clamp(200, 30_000));
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, ack_rx.recv()).await {
                Ok(Ok(rec)) if rec.request_id == wait_id => {
                    spawn_ack = Some(rec);
                    break;
                }
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                _ => break,
            }
        }
    }

    // Re-read active quest after possible TargetBound update
    let updated = rt
        .list_template_quests()
        .into_iter()
        .find(|q| q.quest_id == active.quest_id)
        .unwrap_or(active);

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "quest": updated,
            "pushed_to_clients": pushed_to_clients,
            "spawn_ack": spawn_ack,
        })),
    )
        .into_response()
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

async fn awareness_list_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let entries = rt.orchestrator.live_perception().list_fresh();
    (StatusCode::OK, Json(entries)).into_response()
}

async fn awareness_one_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path(npc_id): Path<String>,
) -> impl IntoResponse {
    match rt.orchestrator.live_perception().get_fresh(&npc_id) {
        Some(obs) => (StatusCode::OK, Json(obs)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no fresh awareness for npc", "npc_id": npc_id })),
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

    let eval_time = q.game_time.unwrap_or_else(|| rt.current_game_time());
    let result = match q.view_as_npc {
        Some(npc_id) if !npc_id.is_empty() => {
            rt.kg.query_for_npc(&commit_id, &npc_id, eval_time).await
        }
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

async fn resolve_commit(rt: &SidecarRuntime, cid: Option<String>) -> Result<String, (StatusCode, Json<serde_json::Value>)> {
    match cid {
        Some(c) if !c.is_empty() => Ok(c),
        _ => match rt.kg.head().await {
            Ok(Some(h)) => Ok(h),
            Ok(None) => Err((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "no commits yet" })),
            )),
            Err(e) => Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )),
        },
    }
}

async fn quests_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<CommitQuery>,
) -> impl IntoResponse {
    let commit_id = match resolve_commit(&rt, q.commit_id).await {
        Ok(c) => c,
        Err(err) => return err.into_response(),
    };
    match rt.kg.list_quests(&commit_id).await {
        Ok(quests) => (StatusCode::OK, Json(quests)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn aftermath_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<CommitQuery>,
) -> impl IntoResponse {
    let commit_id = match resolve_commit(&rt, q.commit_id).await {
        Ok(c) => c,
        Err(err) => return err.into_response(),
    };
    match rt.kg.list_pending_aftermath(&commit_id).await {
        Ok(list) => (StatusCode::OK, Json(list)).into_response(),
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
        perception_radius_meters: 25.0,
        perception_channel: PerceptionChannel::Sight,
        propagation_radius: req.propagation_radius,
        reputation_delta: req.reputation_delta,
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

async fn sim_offline_tick_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimOfflineTickRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::SimulationTick {
        player_location: req.player_location,
        game_time_hours: req.game_time_hours,
        seed: req.seed,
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

async fn sim_enter_location_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimEnterLocationRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::LocationEntered {
        location_id: req.location_id,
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

async fn gossip_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<CommitQuery>,
) -> impl IntoResponse {
    let commit_id = match resolve_commit(&rt, q.commit_id).await {
        Ok(c) => c,
        Err(err) => return err.into_response(),
    };
    match rt.kg.query_full(&commit_id).await {
        Ok(full) => {
            let nodes: Vec<GraphNode> = full
                .nodes
                .into_iter()
                .filter(|n| matches!(n.kind, NodeKind::Gossip | NodeKind::PersonalFact))
                .collect();
            let node_ids: std::collections::HashSet<&str> =
                nodes.iter().map(|n| n.id.as_str()).collect();
            let grants: Vec<AclGrant> = full
                .grants
                .into_iter()
                .filter(|g| node_ids.contains(g.node_id.as_str()))
                .collect();
            (StatusCode::OK, Json(GossipMemoryResponse { nodes, grants })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn sim_quest_stage_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimQuestStageRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::QuestStageChanged {
        quest_id: req.quest_id,
        stage: req.stage,
        location_id: req.location_id,
        game_time_hours: req.game_time_hours,
        summary: req.summary,
        witnesses: req.witnesses,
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

async fn sim_radiant_banter_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimRadiantBanterRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::RadiantBanterTriggered {
        npc_a: req.npc_a,
        npc_b: req.npc_b,
        location_id: req.location_id,
        game_time_hours: req.game_time_hours,
        witnesses: req.witnesses,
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

async fn sim_gossip_tick_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SimGossipTickRequest>,
) -> impl IntoResponse {
    let ev = GameEvent::SocialGossipTick {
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

        // 6. M2 INV-1: Silent crime (witnesses = []) returns 0 knowledge & 0 reputation delta!
        client
            .post(format!("http://{addr}/api/sim/world_event"))
            .json(&serde_json::json!({
                "event_kind": "theft",
                "location_id": "whiterun",
                "game_time": 32.0,
                "summary": "Unseen heist in Whiterun market",
                "significance": 0.9,
                "witnesses": [],
                "reputation_delta": -50.0
            }))
            .send()
            .await
            .unwrap();

        let balgruuf_view: SubgraphView = client
            .get(format!("http://{addr}/api/graph?view_as_npc=0x0001A677&game_time=50.0"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!balgruuf_view
            .nodes
            .iter()
            .any(|n| n.summary.contains("Unseen heist")));
        assert_eq!(balgruuf_view.reputation.as_ref().unwrap().local, 0.0);

        // 7. M2 Offline Sim Tick -> /api/quests & /api/aftermath -> Enter Location -> MaterializeAftermath!
        client
            .post(format!("http://{addr}/api/sim/offline_tick"))
            .json(&serde_json::json!({
                "player_location": "whiterun",
                "game_time_hours": 35.0,
                "seed": 1
            }))
            .send()
            .await
            .unwrap();

        let quests: Vec<domain::DynamicQuest> = client
            .get(format!("http://{addr}/api/quests"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(quests.len(), 1);

        let aftermath: Vec<domain::PendingWorldAftermath> = client
            .get(format!("http://{addr}/api/aftermath"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(aftermath.len(), 1);
        assert!(!aftermath[0].materialized);

        let target_loc = aftermath[0].location_id.clone();
        let mat_cmds: Vec<domain::GameCommand> = client
            .post(format!("http://{addr}/api/sim/enter_location"))
            .json(&serde_json::json!({
                "location_id": target_loc,
                "game_time_hours": 36.0
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(mat_cmds
            .iter()
            .any(|c| matches!(c, domain::GameCommand::MaterializeAftermath { .. })));

        let aftermath_after: Vec<domain::PendingWorldAftermath> = client
            .get(format!("http://{addr}/api/aftermath"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(aftermath_after[0].materialized);

        // 8. M3: Quest mapping (MQ104:160), Threshold Escalation (2x -35 in Whiterun),
        //    Scribe on promise utterance -> /api/gossip -> Offline Gossip Tick -> Radiant Banter!
        client
            .post(format!("http://{addr}/api/sim/quest_stage"))
            .json(&serde_json::json!({
                "quest_id": "MQ104",
                "stage": 160,
                "location_id": "whiterun",
                "game_time_hours": 37.0
            }))
            .send()
            .await
            .unwrap();

        // +45 from MQ104 in Whiterun, then 3x -35 = -105 => net -60.0 crosses Tier 1 threshold!
        for i in 0..3 {
            client
                .post(format!("http://{addr}/api/sim/world_event"))
                .json(&serde_json::json!({
                    "event_kind": "murder",
                    "location_id": "whiterun",
                    "game_time": 38.0 + i as f64,
                    "summary": format!("Whiterun witnessed murder #{i}"),
                    "significance": 0.9,
                    "witnesses": ["0x0001A677"],
                    "propagation_radius": { "kind": "max_hops", "hops": 0 },
                    "reputation_delta": -35.0
                }))
                .send()
                .await
                .unwrap();
        }

        // Promise utterance to Ralof -> P-4 Scribe creates PersonalFact + shareable Gossip
        client
            .post(format!("http://{addr}/api/sim/utterance"))
            .json(&serde_json::json!({
                "npc_id": "0x0002BF9E",
                "text": "I promise to protect Riverwood!",
                "mode": "speech",
                "game_time_hours": 40.0
            }))
            .send()
            .await
            .unwrap();

        let gossip_before: GossipMemoryResponse = client
            .get(format!("http://{addr}/api/gossip"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(gossip_before.nodes.len() >= 2);
        let grants_before = gossip_before.grants.len();

        // Offline Gossip Tick spreads Ralof's gossip along social_links
        client
            .post(format!("http://{addr}/api/sim/gossip_tick"))
            .json(&serde_json::json!({ "game_time_hours": 41.0 }))
            .send()
            .await
            .unwrap();

        let gossip_after: GossipMemoryResponse = client
            .get(format!("http://{addr}/api/gossip"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(gossip_after.grants.len() > grants_before);

        // Online Radiant Banter: Alvor <-> Jarl Balgruuf
        let banter_cmds: Vec<domain::GameCommand> = client
            .post(format!("http://{addr}/api/sim/radiant_banter"))
            .json(&serde_json::json!({
                "npc_a": "0x00013482",
                "npc_b": "0x0001A677",
                "location_id": "whiterun",
                "game_time_hours": 42.0,
                "witnesses": ["0x0002BFA2"]
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(banter_cmds.len(), 2);

        let journal_m3: Vec<SessionJournalEntry> = client
            .get(format!("http://{addr}/api/journal"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(journal_m3.iter().any(|e| e.kind == "quest_mapped"));
        assert!(journal_m3.iter().any(|e| e.kind == "reputation_escalated"));
        assert!(journal_m3.iter().any(|e| e.kind == "memory_committed"));
        assert!(journal_m3.iter().any(|e| e.kind == "social_gossip"));
        assert!(journal_m3.iter().any(|e| e.kind == "radiant_banter"));

        // M6: Prompt Studio & Cost/Budget Telemetry endpoints
        let prompts: serde_json::Value = client
            .get(format!("http://{addr}/api/prompts"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(prompts["blocks"].as_array().unwrap().len() >= 5);

        client
            .post(format!("http://{addr}/api/prompts/block"))
            .json(&serde_json::json!({
                "id": "npc_ralof_studio_test",
                "kind": "mood",
                "scope": { "scope": "npc", "target_id": "0x0002BF9E" },
                "enabled": true,
                "priority": 25,
                "template": "Mood: Studio override active for {{name}}."
            }))
            .send()
            .await
            .unwrap();

        let preview: serde_json::Value = client
            .post(format!("http://{addr}/api/prompts/preview"))
            .json(&serde_json::json!({ "npc_id": "0x0002BF9E", "game_time_hours": 42.0 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(preview["full_text"]
            .as_str()
            .unwrap()
            .contains("Studio override active for Ralof."));

        let switched: serde_json::Value = client
            .post(format!("http://{addr}/api/telemetry/model"))
            .json(&serde_json::json!({ "model": "gpt-4.1-mini" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(switched["active_model"].as_str().unwrap(), "gpt-4.1-mini");

        let budget: serde_json::Value = client
            .get(format!("http://{addr}/api/telemetry/budget"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(budget["max_context_chars"].as_u64().unwrap() >= 256);

        // M7: Worldview synthesis tick + GET /api/worldview/{npc_id} + idempotency
        let wv1: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/worldview-tick"))
            .json(&serde_json::json!({ "npc_id": "0x0002BF9E", "game_time_hours": 42.5 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!wv1["opinions"].as_array().unwrap().is_empty());
        assert!(!wv1["commands"].as_array().unwrap().is_empty());

        let wv_list: serde_json::Value = client
            .get(format!("http://{addr}/api/worldview/0x0002BF9E"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(wv_list["count"].as_u64().unwrap() >= 1);
    }
}
