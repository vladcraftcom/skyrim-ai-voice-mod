use adapter_transport_ws::{
    AiLifeLoopConfig, CommandAckRecord, SessionJournalEntry, SidecarRuntime,
};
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

#[derive(Deserialize, Default)]
pub struct DialoguesQuery {
    pub npc_id: Option<String>,
    pub commit_id: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct WorldviewQuery {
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
    #[serde(default)]
    pub quest_name: Option<String>,
    #[serde(default)]
    pub quest_type: Option<String>,
    #[serde(default)]
    pub is_completed: bool,
}

#[derive(Deserialize)]
pub struct SimRadiantBanterRequest {
    pub npc_a: String,
    pub npc_b: String,
    pub location_id: String,
    pub game_time_hours: f64,
    #[serde(default)]
    pub witnesses: Vec<String>,
    #[serde(default)]
    pub quest_name: Option<String>,
    #[serde(default)]
    pub quest_type: Option<String>,
    #[serde(default)]
    pub is_completed: bool,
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
        .route("/api/quests/lifecycle", get(quests_lifecycle_list_handler))
        .route("/api/quests/author", post(quests_author_handler))
        .route("/api/aftermath", get(aftermath_handler))
        .route("/api/gossip", get(gossip_handler))
        .route("/api/awareness", get(awareness_list_handler))
        .route("/api/awareness/{npc_id}", get(awareness_one_handler))
        .route("/api/dev/status", get(dev_status_handler))
        .route("/api/dev/command", post(dev_command_handler))
        .route("/api/dev/overlay", post(dev_overlay_handler))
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
        .route("/api/sim/event-catalog", get(sim_event_catalog_handler))
        .route("/api/sim/catalog-event", post(sim_catalog_event_handler))
        .route("/api/sim/rumor-waves", get(sim_rumor_waves_handler))
        .route("/api/sim/world-loop/step", post(sim_world_loop_step_handler))
        .route("/api/sim/world-loop/start", post(sim_world_loop_start_handler))
        .route("/api/sim/world-loop/stop", post(sim_world_loop_stop_handler))
        .route("/api/sim/world-loop/status", get(sim_world_loop_status_handler))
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
        .route("/api/dialogues", get(dialogues_list_handler))
        .route("/api/worldview", get(worldview_list_all_handler))
        .route("/api/worldview/{npc_id}", get(worldview_get_npc_handler))
        .route("/api/sim/worldview-tick", post(sim_worldview_tick_handler))
        .route("/api/life-loop/status", get(life_loop_status_handler))
        .route("/api/life-loop/config", post(life_loop_config_handler))
        .route("/api/life-loop/tick", post(life_loop_tick_handler))
        .route("/api/world-sim/tick", post(world_sim_tick_handler))
        .route("/api/world-sim/consequence", post(world_sim_consequence_handler))
        .route("/api/world-sim/consequences", get(world_sim_consequences_list_handler))
        .route("/api/director/status", get(director_status_handler))
        .route("/api/director/config", post(director_config_handler))
        .route("/api/director/scenario", post(director_scenario_handler))
        .route("/api/director/scenarios/pending", get(director_pending_scenarios_handler))
        .route("/api/director/archetypes", get(director_archetypes_handler))
        .route("/api/audit/sessions", get(audit_sessions_list_handler))
        .route("/api/audit/sessions/{session_id}/events", get(audit_session_events_handler))
        .route("/api/audit/sessions/{session_id}/step/{seq}", get(audit_session_step_handler))
        .route(
            "/api/language",
            get(language_get_handler).post(language_set_handler),
        )
        .with_state(runtime)
}

#[derive(Deserialize)]
pub struct SetLanguageRequest {
    pub override_code: Option<String>,
}

/// M21-2: Returns the current 3-tier `LanguageState` (override / auto-detected / startup fallback).
async fn language_get_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.language_tracker.effective()))
}

/// M21-2: Sets an explicit language override (e.g. `"ru"`, `"en"`) or resets to `"auto"`.
async fn language_set_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SetLanguageRequest>,
) -> impl IntoResponse {
    let state = rt
        .language_tracker
        .set_override(req.override_code.as_deref());
    let payload = serde_json::to_value(&state).unwrap_or_default();
    rt.debug_cb.emit("language:updated", payload).await;
    (StatusCode::OK, Json(state))
}

#[derive(Deserialize, Default)]
pub struct AuditEventsQuery {
    pub offset: Option<u64>,
    pub limit: Option<u64>,
    pub kind: Option<String>,
    pub commit_id: Option<String>,
    pub q: Option<String>,
}

/// M20-3: Lists all per-session immutable SQLite audit log files (newest first).
async fn audit_sessions_list_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    match rt.session_audit.list_sessions().await {
        Ok(sessions) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "count": sessions.len(),
                "sessions": sessions,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// M20-3: Paginated read-only query of raw records in a session SQLite file.
async fn audit_session_events_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path(session_id): Path<String>,
    Query(q): Query<AuditEventsQuery>,
) -> impl IntoResponse {
    let stream_kind = q.kind.as_deref().and_then(domain::AuditStreamKind::from_str_opt);
    let query = domain::SessionAuditQuery {
        offset: q.offset.unwrap_or(0),
        limit: q.limit.unwrap_or(100),
        stream_kind,
        commit_id: q.commit_id,
        search: q.q,
    };
    match rt.session_audit.read_session_records(&session_id, query).await {
        Ok(page) => (StatusCode::OK, Json(page)).into_response(),
        Err(domain::DomainError::EntityNotFound(msg)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Err(domain::DomainError::ActionRejected(msg)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// M20-3: Step-by-step retrospective snapshot for a single `seq`, its correlated records
/// (e.g. `LlmRequest` <-> `LlmResponse` or `GameCommand` <-> `CommandAck`), and KG commit metadata.
async fn audit_session_step_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path((session_id, seq)): Path<(String, u64)>,
) -> impl IntoResponse {
    match rt.session_audit.read_session_step(&session_id, seq).await {
        Ok(Some(step)) => {
            let commit_meta = if let Some(ref cid) = step.record.commit_id {
                rt.kg
                    .list_commits()
                    .await
                    .ok()
                    .and_then(|list| list.into_iter().find(|c| c.commit_id == *cid))
            } else {
                None
            };
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "session": step.session,
                    "record": step.record,
                    "correlated": step.correlated,
                    "total_records": step.total_records,
                    "commit": commit_meta,
                })),
            )
                .into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("step {seq} not found in session '{session_id}'") })),
        )
            .into_response(),
        Err(domain::DomainError::EntityNotFound(msg)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Err(domain::DomainError::ActionRejected(msg)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct LifeLoopTickRequest {
    #[serde(default)]
    pub force_ignore_cooldowns: bool,
}

async fn life_loop_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.ai_life_status())).into_response()
}

/// M13-2: Trigger an on-demand 0-LLM `world-sim` living world event & push it to the native HUD.
async fn world_sim_tick_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    match rt.run_world_sim_ticker_step(true).await {
        Ok(Some(out)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "output": out,
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "idle",
                "output": null,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct WorldConsequenceRequest {
    #[serde(default)]
    pub template_id: Option<String>,
    #[serde(default)]
    pub target_actor_id: Option<String>,
}

/// M15-2 (journal#311): Trigger a cascading `WorldConsequencePlan` (KG aftermath + Courier + Custom Item).
async fn world_sim_consequence_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    payload: Option<Json<WorldConsequenceRequest>>,
) -> impl IntoResponse {
    let req = payload.map(|j| j.0).unwrap_or_default();
    match rt
        .trigger_world_consequence(
            req.template_id.as_deref(),
            req.target_actor_id.as_deref(),
        )
        .await
    {
        Ok(plan) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "plan": plan,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// M19-3: Lists all declarative multi-stage quests tracked by `QuestLifecycleEngine`
/// plus the player's recent Skyrim + AI quest history.
async fn quests_lifecycle_list_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    let quests = rt.list_lifecycle_quests();
    let player_quest_history = rt.list_player_quest_history();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": quests.len(),
            "quests": quests,
            "player_quest_history": player_quest_history,
        })),
    )
}

/// M19-3: High-level declarative quest authoring handle for Orchestrator / Dev / UI.
async fn quests_author_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(blueprint): Json<consequence_engine::QuestBlueprint>,
) -> impl IntoResponse {
    let quest_id = blueprint.quest_id.clone();
    let title = blueprint.title.clone();
    match rt.author_quest(blueprint).await {
        Ok(dispatched) => {
            let tracked = rt
                .list_lifecycle_quests()
                .into_iter()
                .find(|q| q.blueprint.quest_id == quest_id);
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "quest_id": quest_id,
                    "title": title,
                    "dispatched": dispatched,
                    "quest": tracked,
                })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// M16-2: Lists recent `ConsequencePlan`s (newest first) for Web Dashboard & Android Companion App.
async fn world_sim_consequences_list_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    let plans = rt.recent_consequences();
    let views: Vec<serde_json::Value> = plans
        .iter()
        .map(|p| {
            let custom_item = p.game_directives.iter().find_map(|d| match d {
                consequence_engine::GameDirective::SpawnCustomArtifact {
                    custom_name,
                    base_archetype_id,
                    power_multiplier,
                    lore_description,
                    ..
                } => Some(serde_json::json!({
                    "custom_name": custom_name,
                    "base_form_id": base_archetype_id,
                    "temper_health_mult": power_multiplier,
                    "lore_description": lore_description,
                })),
                _ => None,
            });
            let courier_contract = p.game_directives.iter().find_map(|d| match d {
                consequence_engine::GameDirective::DeliverContract {
                    sender,
                    title,
                    body,
                    reward_currency,
                    ..
                } => Some(serde_json::json!({
                    "sender": sender,
                    "title": title,
                    "body": body,
                    "reward_gold": reward_currency,
                })),
                _ => None,
            });
            serde_json::json!({
                "consequence_id": p.consequence_id,
                "template_id": p.template_id,
                "game_id": p.game_id,
                "generated_by_llm": p.generated_by_llm,
                "location_id": p.location_id,
                "location_name": p.location_name,
                "aftermath_summary": p.aftermath_summary,
                "commit_ref": p.commit_ref,
                "game_time_hours": p.game_time_hours,
                "custom_item": custom_item,
                "courier_contract": courier_contract,
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": views.len(),
            "director": rt.director_status(),
            "consequences": views,
        })),
    )
        .into_response()
}

/// M16-2: Returns standalone `ConsequenceDirector` status (policy, LLM/template counts, cooldown).
async fn director_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.director_status())).into_response()
}

/// M16-2: Updates `ConsequenceDirector` policy at runtime.
async fn director_config_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(policy): Json<consequence_engine::ConsequencePolicy>,
) -> impl IntoResponse {
    rt.update_director_policy(policy);
    (StatusCode::OK, Json(rt.director_status())).into_response()
}

/// M17-2: Director Scenario Execution Router — executes or queues any composite scenario
/// (courier letter, custom items, NPC spawns, multi-sided skirmishes) with location-aware deferred spawn.
async fn director_scenario_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<consequence_engine::ScenarioDirectiveRequest>,
) -> impl IntoResponse {
    match rt.execute_director_scenario(req).await {
        Ok((plan, dispatched)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "dispatched": dispatched,
                "plan": plan,
                "pending_scenarios": rt.pending_scenarios.snapshot(),
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

/// M17-2: Lists all location-scoped deferred scenarios waiting for player arrival.
async fn director_pending_scenarios_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    let snap = rt.pending_scenarios.snapshot();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "player_location": rt.pending_scenarios.player_location(),
            "pending_by_location": snap,
        })),
    )
        .into_response()
}

/// M17-2: Lists verified semantic Skyrim archetypes (`actor` + `item`) available to the Director & LLM.
async fn director_archetypes_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let entries = rt.archetypes.list();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": entries.len(),
            "archetypes": entries,
        })),
    )
        .into_response()
}

async fn life_loop_config_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(cfg): Json<AiLifeLoopConfig>,
) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.update_ai_life_config(cfg))).into_response()
}

async fn life_loop_tick_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    body: Option<Json<LifeLoopTickRequest>>,
) -> impl IntoResponse {
    let force = body.map(|b| b.force_ignore_cooldowns).unwrap_or(false);
    match rt.run_ai_life_tick(force).await {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct DevOverlayRequest {
    pub category: String,
    pub npc_name: String,
    pub summary: String,
    #[serde(default)]
    pub detail: String,
}

async fn dev_overlay_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<DevOverlayRequest>,
) -> impl IntoResponse {
    let gt = rt.current_game_time();
    let receivers = rt
        .push_overlay_event(&req.category, req.npc_name, req.summary, req.detail, gt)
        .await;
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "pushed_to_clients": receivers })),
    )
        .into_response()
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

async fn dialogues_list_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<DialoguesQuery>,
) -> impl IntoResponse {
    let traces = rt
        .orchestrator
        .dialogue_traces()
        .list(q.npc_id.as_deref(), q.commit_id.as_deref());
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": traces.len(),
            "dialogues": traces,
        })),
    )
        .into_response()
}

async fn worldview_list_all_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<WorldviewQuery>,
) -> impl IntoResponse {
    let cid = match q.commit_id {
        Some(c) => c,
        None => match rt.kg.head().await {
            Ok(Some(c)) => c,
            _ => {
                return (
                    StatusCode::OK,
                    Json(serde_json::json!({ "count": 0, "opinions": [] })),
                )
                    .into_response();
            }
        },
    };
    let full = match rt.kg.query_full(&cid).await {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let opinions = domain::extract_worldview_opinions(&full);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "commit_id": cid,
            "count": opinions.len(),
            "opinions": opinions,
        })),
    )
        .into_response()
}

async fn worldview_get_npc_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path(npc_id): Path<String>,
    Query(q): Query<WorldviewQuery>,
) -> impl IntoResponse {
    let cid = match q.commit_id {
        Some(c) => c,
        None => match rt.kg.head().await {
            Ok(Some(c)) => c,
            _ => {
                return (
                    StatusCode::OK,
                    Json(serde_json::json!({ "npc_id": npc_id, "opinions": [] })),
                )
                    .into_response();
            }
        },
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

#[derive(Deserialize)]
pub struct CatalogEventRequest {
    pub event_kind: String,
    pub location_id: String,
    #[serde(default)]
    pub witness_mode: Option<String>,
    #[serde(default)]
    pub game_time_hours: Option<f64>,
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct RumorWavesQuery {
    pub commit_id: Option<String>,
    pub game_time: Option<f64>,
}

#[derive(Deserialize, Default)]
pub struct WorldLoopStepRequest {
    #[serde(default)]
    pub hours_step: Option<f64>,
    #[serde(default)]
    pub events_per_step: Option<usize>,
    #[serde(default)]
    pub player_location: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct WorldLoopStartRequest {
    #[serde(default)]
    pub interval_ms: Option<u64>,
    #[serde(default)]
    pub hours_step: Option<f64>,
    #[serde(default)]
    pub events_per_step: Option<usize>,
    #[serde(default)]
    pub player_location: Option<String>,
}

async fn sim_event_catalog_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": domain::SKYRIM_EVENT_CATALOG.len(),
            "events": domain::SKYRIM_EVENT_CATALOG,
        })),
    )
        .into_response()
}

async fn sim_catalog_event_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<CatalogEventRequest>,
) -> impl IntoResponse {
    let gt = req.game_time_hours.unwrap_or_else(|| rt.current_game_time());
    let Some(ev) = domain::build_catalog_world_event(
        &rt.world_pack,
        &req.event_kind,
        &req.location_id,
        gt,
        req.witness_mode.as_deref(),
        req.summary.as_deref(),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": format!("unknown event_kind '{}'", req.event_kind) })),
        )
            .into_response();
    };
    let ev_clone = ev.clone();
    match rt.process_game_event(GameEvent::WorldEventOccurred(ev)).await {
        Ok(_) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "event": ev_clone,
                "head_commit_id": rt.kg.head().await.ok().flatten(),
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

async fn sim_rumor_waves_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Query(q): Query<RumorWavesQuery>,
) -> impl IntoResponse {
    let cid = match q.commit_id {
        Some(c) => c,
        None => match rt.kg.head().await {
            Ok(Some(c)) => c,
            _ => {
                return (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "game_time_hours": rt.current_game_time(),
                        "total_npcs": rt.world_pack.npcs.len(),
                        "count": 0,
                        "waves": []
                    })),
                )
                    .into_response();
            }
        },
    };
    let events = match rt.kg.list_world_events(&cid).await {
        Ok(e) => e,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };
    let gt = q.game_time.unwrap_or_else(|| rt.current_game_time());
    let waves = domain::compute_rumor_waves(&rt.world_pack, &events, gt);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "commit_id": cid,
            "game_time_hours": gt,
            "total_npcs": rt.world_pack.npcs.len(),
            "count": waves.len(),
            "waves": waves,
        })),
    )
        .into_response()
}

async fn sim_world_loop_step_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    payload: Option<Json<WorldLoopStepRequest>>,
) -> impl IntoResponse {
    let req = payload.map(|Json(p)| p).unwrap_or_default();
    let hours_step = req.hours_step.unwrap_or(4.0);
    let events_per_step = req.events_per_step.unwrap_or(1);
    let player_location = req.player_location.unwrap_or_else(|| "whiterun".into());
    match rt
        .run_world_loop_step(hours_step, events_per_step, &player_location)
        .await
    {
        Ok(outcome) => (StatusCode::OK, Json(outcome)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn sim_world_loop_start_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    payload: Option<Json<WorldLoopStartRequest>>,
) -> impl IntoResponse {
    let req = payload.map(|Json(p)| p).unwrap_or_default();
    let status = rt.start_world_loop(
        req.interval_ms.unwrap_or(2500),
        req.hours_step.unwrap_or(4.0),
        req.events_per_step.unwrap_or(1),
        req.player_location.unwrap_or_else(|| "whiterun".into()),
    );
    (StatusCode::OK, Json(status)).into_response()
}

async fn sim_world_loop_stop_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let status = rt.stop_world_loop();
    (StatusCode::OK, Json(status)).into_response()
}

async fn sim_world_loop_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.world_loop_status())).into_response()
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
        quest_name: req.quest_name,
        quest_type: req.quest_type,
        is_completed: req.is_completed,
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

        // M8-1: GET /api/worldview (all NPCs) + GET /api/dialogues (all + filtered by npc_id)
        let wv_all: serde_json::Value = client
            .get(format!("http://{addr}/api/worldview"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(wv_all["count"].as_u64().unwrap() >= 1);

        let dlg_all: serde_json::Value = client
            .get(format!("http://{addr}/api/dialogues"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(dlg_all["count"].as_u64().unwrap() >= 1);

        let dlg_ralof: serde_json::Value = client
            .get(format!("http://{addr}/api/dialogues?npc_id=0x0002BF9E"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(dlg_ralof["count"].as_u64().unwrap() >= 1);
        assert_eq!(
            dlg_ralof["dialogues"][0]["npc_id"].as_str().unwrap(),
            "0x0002BF9E"
        );

        // M8-2: Verify embedded Dashboard HTML exposes Dialogues, Worldview, and Active KG Highlight controls
        let html = client
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("id=\"dialoguesPanel\""));
        assert!(html.contains("id=\"worldviewPanel\""));
        assert!(html.contains("id=\"canvasStats\""));
        assert!(html.contains("id=\"btnClearHighlight\""));
        assert!(html.contains("id=\"btnWorldviewTick\""));
        // M9-3: Full-Skyrim scalable map, searchable NPC picker, Rumors tab & Event Launcher
        assert!(html.contains("id=\"rumorsPanel\""));
        assert!(html.contains("id=\"npcSearch\""));
        assert!(html.contains("id=\"btnStepWorldLoop\""));
        assert!(html.contains("id=\"btnToggleAutoSim\""));
        assert!(html.contains("id=\"eventCatalogSelect\""));
        assert!(html.contains("id=\"btnEmitCatalogEvent\""));
        // M18-3: Mobile-responsive portrait layout, pane switcher, and touch pan/pinch-zoom
        assert!(html.contains("@media (max-width: 860px)"));
        assert!(html.contains("id=\"mobileNav\""));
        assert!(html.contains("touch-action: none"));
        assert!(html.contains("touchstart"));
        assert!(html.contains("touchmove"));
    }

    #[tokio::test]
    async fn m9_2_zero_llm_offline_world_loop_catalog_and_rumor_waves() {
        let wp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../worlds/skyrim/world_pack.json");
        let raw = std::fs::read_to_string(&wp_path).expect("read worlds/skyrim/world_pack.json");
        let wp: Arc<WorldPack> = Arc::new(serde_json::from_str(&raw).expect("valid world_pack"));

        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(adapter_transport_ws::EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone())
                .with_debug_callback(debug_cb.clone()),
        );
        kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        let orchestrator = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(ProfileStubTtsAdapter),
                Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone())),
            )
            .with_debug_callback(debug_cb.clone()),
        );

        let rt = Arc::new(SidecarRuntime::new(wp.clone(), kg, orchestrator, debug_cb));
        let app = dashboard_router(rt);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();

        // 1. Catalog exposes all 26 Skyrim world events
        let catalog: serde_json::Value = client
            .get(format!("http://{addr}/api/sim/event-catalog"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(catalog["count"].as_u64().unwrap(), 26);

        // 2. Silent theft (0 witnesses — INV-1) creates 0 informed NPCs
        let silent: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/catalog-event"))
            .json(&serde_json::json!({
                "event_kind": "silent_theft",
                "location_id": "whiterun",
                "game_time_hours": 1.0
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(silent["ok"], true);
        assert!(silent["event"]["witnesses"].as_array().unwrap().is_empty());

        // 3. Witnessed Dragon Slain in Whiterun
        let dragon: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/catalog-event"))
            .json(&serde_json::json!({
                "event_kind": "dragon_slain",
                "location_id": "whiterun",
                "game_time_hours": 1.0
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dragon["ok"], true);
        assert!(!dragon["event"]["witnesses"].as_array().unwrap().is_empty());

        // 4. Run 3 Zero-LLM Offline World-Loop steps (+6h each = 18h elapsed)
        let mut total_rumor_grants = 0u64;
        for _ in 0..3 {
            let step: serde_json::Value = client
                .post(format!("http://{addr}/api/sim/world-loop/step"))
                .json(&serde_json::json!({
                    "hours_step": 6.0,
                    "events_per_step": 1,
                    "player_location": "whiterun"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(step["llm_calls"].as_u64().unwrap(), 0, "Zero-LLM guarantee violated!");
            assert_eq!(step["events_generated"].as_array().unwrap().len(), 1);
            total_rumor_grants += step["new_rumor_grants"].as_u64().unwrap();
        }
        assert!(total_rumor_grants > 0, "expected rumor grants across Skyrim holds");

        // 5. Inspect Rumor Waves: silent theft has 0 informed NPCs, dragon_slain spread to > 100 off-screen NPCs across multiple holds!
        let waves: serde_json::Value = client
            .get(format!("http://{addr}/api/sim/rumor-waves"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let wave_arr = waves["waves"].as_array().unwrap();
        let silent_wave = wave_arr
            .iter()
            .find(|w| w["event_kind"] == "silent_theft")
            .unwrap();
        assert_eq!(silent_wave["informed_npc_count"].as_u64().unwrap(), 0);

        let dragon_wave = wave_arr
            .iter()
            .find(|w| w["event_kind"] == "dragon_slain")
            .unwrap();
        assert!(
            dragon_wave["reached_settlements"].as_array().unwrap().len() >= 3,
            "dragon rumor should reach multiple Skyrim holds by t=18h"
        );
        assert!(
            dragon_wave["informed_npc_count"].as_u64().unwrap() >= 100,
            "hundreds of off-screen Skyrim NPCs should hear the dragon rumor"
        );

        // 6. Auto-loop start / status / stop lifecycle
        let started: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/world-loop/start"))
            .json(&serde_json::json!({ "interval_ms": 5000, "hours_step": 2.0, "events_per_step": 1 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(started["running"], true);
        assert_eq!(started["llm_calls"], 0);

        let stopped: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/world-loop/stop"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(stopped["running"], false);
    }

    #[tokio::test]
    async fn m20_3_dashboard_audit_replay_api_and_readonly_step_inspector() {
        use adapter_kg_sqlite::SqliteSessionAuditLog;
        use domain::{AuditingKgWrapper, AuditingLlmWrapper, SessionAuditPort};

        let tmp_dir =
            std::env::temp_dir().join(format!("skyrim_m20_3_{}", Uuid::new_v4().simple()));
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(domain::NoopDebugCallback);
        let audit: Arc<dyn SessionAuditPort> = Arc::new(SqliteSessionAuditLog::new(&tmp_dir).unwrap());
        let raw_kg: Arc<dyn KnowledgeGraphPort> =
            Arc::new(SqliteKnowledgeGraph::in_memory().unwrap().with_world_pack(wp.clone()));
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(AuditingKgWrapper::new(raw_kg, audit.clone()));
        let root_commit = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let llm: Arc<dyn domain::LLMPort> = Arc::new(AuditingLlmWrapper::new(
            Arc::new(MockLlmAdapter),
            audit.clone(),
        ));
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm,
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        ));
        let runtime = Arc::new(SidecarRuntime::new_with_audit(
            wp,
            kg,
            orch,
            cb,
            audit.clone(),
        ));

        // Load #1 -> Dialogue -> Load #2 (seals Load #1 strictly read-only)
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Save12_ReplayTest".into(),
                commit_id: root_commit.clone(),
                player_name: Some("James".into()),
            })
            .await
            .unwrap();
        let s1_id = audit.active_session().await.unwrap().unwrap().session_id;
        let scene = SceneContext {
            location_id: "whiterun".into(),
            game_time_hours: 12.0,
            weather: Some("Clear".into()),
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["0x0001A66A".into()],
            nearby_items: vec![],
        };
        runtime
            .process_game_event(GameEvent::DialogueStarted {
                npc_id: "0x0001A66A".into(),
                npc_name: "Amren".into(),
                scene: scene.clone(),
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::PlayerUtterance {
                npc_id: "0x0001A66A".into(),
                text: "Tell me about Whiterun!".into(),
                mode: InputMode::Speech,
                scene,
            })
            .await
            .unwrap();
        runtime
            .process_game_event(GameEvent::SessionLoad {
                save_name: "Save12_ReplayTest".into(),
                commit_id: root_commit,
                player_name: Some("James".into()),
            })
            .await
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = dashboard_router(runtime);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();

        // 1. GET /api/audit/sessions
        let sessions_resp: serde_json::Value = client
            .get(format!("http://{addr}/api/audit/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sessions = sessions_resp["sessions"].as_array().unwrap();
        assert!(sessions.len() >= 2);
        let s1 = sessions.iter().find(|s| s["session_id"] == s1_id).unwrap();
        assert_eq!(s1["sealed"], true);
        assert_eq!(s1["is_active"], false);

        // 2. GET /api/audit/sessions/{id}/events?kind=llm_request&q=Whiterun
        let events_resp: serde_json::Value = client
            .get(format!(
                "http://{addr}/api/audit/sessions/{s1_id}/events?kind=llm_request&q=Whiterun"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let recs = events_resp["records"].as_array().unwrap();
        assert!(!recs.is_empty(), "expected filtered llm_request records");
        let llm_req_seq = recs[0]["seq"].as_u64().unwrap();

        // 3. GET /api/audit/sessions/{id}/step/{seq} -> returns correlated LlmResponse pair
        let step_resp: serde_json::Value = client
            .get(format!(
                "http://{addr}/api/audit/sessions/{s1_id}/step/{llm_req_seq}"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(step_resp["record"]["stream_kind"], "llm_request");
        let corr = step_resp["correlated"].as_array().unwrap();
        assert!(
            corr.iter().any(|c| c["stream_kind"] == "llm_response"),
            "expected correlated llm_response for llm_request step"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn m21_2_dashboard_language_api_override_and_auto_reset() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(domain::NoopDebugCallback);
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let lang = Arc::new(domain::LanguageTracker::new(None, "en".into()));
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
            .with_language_tracker(lang),
        );
        let runtime = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = dashboard_router(runtime);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        let init: serde_json::Value = client
            .get(format!("http://{addr}/api/language"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(init["effective_code"], "en");

        let ru: serde_json::Value = client
            .post(format!("http://{addr}/api/language"))
            .json(&serde_json::json!({ "override_code": "ru" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ru["effective_code"], "ru");
        assert_eq!(ru["display_name"], "Russian");
        assert_eq!(ru["source"], "override");

        let reset: serde_json::Value = client
            .post(format!("http://{addr}/api/language"))
            .json(&serde_json::json!({ "override_code": "auto" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reset["effective_code"], "en");
        assert_eq!(reset["source"], "startup_fallback");
    }
}
