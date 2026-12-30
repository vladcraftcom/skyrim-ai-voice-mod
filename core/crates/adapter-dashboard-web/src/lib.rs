use adapter_transport_ws::{
    AiLifeLoopConfig, CommandAckRecord, SessionJournalEntry, SidecarRuntime,
};
use axum::body::Bytes;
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
const ACTIONS_GRAPH_HTML: &str = include_str!("../static/actions-graph.html");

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
        .route("/actions-graph", get(actions_graph_handler))
        .route("/api/commits", get(commits_handler))
        .route("/api/graph", get(graph_handler))
        .route("/api/graph/activity", get(graph_activity_handler))
        .route("/api/quests", get(quests_handler))
        .route("/api/quests/lifecycle", get(quests_lifecycle_list_handler))
        .route("/api/quests/author", post(quests_author_handler))
        .route("/api/aftermath", get(aftermath_handler))
        .route("/api/gossip", get(gossip_handler))
        .route("/api/awareness", get(awareness_list_handler))
        .route("/api/awareness/{npc_id}", get(awareness_one_handler))
        .route("/api/behaviors/active", get(behaviors_active_handler))
        .route("/api/action-pipelines", get(action_pipelines_handler))
        .route("/api/artifacts", get(artifacts_list_handler))
        .route(
            "/api/artifacts/{artifact_id}/utterance",
            post(artifact_utterance_handler),
        )
        .route("/api/dev/spawn-item", post(dev_spawn_item_handler))
        .route("/api/dev/status", get(dev_status_handler))
        .route("/api/llm/status", get(llm_status_handler))
        .route("/api/dev/command", post(dev_command_handler))
        .route("/api/dev/set-timescale", post(dev_set_timescale_handler))
        .route("/api/dev/overlay", post(dev_overlay_handler))
        .route(
            "/api/dev/template_quests",
            get(dev_list_template_quests_handler).post(dev_start_template_quest_handler),
        )
        .route("/api/journal", get(journal_handler))
        .route("/api/pipeline/status", get(status_handler))
        .route("/api/events/stream", get(sse_handler))
        .route("/api/tts/status", get(tts_status_handler))
        .route("/api/tts/register_worker", post(tts_register_worker_handler))
        .route("/api/tts/upload/{request_id}", post(tts_upload_handler))
        .route("/api/dialogue/active", get(dialogue_active_handler))
        .route("/api/dialogue/utterance", post(dialogue_utterance_handler))
        .route("/api/dialogue/public", post(dialogue_public_handler))
        .route("/api/dialogue/voice_audio", post(dialogue_voice_audio_handler))
        .route("/api/dialogue/branching", get(dialogue_branching_list_handler))
        .route(
            "/api/dialogue/branching/select",
            post(dialogue_branching_select_handler),
        )
        .route(
            "/api/director/spawn-branching-npc",
            post(director_spawn_branching_npc_handler),
        )
        .route(
            "/api/settings/mortality",
            get(settings_mortality_get_handler).post(settings_mortality_set_handler),
        )
        .route("/static/skyrim-map.svg", get(skyrim_map_svg_handler))
        .route("/api/map/overlay", get(map_overlay_handler))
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
        .route("/api/director/cycle", post(director_cycle_handler))
        .route("/api/director/scenario", post(director_scenario_handler))
        .route("/api/director/scenarios/pending", get(director_pending_scenarios_handler))
        .route("/api/director/archetypes", get(director_archetypes_handler))
        .route(
            "/api/sim/cadence",
            get(sim_cadence_get_handler).post(sim_cadence_set_handler),
        )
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

/// M24-3 (#459): Returns active WorldSim & Courier cadence preset and live cooldown status.
async fn sim_cadence_get_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    (StatusCode::OK, Json(rt.sim_cadence_status()))
}

/// M24-3 (#459): Updates WorldSim & Courier cadence (`extreme`, `normal`, or custom seconds).
async fn sim_cadence_set_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<adapter_transport_ws::SimCadenceUpdateRequest>,
) -> impl IntoResponse {
    let status = rt.update_sim_cadence(req);
    (StatusCode::OK, Json(status))
}

/// M24-3 (#457, #458): Triggers one real cascading orchestrator cycle (replaces hardcoded Forge Consequence).
async fn director_cycle_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    match rt.run_orchestrator_cycle().await {
        Ok(Some(plan)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "consequence": plan,
            })),
        ),
        Ok(None) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "consequence": serde_json::Value::Null,
                "note": "no eligible consequence or world event to cascade",
            })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "ok": false,
                "error": err,
            })),
        ),
    }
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

#[derive(Debug, Deserialize)]
struct SpawnBranchingNpcRequest {
    npc_name: String,
    #[serde(default = "default_traveler_archetype")]
    archetype_id: String,
    #[serde(default = "default_traveler_role")]
    role_label: String,
    location_id: String,
    rumor_headline: String,
    #[serde(default)]
    kg_knowledge_ids: Vec<String>,
    #[serde(default)]
    quest_hook_id: Option<String>,
    #[serde(default)]
    out_of_sight_distance_m: Option<f32>,
}

fn default_traveler_archetype() -> String {
    "traveler".into()
}

fn default_traveler_role() -> String {
    "wandering traveler".into()
}

#[derive(Debug, Deserialize)]
struct SelectBranchingChoiceRequest {
    tree_id: String,
    node_id: String,
    choice_id: String,
}

async fn director_spawn_branching_npc_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SpawnBranchingNpcRequest>,
) -> impl IntoResponse {
    match rt
        .spawn_branching_npc(
            req.npc_name,
            req.archetype_id,
            req.role_label,
            req.location_id,
            req.rumor_headline,
            req.kg_knowledge_ids,
            req.quest_hook_id,
            req.out_of_sight_distance_m,
        )
        .await
    {
        Ok(active) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "npc": active })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn dialogue_branching_list_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    let npcs = rt.list_branching_npcs();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "count": npcs.len(), "npcs": npcs })),
    )
        .into_response()
}

async fn dialogue_branching_select_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<SelectBranchingChoiceRequest>,
) -> impl IntoResponse {
    match rt
        .select_branching_choice(&req.tree_id, &req.node_id, &req.choice_id)
        .await
    {
        Ok(result) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "result": result })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct MortalityToggleRequest {
    enabled: bool,
}

async fn settings_mortality_get_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "universal_mortality": rt.universal_mortality(),
        })),
    )
        .into_response()
}

async fn settings_mortality_set_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<MortalityToggleRequest>,
) -> impl IntoResponse {
    let (enabled, receivers) = rt.set_universal_mortality(req.enabled).await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "universal_mortality": enabled,
            "pushed_to_game": receivers > 0,
        })),
    )
        .into_response()
}

const SKYRIM_MAP_SVG: &str = include_str!("../static/skyrim-map.svg");

async fn skyrim_map_svg_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
        SKYRIM_MAP_SVG,
    )
}

async fn map_overlay_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let settlements: Vec<serde_json::Value> = rt
        .world_pack
        .locations
        .iter()
        .map(|loc| {
            serde_json::json!({
                "id": loc.id,
                "name": loc.name,
                "tier": loc.tier,
            })
        })
        .collect();
    let roads_count = rt.world_pack.roads.len();
    let svg_bytes = SKYRIM_MAP_SVG.len();
    rt.debug_cb
        .emit(
            "dashboard:map_overlay_ready",
            serde_json::json!({
                "settlements_count": settlements.len(),
                "roads_count": roads_count,
                "backdrop_asset": "/static/skyrim-map.svg",
                "svg_bytes": svg_bytes,
            }),
        )
        .await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "backdrop_asset": "/static/skyrim-map.svg",
            "svg_bytes": svg_bytes,
            "settlements_count": settlements.len(),
            "roads_count": roads_count,
            "settlements": settlements,
        })),
    )
        .into_response()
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
    let mode = rt.rumor_propagation_mode();
    let waves = domain::compute_rumor_waves_with_mode(&rt.world_pack, &events, gt, mode);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "commit_id": cid,
            "game_time_hours": gt,
            "propagation_mode": mode,
            "total_npcs": rt.world_pack.npcs.len(),
            "count": waves.len(),
            "waves": waves,
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct DevSetTimescaleReq {
    timescale: f32,
    #[serde(default)]
    request_id: Option<String>,
}

async fn dev_set_timescale_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(body): Json<DevSetTimescaleReq>,
) -> impl IntoResponse {
    let clamped = body.timescale.clamp(1.0, 10000.0);
    let request_id = body
        .request_id
        .unwrap_or_else(|| format!("req_ts_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    let receivers = rt
        .push_game_command(domain::GameCommand::SetTimescale {
            request_id: request_id.clone(),
            timescale: clamped,
        })
        .await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "request_id": request_id,
            "timescale": clamped,
            "receivers": receivers,
        })),
    )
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

async fn actions_graph_handler() -> Html<&'static str> {
    Html(ACTIONS_GRAPH_HTML)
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
    pub open_ui_menus: Vec<String>,
    pub active_companions: Vec<String>,
    pub npc_llm: adapter_transport_ws::LlmEndpointInfo,
    pub live_llm: adapter_transport_ws::LlmEndpointInfo,
    pub director_llm: adapter_transport_ws::LlmEndpointInfo,
}

async fn dev_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let head = rt.kg.head().await.ok().flatten();
    let (npc_llm, director_llm) = rt.llm_info();
    let live_llm = rt.live_llm_info();
    (
        StatusCode::OK,
        Json(DevStatusResponse {
            connected_ws_clients: rt.connected_ws_clients(),
            head_commit_id: head,
            recent_acks: rt.recent_command_acks(),
            open_ui_menus: rt.open_ui_menus(),
            active_companions: rt.active_companions(),
            npc_llm,
            live_llm,
            director_llm,
        }),
    )
        .into_response()
}

/// M37-3 (journal#687, #690): Dedicated dual-speed & dual-role LLM status endpoint.
async fn llm_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let (npc_llm, director_llm) = rt.llm_info();
    let live_llm = rt.live_llm_info();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "npc_llm": npc_llm,
            "live_llm": live_llm,
            "director_llm": director_llm,
        })),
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

async fn behaviors_active_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let pipelines = rt.list_behavior_pipelines();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": pipelines.len(),
            "pipelines": pipelines,
        })),
    )
        .into_response()
}

/// M59-2 (journal#1033, #1038, #1041): Returns durable + live NPC Action Graph pipelines
/// (including full DAG nodes/edges, active step cursor, blackboard variables, and trace)
/// for real-time Web Dashboard and Android Mobile App observability.
async fn action_pipelines_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let persisted = rt.list_persisted_action_pipelines(50);
    let live = rt.list_behavior_pipelines();
    let mut actor_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for obs in rt.orchestrator.live_perception().list_fresh() {
        actor_names.insert(obs.npc_id.to_lowercase(), obs.npc_name.clone());
        if let Some(bf) = obs.base_form_id {
            actor_names.insert(bf.to_lowercase(), obs.npc_name.clone());
        }
    }
    for npc in &rt.world_pack.npcs {
        actor_names
            .entry(npc.id.to_lowercase())
            .or_insert_with(|| npc.name.clone());
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "count": if !persisted.is_empty() { persisted.len() } else { live.len() },
            "persisted_count": persisted.len(),
            "live_count": live.len(),
            "actor_names": actor_names,
            "persisted_pipelines": persisted,
            "live_pipelines": live,
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct DevSpawnItemRequest {
    base_form_id: String,
    #[serde(default)]
    target_actor_id: Option<String>,
    #[serde(default = "default_dev_near_actor")]
    near_actor_id: String,
    #[serde(default = "default_dev_spawn_count")]
    count: u32,
}

fn default_dev_near_actor() -> String {
    "player".to_string()
}

fn default_dev_spawn_count() -> u32 {
    1
}

/// M59-2 / M59-4 (journal#1038, #1040): Spawns a loose ground item (or inventory item) in-game
/// for controlled live Action Graph verification (e.g. Dragonsreach trash cleanup).
async fn dev_spawn_item_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<DevSpawnItemRequest>,
) -> impl IntoResponse {
    let request_id = format!(
        "req_dev_spawn_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let receivers = rt
        .push_game_command(domain::GameCommand::SpawnItem {
            request_id: request_id.clone(),
            base_form_id: req.base_form_id.clone(),
            target_actor_id: req.target_actor_id.clone(),
            near_actor_id: req.near_actor_id.clone(),
            count: req.count.max(1),
        })
        .await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "request_id": request_id,
            "base_form_id": req.base_form_id,
            "near_actor_id": req.near_actor_id,
            "count": req.count.max(1),
            "ws_receivers": receivers,
        })),
    )
        .into_response()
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

async fn graph_activity_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let events = rt.recent_kg_activity();
    Json(serde_json::json!({
        "ok": true,
        "count": events.len(),
        "events": events,
    }))
}

async fn sse_handler(
    State(rt): State<Arc<SidecarRuntime>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = rt.subscribe_events();
    let tts_rx = rt.tts_bridge.subscribe_jobs();
    let kg_act_rx = rt.subscribe_kg_activity();
    let debug_cb = Arc::clone(&rt.debug_cb);
    let stream = stream::unfold(
        (rx, tts_rx, kg_act_rx, debug_cb),
        |(mut rx, mut tts_rx, mut kg_act_rx, debug_cb)| async move {
            loop {
                tokio::select! {
                    res = rx.recv() => match res {
                        Ok(entry) => {
                            let data = serde_json::to_string(&entry).unwrap_or_default();
                            return Some((Ok(Event::default().data(data)), (rx, tts_rx, kg_act_rx, debug_cb)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    res = tts_rx.recv() => match res {
                        Ok(job) => {
                            let data = serde_json::to_string(&job).unwrap_or_default();
                            return Some((
                                Ok(Event::default().event("tts_synthesize_request").data(data)),
                                (rx, tts_rx, kg_act_rx, debug_cb),
                            ));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => continue,
                    },
                    res = kg_act_rx.recv() => match res {
                        Ok(act) => {
                            debug_cb
                                .emit(
                                    "dashboard:kg_activity_streamed",
                                    serde_json::json!({
                                        "op": act.op.as_str(),
                                        "node_count": act.node_ids.len(),
                                        "edge_count": act.edge_pairs.len(),
                                        "summary": act.summary,
                                    }),
                                )
                                .await;
                            let data = serde_json::to_string(&act).unwrap_or_default();
                            return Some((
                                Ok(Event::default().event("kg_activity").data(data)),
                                (rx, tts_rx, kg_act_rx, debug_cb),
                            ));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => continue,
                    }
                }
            }
        },
    );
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

#[derive(Deserialize)]
pub struct TtsRegisterWorkerRequest {
    pub online: bool,
    #[serde(default)]
    pub device_name: Option<String>,
}

async fn tts_status_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    Json(rt.tts_bridge.status())
}

async fn tts_register_worker_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<TtsRegisterWorkerRequest>,
) -> impl IntoResponse {
    rt.tts_bridge.register_worker(req.online, req.device_name);
    Json(rt.tts_bridge.status())
}

async fn tts_upload_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Path(request_id): Path<String>,
    body: Bytes,
) -> impl IntoResponse {
    match rt.tts_bridge.submit_upload(&request_id, body.to_vec()).await {
        Ok(path) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "request_id": request_id,
                "audio_path": path.to_string_lossy().to_string(),
                "bytes": body.len(),
            })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "error": err,
            })),
        ),
    }
}

#[derive(Deserialize)]
pub struct MobileDialogueUtteranceRequest {
    #[serde(default)]
    pub npc_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub mode: Option<String>,
}

async fn dialogue_active_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let session = rt.active_dialogue();
    let active = session.as_ref().is_some_and(|s| s.active);
    let public_channel = rt.public_channel_snapshot();
    Json(serde_json::json!({
        "active": active,
        "session": session,
        "public_channel": public_channel,
    }))
}

fn default_mobile_mode() -> String { "text".into() }

#[derive(Debug, Deserialize)]
struct MobilePublicUtteranceRequest {
    text: String,
    #[serde(default = "default_mobile_mode")]
    mode: String,
}

async fn dialogue_public_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<MobilePublicUtteranceRequest>,
) -> impl IntoResponse {
    let trimmed = req.text.trim();
    if trimmed.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "empty_utterance" })),
        )
            .into_response();
    }
    match rt.handle_public_crowd_utterance(trimmed, &req.mode).await {
        Ok((public_channel, replies)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "mode": req.mode,
                "replies_count": replies.len(),
                "public_channel": public_channel,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn build_stt_multipart_body(
    boundary: &str,
    wav_bytes: &[u8],
    model: &str,
    language_hint: Option<&str>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav_bytes.len() + 512);
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"ptt.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
    );
    out.extend_from_slice(wav_bytes);
    out.extend_from_slice(b"\r\n");

    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(b"Content-Disposition: form-data; name=\"model\"\r\n\r\n");
    out.extend_from_slice(model.as_bytes());
    out.extend_from_slice(b"\r\n");

    if let Some(lang) = language_hint
        && !lang.trim().is_empty()
    {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(b"Content-Disposition: form-data; name=\"language\"\r\n\r\n");
        out.extend_from_slice(lang.trim().as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

async fn transcribe_ptt_wav(
    wav_bytes: &[u8],
    language_hint: Option<&str>,
) -> Result<String, String> {
    let base_url = std::env::var("STT_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
    let primary_model = std::env::var("STT_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "gpt-4o-mini-transcribe".to_string());
    let api_key = std::env::var("STT_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("LIVE_LLM_API_KEY").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("OPENAI_API_KEY").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            std::env::var("LLM_API_KEY")
                .ok()
                .filter(|s| s.trim().starts_with("sk-"))
        });

    let url = format!("{}/audio/transcriptions", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let models_to_try: Vec<String> = if primary_model == "whisper-1" {
        vec![primary_model]
    } else {
        vec![primary_model, "whisper-1".to_string()]
    };

    let mut last_err = String::new();
    for model in models_to_try {
        let boundary = format!("----SkyrimAIPttBoundary{}", uuid::Uuid::new_v4().simple());
        let multipart_bytes = build_stt_multipart_body(&boundary, wav_bytes, &model, language_hint);
        let mut req = client
            .post(&url)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(multipart_bytes);
        if let Some(ref key) = api_key {
            req = req.bearer_auth(key.trim());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                let raw = resp.text().await.unwrap_or_default();
                if let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw)
                    && let Some(t) = json.get("text").and_then(|v| v.as_str())
                {
                    return Ok(t.trim().to_string());
                }
                return Ok(raw.trim().to_string());
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                last_err = format!("STT HTTP {status} ({model}): {body}");
                if status.as_u16() == 401 || status.as_u16() == 403 {
                    break;
                }
            }
            Err(e) => {
                last_err = format!("STT request failed ({model}): {e}");
                break;
            }
        }
    }
    Err(last_err)
}

/// M38-1 (journal#700, #702): Receives raw 16kHz 16-bit mono WAV from PC Push-to-Talk
/// (Hold V or DualSense Mic/Mute button), transcribes via OpenAI STT, and routes directly
/// to the active 1-on-1 NPC dialogue (or Public Crowd Channel) on `LlmLane::Live`.
#[derive(Debug, Deserialize, Default)]
struct VoiceAudioQuery {
    #[serde(default)]
    artifact_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ArtifactUtteranceRequest {
    text: String,
    #[serde(default = "default_speech_mode_str")]
    mode: String,
}

fn default_speech_mode_str() -> String {
    "speech".to_string()
}

async fn artifacts_list_handler(State(rt): State<Arc<SidecarRuntime>>) -> impl IntoResponse {
    let items = rt.list_artifacts(100);
    Json(serde_json::json!({
        "ok": true,
        "count": items.len(),
        "artifacts": items,
    }))
}

async fn artifact_utterance_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    axum::extract::Path(artifact_id): axum::extract::Path<String>,
    Json(req): Json<ArtifactUtteranceRequest>,
) -> impl IntoResponse {
    let _ = &req.mode;
    let mode = InputMode::Speech;
    match rt
        .handle_remote_artifact_utterance(&artifact_id, &req.text, mode)
        .await
    {
        Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn dialogue_voice_audio_handler(
    axum::extract::Query(query): axum::extract::Query<VoiceAudioQuery>,
    State(rt): State<Arc<SidecarRuntime>>,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    if body.len() < 44 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "error": "audio_too_short",
                "bytes": body.len(),
            })),
        )
            .into_response();
    }

    let active_session = rt.validated_active_dialogue().await;
    rt.debug_cb
        .emit(
            "voice:ptt_audio_received",
            serde_json::json!({
                "bytes": body.len(),
                "active_dialogue": active_session.is_some(),
                "npc_id": active_session.as_ref().map(|s| s.npc_id.as_str()),
            }),
        )
        .await;

    // M39-2 (journal#723, #725): Ultra-low-latency streaming voice fast path — bypasses separate
    // HTTP STT and blocking PASM Step 2, streaming PCM directly into OpenAI Realtime WS and
    // forwarding 24kHz PCM chunks live to SKSE XAudio2 as soon as the first delta arrives!
    if rt.has_streaming_voice() {
        return match rt.handle_streaming_voice_turn(&body).await {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response(),
        };
    }

    let lang_code = rt.orchestrator.language_tracker().effective().effective_code;
    let lang_hint = if lang_code.len() == 2 {
        Some(lang_code.as_str())
    } else {
        None
    };

    let transcript = match transcribe_ptt_wav(&body, lang_hint).await {
        Ok(t) => t,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({
                    "ok": false,
                    "error": err,
                })),
            )
                .into_response();
        }
    };

    if transcript.trim().is_empty() {
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "route": "empty",
                "transcript": "",
            })),
        )
            .into_response();
    }

    // M65-2 (journal#1146): If PTT was triggered via an equipped RemoteNpcLink AI Artifact
    // (e.g., Communication Staff hold-cast), route directly to the artifact's `linked_actor_id`!
    if let Some(aid) = query.artifact_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return match rt
            .handle_remote_artifact_utterance(aid, &transcript, InputMode::Speech)
            .await
        {
            Ok(payload) => (StatusCode::OK, Json(payload)).into_response(),
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response(),
        };
    }

    if let Some(sess) = active_session {
        let game_time_hours = rt.current_game_time();
        let ev = GameEvent::PlayerUtterance {
            npc_id: sess.npc_id.clone(),
            text: transcript.clone(),
            mode: InputMode::Speech,
            scene: SceneContext {
                location_id: sess.location_id.clone(),
                weather: Some("Clear".into()),
                game_time_hours,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
        };
        match rt.process_game_event(ev).await {
            Ok(cmds) => {
                let mut reply_text = String::new();
                for cmd in cmds {
                    if let domain::GameCommand::NpcSpeak { ref text, .. } = cmd {
                        reply_text = text.clone();
                    }
                    let _ = rt.push_game_command(cmd).await;
                }
                rt.debug_cb
                    .emit(
                        "voice:ptt_transcribed_and_routed",
                        serde_json::json!({
                            "route": "dialogue_1on1",
                            "npc_id": sess.npc_id,
                            "npc_name": sess.npc_name,
                            "transcript": transcript,
                            "reply_len": reply_text.len(),
                        }),
                    )
                    .await;
                return (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "ok": true,
                        "route": "dialogue_1on1",
                        "npc_id": sess.npc_id,
                        "npc_name": sess.npc_name,
                        "transcript": transcript,
                        "reply_text": reply_text,
                    })),
                )
                    .into_response();
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }

    match rt.handle_public_crowd_utterance(&transcript, "speech").await {
        Ok((public_channel, replies)) => {
            rt.debug_cb
                .emit(
                    "voice:ptt_transcribed_and_routed",
                    serde_json::json!({
                        "route": "public_crowd",
                        "transcript": transcript,
                        "replies_count": replies.len(),
                    }),
                )
                .await;
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "route": "public_crowd",
                    "transcript": transcript,
                    "replies_count": replies.len(),
                    "public_channel": public_channel,
                })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn dialogue_utterance_handler(
    State(rt): State<Arc<SidecarRuntime>>,
    Json(req): Json<MobileDialogueUtteranceRequest>,
) -> impl IntoResponse {
    let trimmed = req.text.trim().to_string();
    if trimmed.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "empty_utterance" })),
        )
            .into_response();
    }

    let current_session = rt.active_dialogue();
    let npc_id = match req
        .npc_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| current_session.as_ref().map(|s| s.npc_id.clone()))
    {
        Some(id) => id,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "ok": false,
                    "error": "no_active_dialogue_npc"
                })),
            )
                .into_response();
        }
    };

    let mode_str = req
        .mode
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "speech".to_string());
    let input_mode = if mode_str == "interact" {
        InputMode::Interact
    } else {
        InputMode::Speech
    };

    let game_time_hours = rt.current_game_time();
    let location_id = if let Some(sess) = current_session.as_ref().filter(|s| s.npc_id == npc_id) {
        sess.location_id.clone()
    } else if let Ok(Some(head)) = rt.kg.head().await {
        rt.kg
            .get_npc(&head, &npc_id)
            .await
            .ok()
            .flatten()
            .map(|n| n.current_location)
            .unwrap_or_else(|| "whiterun".into())
    } else {
        "whiterun".into()
    };

    let ev = GameEvent::PlayerUtterance {
        npc_id: npc_id.clone(),
        text: trimmed.clone(),
        mode: input_mode,
        scene: SceneContext {
            location_id,
            weather: Some("Clear".into()),
            game_time_hours,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec![],
            nearby_items: vec![],
        },
    };

    match rt.process_game_event(ev).await {
        Ok(cmds) => {
            let mut reply_text = String::new();
            let mut audio_path: Option<String> = None;
            let mut pushed_commands = 0usize;
            for cmd in cmds {
                if let domain::GameCommand::NpcSpeak {
                    text: ref t,
                    audio_path: ref ap,
                    ..
                } = cmd
                {
                    reply_text = t.clone();
                    audio_path = ap.clone();
                }
                let _ = rt.push_game_command(cmd).await;
                pushed_commands += 1;
            }

            let session = rt.active_dialogue();
            let npc_name = session
                .as_ref()
                .map(|s| s.npc_name.clone())
                .unwrap_or_else(|| npc_id.clone());
            let messages_count = session.as_ref().map(|s| s.messages.len()).unwrap_or(0);

            rt.debug_cb
                .emit(
                    "dialogue:mobile_utterance_routed",
                    serde_json::json!({
                        "npc_id": npc_id,
                        "npc_name": npc_name,
                        "mode": mode_str,
                        "text": trimmed,
                        "reply_text": reply_text,
                        "audio_path": audio_path,
                        "pushed_commands": pushed_commands,
                        "messages_count": messages_count,
                    }),
                )
                .await;

            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "npc_id": npc_id,
                    "npc_name": npc_name,
                    "mode": mode_str,
                    "reply_text": reply_text,
                    "audio_path": audio_path,
                    "session": session,
                })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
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

    #[tokio::test]
    async fn m24_3_cadence_presets_cascading_director_cycle_and_sse_dedup() {
        let wp = Arc::new(load_world_pack());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(EnvHttpDebugCallback::from_env());
        let orch = Arc::new(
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
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, debug_cb));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = dashboard_router(rt.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();

        // 1. Switch to Normal preset (15s world tick, 300s / 5-min courier cooldown).
        let normal: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/cadence"))
            .json(&serde_json::json!({ "preset": "normal" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(normal["preset"], "normal");
        assert_eq!(normal["world_tick_interval_secs"], 15);
        assert_eq!(normal["courier_cooldown_secs"], 300);

        // 2. Trigger one stateful WorldSim tick -> must emit ONE canonical journal entry (no duplicate!)
        //    and fire `world_sim:state_transition`.
        let tick_resp = client
            .post(format!("http://{addr}/api/world-sim/tick"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(tick_resp.status(), StatusCode::OK);
        let journal_entries: Vec<serde_json::Value> = client
            .get(format!("http://{addr}/api/journal"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let world_entries: Vec<&serde_json::Value> = journal_entries
            .iter()
            .filter(|e| {
                e["kind"] == "world_sim"
                    || e["kind"] == "overlay_world"
                    || (e["kind"] == "overlay_event" && e["payload"]["category"] == "world")
            })
            .collect();
        assert_eq!(
            world_entries.len(),
            1,
            "Expected exactly ONE canonical WorldSim SSE/journal entry per tick, got: {world_entries:?}"
        );

        // 3. First POST /api/director/cycle -> produces root consequence (sends 1st courier immediately).
        let c1: serde_json::Value = client
            .post(format!("http://{addr}/api/director/cycle"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(c1["ok"], true);
        let parent_id = c1["consequence"]["consequence_id"]
            .as_str()
            .expect("c1 consequence_id")
            .to_string();
        let parent_depth = c1["consequence"]["cascade_depth"].as_u64().unwrap_or(0);

        // 4. Second POST /api/director/cycle -> cascades into child consequence (depth = parent_depth + 1, linked to parent)
        //    AND defers the 2nd courier under the 300s Normal cooldown (`courier:cooldown_deferred`)!
        let c2: serde_json::Value = client
            .post(format!("http://{addr}/api/director/cycle"))
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(c2["ok"], true);
        assert_eq!(c2["consequence"]["parent_consequence_id"], parent_id);
        let c2_depth = c2["consequence"]["cascade_depth"].as_u64().unwrap_or(0);
        assert_eq!(c2_depth, parent_depth + 1);

        let cadence_after: serde_json::Value = client
            .get(format!("http://{addr}/api/sim/cadence"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            cadence_after["pending_courier_count"].as_u64().unwrap_or(0) >= 1,
            "Expected 2nd courier to be queued under 300s Normal cooldown, got: {cadence_after}"
        );

        // 5. Autonomous timeout resolution when game time passes deadline -> fires `director:ignored_resolved`.
        let resolved = rt
            .consequence_director
            .run_cascade_cycle(100.0, false)
            .await
            .unwrap()
            .expect("expected ignored consequence autonomous resolution");
        assert_eq!(resolved.cascade_depth as u64, c2_depth + 1);

        // 6. Switch back to Extreme preset (5s world tick, 40s courier cooldown).
        let extreme: serde_json::Value = client
            .post(format!("http://{addr}/api/sim/cadence"))
            .json(&serde_json::json!({ "preset": "extreme" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(extreme["preset"], "extreme");
        assert_eq!(extreme["world_tick_interval_secs"], 5);
        assert_eq!(extreme["courier_cooldown_secs"], 40);
    }

    #[tokio::test]
    async fn m25_1_dual_role_llm_routes_npc_and_director_independently_and_reports_status() {
        use adapter_llm::OllamaClient;
        use adapter_transport_ws::{EnvHttpDebugCallback, LlmEndpointInfo};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. Mock Ollama server for `llm:ollama_health_checked`
        let ol_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ol_addr = ol_listener.local_addr().unwrap();
        let ol_srv = tokio::spawn(async move {
            let (mut sock, _) = ol_listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"models":[{"name":"qwen2.5:7b","size":4683087332}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(EnvHttpDebugCallback::from_env());
        let oc = OllamaClient::new(format!("http://{ol_addr}"));
        assert!(oc.health_check(Some(debug_cb.as_ref())).await);
        ol_srv.await.unwrap();

        // 2. Two independent HTTP mock servers wired via real OpenAiCompatibleLlm: one for NPC, one for Director
        let npc_hits = Arc::new(AtomicUsize::new(0));
        let dir_hits = Arc::new(AtomicUsize::new(0));
        let npc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let npc_addr = npc_listener.local_addr().unwrap();
        let npc_hits_srv = npc_hits.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = npc_listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await;
                npc_hits_srv.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"choices":[{"message":{"content":"Привет из Ollama NPC!"}}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let dir_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dir_addr = dir_listener.local_addr().unwrap();
        let dir_hits_srv = dir_hits.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = dir_listener.accept().await {
                let mut buf = vec![0u8; 16384];
                let _ = sock.read(&mut buf).await;
                dir_hits_srv.fetch_add(1, Ordering::SeqCst);
                let draft = r#"{"aftermath_summary":"Local Ollama Director aftermath.","local_actor_memory":"Heard the tremor.","contract_sender":"Eorlund","contract_title":"Skyforge Note","contract_body":"James, meet me at the Skyforge.","reward_currency":400,"custom_item_name":null,"custom_item_lore":null,"base_archetype_id":"0x0009F25D","power_multiplier":1.5,"agent_reaction_prompt":"Ask about the forge.","authored_quest":null,"skip_sequel_reason":null}"#;
                let body = serde_json::json!({
                    "choices": [{ "message": { "content": draft } }]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let npc_llm: Arc<dyn domain::LLMPort> = Arc::new(adapter_llm::OpenAiCompatibleLlm::ollama(
            format!("http://{npc_addr}"),
            "qwen2.5:7b",
        ));
        let dir_llm: Arc<dyn domain::LLMPort> = Arc::new(adapter_llm::OpenAiCompatibleLlm::ollama(
            format!("http://{dir_addr}"),
            "qwen2.5:14b",
        ));

        let wp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../worlds/skyrim/world_pack.json");
        let wp: WorldPack =
            serde_json::from_str(&std::fs::read_to_string(wp_path).unwrap()).unwrap();
        let wp = Arc::new(wp);
        let kg = Arc::new(SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let orch = Arc::new(
            AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(GraphDistancePropagator),
                npc_llm,
                Arc::new(ProfileStubTtsAdapter),
                Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone())),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new_with_audit_and_director_llm(
            wp,
            kg,
            orch,
            debug_cb,
            Arc::new(domain::NoopSessionAuditPort),
            Some(dir_llm),
        ));
        rt.set_llm_info(
            LlmEndpointInfo {
                provider: "ollama".into(),
                model: "qwen2.5:7b".into(),
                base_url: Some(format!("http://{npc_addr}/v1")),
            },
            LlmEndpointInfo {
                provider: "ollama".into(),
                model: "qwen2.5:14b".into(),
                base_url: Some(format!("http://{dir_addr}/v1")),
            },
        )
        .await;

        // 3. Trigger Director cycle -> hits dir_llm (NOT npc_llm!)
        let _ = rt.run_orchestrator_cycle().await.unwrap();
        assert!(dir_hits.load(Ordering::SeqCst) >= 1, "Director must use its dedicated LLM");
        assert_eq!(npc_hits.load(Ordering::SeqCst), 0, "NPC LLM must not be called by Director");

        // 4. Verify /api/dev/status reports both active endpoints
        let app = dashboard_router(rt);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let status: serde_json::Value = reqwest::Client::new()
            .get(format!("http://{addr}/api/dev/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status["npc_llm"]["provider"], "ollama");
        assert_eq!(status["npc_llm"]["model"], "qwen2.5:7b");
        assert_eq!(status["director_llm"]["provider"], "ollama");
        assert_eq!(status["director_llm"]["model"], "qwen2.5:14b");
    }

    #[tokio::test]
    async fn m28_1_android_tts_upload_bridge_and_fallback_e2e() {
        use adapter_tts::{AndroidTtsBridge, CompositeTtsAdapter};
        use adapter_transport_ws::EnvHttpDebugCallback;
        use domain::{DebugCallbackPort, TTSPort};

        let wp_raw = include_str!("../../../../worlds/skyrim/world_pack.json");
        let wp: Arc<domain::WorldPack> = Arc::new(serde_json::from_str(wp_raw).unwrap());
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn domain::KnowledgeGraphPort> =
            Arc::new(adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let out_dir = std::env::temp_dir().join(format!("skyrim_m28_1_http_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(AndroidTtsBridge::new(out_dir.clone(), debug_cb.clone()));
        let composite = Arc::new(CompositeTtsAdapter::from_bridge(
            bridge.clone(),
            debug_cb.clone(),
        ));

        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                composite.clone(),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(
            SidecarRuntime::new_with_audit_and_director_llm(
                wp.clone(),
                kg,
                orch,
                debug_cb,
                Arc::new(domain::NoopSessionAuditPort),
                None,
            )
            .with_tts_bridge(bridge.clone()),
        );

        let app = dashboard_router(rt);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // 1. Register Android Companion TTS worker online
        let reg: serde_json::Value = client
            .post(format!("http://{addr}/api/tts/register_worker"))
            .json(&serde_json::json!({
                "online": true,
                "device_name": "Samsung S26 Ultra"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reg["worker_online"], true);
        assert_eq!(reg["device_name"], "Samsung S26 Ultra");

        // 2. Spawn mock Android client that receives job and POSTs real RIFF/WAVE bytes to /api/tts/upload/{id}
        let mut rx = bridge.subscribe_jobs();
        let upload_url_base = format!("http://{addr}/api/tts/upload");
        let mock_android = tokio::spawn(async move {
            let job = rx.recv().await.expect("expected TtsSynthesisJob");
            let mut wav = Vec::with_capacity(44 + 22050);
            let data_len: u32 = 22050;
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_len).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&22050u32.to_le_bytes());
            wav.extend_from_slice(&44100u32.to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&16u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_len.to_le_bytes());
            wav.resize(44 + data_len as usize, 0u8);

            let resp = reqwest::Client::new()
                .post(format!("{upload_url_base}/{}", job.request_id))
                .body(wav)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
        });

        let npc = wp.npcs.first().unwrap();
        let profile = composite.resolve_voice_profile(npc);
        let res = composite
            .synthesize("Добро пожаловать в Скайрим!", &profile)
            .await
            .unwrap();
        mock_android.await.unwrap();
        let path_str = res.audio_path.expect("expected Android uploaded WAV path");
        assert!(path_str.contains("android_tts_"));
        assert_eq!(res.duration_ms, 500);

        // 3. Mark worker offline -> falls back to LocalProcessTtsAdapter (Windows SAPI5)
        let _ = client
            .post(format!("http://{addr}/api/tts/register_worker"))
            .json(&serde_json::json!({ "online": false }))
            .send()
            .await
            .unwrap();
        let local_res = composite
            .synthesize("Hail, companion.", &profile)
            .await
            .unwrap();
        let local_path = local_res.audio_path.expect("expected local SAPI5 WAV path");
        assert!(local_path.contains("local_"));

        let _ = tokio::fs::remove_dir_all(&out_dir).await;
    }

    #[tokio::test]
    async fn m28_2_active_dialogue_and_mobile_utterance_e2e() {
        use adapter_tts::{AndroidTtsBridge, CompositeTtsAdapter};
        use adapter_transport_ws::EnvHttpDebugCallback;
        use domain::{DebugCallbackPort, GameCommand};

        let wp_raw = include_str!("../../../../worlds/skyrim/world_pack.json");
        let wp: Arc<domain::WorldPack> = Arc::new(serde_json::from_str(wp_raw).unwrap());
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn domain::KnowledgeGraphPort> =
            Arc::new(adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let out_dir = std::env::temp_dir().join(format!("skyrim_m28_2_{}", Uuid::new_v4().simple()));
        let bridge = Arc::new(AndroidTtsBridge::new(out_dir.clone(), debug_cb.clone()));
        let composite = Arc::new(CompositeTtsAdapter::from_bridge(
            bridge.clone(),
            debug_cb.clone(),
        ));

        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                composite,
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(
            SidecarRuntime::new_with_audit_and_director_llm(
                wp.clone(),
                kg,
                orch,
                debug_cb,
                Arc::new(domain::NoopSessionAuditPort),
                None,
            )
            .with_tts_bridge(bridge),
        );

        let mut cmd_rx = rt.subscribe_outbound_commands();
        let npc = wp.npcs.first().unwrap();

        let app = dashboard_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // 1. Simulate pressing E in Skyrim -> GameEvent::DialogueStarted
        rt.process_game_event(GameEvent::DialogueStarted {
            npc_id: npc.id.clone(),
            npc_name: npc.name.clone(),
            scene: SceneContext {
                location_id: npc.current_location.clone(),
                weather: Some("Clear".into()),
                game_time_hours: 12.5,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
        })
        .await
        .unwrap();

        let client = reqwest::Client::new();
        let active_resp: serde_json::Value = client
            .get(format!("http://{addr}/api/dialogue/active"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(active_resp["active"], true);
        assert_eq!(active_resp["session"]["npc_id"], npc.id);
        assert_eq!(active_resp["session"]["npc_name"], npc.name);

        // 2. Mobile Companion POSTs utterance -> invokes LLM + TTSPort + pushes GameCommand::NpcSpeak
        let utt_resp: serde_json::Value = client
            .post(format!("http://{addr}/api/dialogue/utterance"))
            .json(&serde_json::json!({
                "text": "Any news from the hold?",
                "mode": "speech"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(utt_resp["ok"], true);
        assert!(!utt_resp["reply_text"].as_str().unwrap_or("").is_empty());
        assert!(
            utt_resp["audio_path"].as_str().is_some(),
            "expected synthesized WAV audio_path on mobile utterance response"
        );
        let msgs = utt_resp["session"]["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["sender"], "player");
        assert_eq!(msgs[0]["text"], "Any news from the hold?");
        assert_eq!(msgs[1]["sender"], "npc");

        // 3. Verify GameCommand::NpcSpeak with audio_path was pushed to Skyrim WS channel
        let mut saw_npc_speak = false;
        while let Ok(env) = cmd_rx.try_recv() {
            if let GameCommand::NpcSpeak { audio_path, .. } = env.body {
                assert!(audio_path.is_some());
                saw_npc_speak = true;
            }
        }
        assert!(saw_npc_speak, "expected GameCommand::NpcSpeak pushed to Skyrim WS");

        // 4. Close dialogue -> active=false, transcript preserved
        rt.process_game_event(GameEvent::DialogueEnded {
            npc_id: Some(npc.id.clone()),
            game_time_hours: 12.6,
        })
        .await
        .unwrap();
        let closed_resp: serde_json::Value = client
            .get(format!("http://{addr}/api/dialogue/active"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(closed_resp["active"], false);
        assert_eq!(closed_resp["session"]["messages"].as_array().unwrap().len(), 2);

        let _ = tokio::fs::remove_dir_all(&out_dir).await;
    }

    #[tokio::test]
    async fn m29_1_branching_npc_spawn_and_choice_step_e2e() {
        use adapter_transport_ws::EnvHttpDebugCallback;
        use domain::DebugCallbackPort;

        let wp = Arc::new(load_world_pack());
        let kg: Arc<dyn domain::KnowledgeGraphPort> =
            Arc::new(SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, debug_cb));
        let mut cmd_rx = rt.subscribe_outbound_commands();

        let app = dashboard_router(Arc::clone(&rt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // 1. Spawn a road NPC out-of-sight with a 3-level branching dialogue tree & KG knowledge
        let spawn_resp: serde_json::Value = client
            .post(format!("http://{addr}/api/director/spawn-branching-npc"))
            .json(&serde_json::json!({
                "npc_name": "Torvald the Pilgrim",
                "archetype_id": "nord_traveler",
                "role_label": "pilgrim",
                "location_id": "whiterun",
                "rumor_headline": "Bandits raided the northern watchtower near Whiterun.",
                "kg_knowledge_ids": ["evt_watchtower_raid_01"],
                "quest_hook_id": "quest_watchtower_revenge",
                "out_of_sight_distance_m": 34.0
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(spawn_resp["ok"], true);
        let tree_id = spawn_resp["npc"]["tree_id"].as_str().unwrap().to_string();
        assert_eq!(
            spawn_resp["npc"]["dialogue_tree"]["nodes"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(spawn_resp["npc"]["out_of_sight_distance_m"], 34.0);

        // Verify GameCommand::SpawnBranchingNpc pushed to Skyrim WS
        let env = cmd_rx.try_recv().expect("expected SpawnBranchingNpc command");
        assert!(matches!(
            env.body,
            domain::GameCommand::SpawnBranchingNpc {
                ref npc_name,
                out_of_sight_distance_m,
                ..
            } if npc_name == "Torvald the Pilgrim" && (out_of_sight_distance_m - 34.0).abs() < 0.01
        ));

        // 2. Step through root -> details -> hook
        let step1: serde_json::Value = client
            .post(format!("http://{addr}/api/dialogue/branching/select"))
            .json(&serde_json::json!({
                "tree_id": tree_id,
                "node_id": "root",
                "choice_id": "ask_details"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(step1["ok"], true);
        assert_eq!(step1["result"]["next_node_id"], "details");
        assert_eq!(step1["result"]["finished"], false);

        let step2: serde_json::Value = client
            .post(format!("http://{addr}/api/dialogue/branching/select"))
            .json(&serde_json::json!({
                "tree_id": tree_id,
                "node_id": "details",
                "choice_id": "offer_help"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(step2["ok"], true);
        assert_eq!(step2["result"]["next_node_id"], "hook");
        assert_eq!(step2["result"]["quest_hook_id"], "quest_watchtower_revenge");
    }

    #[tokio::test]
    async fn m29_2_universal_mortality_toggle_and_essential_death_e2e() {
        use adapter_transport_ws::EnvHttpDebugCallback;
        use domain::DebugCallbackPort;

        let wp = Arc::new(load_world_pack());
        let kg: Arc<dyn domain::KnowledgeGraphPort> =
            Arc::new(SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp.clone(), kg, orch, debug_cb));
        let mut cmd_rx = rt.subscribe_outbound_commands();

        let app = dashboard_router(Arc::clone(&rt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // 1. Toggle Universal NPC Mortality ON via HTTP API
        let toggle_resp: serde_json::Value = client
            .post(format!("http://{addr}/api/settings/mortality"))
            .json(&serde_json::json!({ "enabled": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(toggle_resp["ok"], true);
        assert_eq!(toggle_resp["universal_mortality"], true);
        assert_eq!(toggle_resp["pushed_to_game"], true);

        let env = cmd_rx
            .try_recv()
            .expect("expected SetUniversalMortality command");
        assert!(matches!(
            env.body,
            domain::GameCommand::SetUniversalMortality { enabled: true, .. }
        ));

        // 2. Kill Jarl Balgruuf the Greater -> triggers SeveredProphecy + ConsequenceDirector + Decisions
        let jarl = wp
            .npcs
            .iter()
            .find(|n| n.name.contains("Balgruuf"))
            .expect("Jarl Balgruuf in world_pack");
        rt.process_game_event(GameEvent::ActorDeath {
            killer_id: "player".into(),
            victim_id: jarl.id.clone(),
            victim_name: jarl.name.clone(),
            location_id: "whiterun".into(),
            game_time_hours: 15.0,
            witnesses: vec![],
        })
        .await
        .unwrap();

        let mut saw_prophecy_toast = false;
        while let Ok(ev) = cmd_rx.try_recv() {
            if let domain::GameCommand::ShowNotification { text } = ev.body {
                if text.contains("thread of prophecy is severed") {
                    saw_prophecy_toast = true;
                }
            }
        }
        assert!(
            saw_prophecy_toast,
            "expected Morrowind-style severed prophecy notification after killing essential leader"
        );
    }

    #[tokio::test]
    async fn m29_3_skyrim_map_backdrop_and_overlay_api_e2e() {
        use adapter_transport_ws::EnvHttpDebugCallback;
        use domain::DebugCallbackPort;

        let wp = Arc::new(load_world_pack());
        let kg: Arc<dyn domain::KnowledgeGraphPort> =
            Arc::new(SqliteKnowledgeGraph::in_memory().unwrap());
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, debug_cb));

        let app = dashboard_router(Arc::clone(&rt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // 1. Verify /static/skyrim-map.svg returns 200 OK with valid SVG markup
        let svg_resp = client
            .get(format!("http://{addr}/static/skyrim-map.svg"))
            .send()
            .await
            .unwrap();
        assert_eq!(svg_resp.status(), reqwest::StatusCode::OK);
        let svg_text = svg_resp.text().await.unwrap();
        assert!(svg_text.contains("<svg") && svg_text.contains("WHITERUN HOLD") && svg_text.contains("SOLSTHEIM"));

        // 2. Verify /api/map/overlay returns 32 settlements + roads and emits dashboard:map_overlay_ready
        let overlay: serde_json::Value = client
            .get(format!("http://{addr}/api/map/overlay"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(overlay["ok"], true);
        assert_eq!(overlay["backdrop_asset"], "/static/skyrim-map.svg");
        assert!(overlay["settlements_count"].as_u64().unwrap() >= 32);
        assert!(overlay["roads_count"].as_u64().unwrap() > 0);
        assert!(overlay["svg_bytes"].as_u64().unwrap() > 1000);
    }

    #[tokio::test]
    async fn m31_2_live_kg_activity_api_and_sse_e2e() {
        use adapter_transport_ws::{EnvHttpDebugCallback, KgActivityBus};
        use domain::DebugCallbackPort;

        let wp = Arc::new(load_world_pack());
        let raw_kg: Arc<dyn domain::KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let bus = Arc::new(KgActivityBus::new());
        let debug_cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn domain::KnowledgeGraphPort> = Arc::new(
            domain::ObservingKnowledgeGraph::new(raw_kg, bus.clone())
                .with_debug_callback(debug_cb.clone()),
        );
        let root = kg.init_from_world_pack(&wp, 10.0).await.unwrap();

        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter::default()),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(
            SidecarRuntime::new(wp, kg.clone(), orch, debug_cb).with_kg_activity_bus(bus),
        );

        let app = dashboard_router(Arc::clone(&rt));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // Open SSE stream before triggering KG Create/Write/Read
        let mut sse_resp = client
            .get(format!("http://{addr}/api/events/stream"))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);

        // Trigger Create + Write + Read via ObservingKnowledgeGraph
        let c1 = kg
            .append_commit(
                &root,
                12.0,
                "M31-2 SSE WorldEvent + Rumor".into(),
                None,
                vec![
                    domain::GraphDelta::RecordWorldEvent(domain::WorldEvent {
                        id: "ev_m31_2_raid".into(),
                        event_kind: "bandit_raid".into(),
                        actor_id: "player".into(),
                        location_id: "whiterun".into(),
                        game_time: 12.0,
                        summary: "Bandits raided Whiterun outskirts".into(),
                        significance: 0.9,
                        witnesses: vec!["0x0001A677".into()],
                        involved_factions: vec![],
                        propagation_radius: domain::PropagationRadius::Unbounded,
                        perception_channel: domain::PerceptionChannel::Sight,
                        perception_radius_meters: 40.0,
                        reputation_delta: -15.0,
                    }),
                    domain::GraphDelta::GrantAcl(domain::AclGrant {
                        node_id: "ev_m31_2_raid".into(),
                        scope: domain::AclScope::Location("riverwood".into()),
                        known_since_game_time: 13.0,
                        certainty: 0.88,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::RumorViaRoad {
                            hops: 1,
                            origin_location: "whiterun".into(),
                            from_location: None,
                        }),
                    }),
                ],
            )
            .await
            .unwrap();
        let _ = kg
            .query_for_npc(&c1, &"0x0002BF9E".into(), 14.0)
            .await
            .unwrap();

        // Read SSE chunks until we observe all 3 ops (`create`, `write`, `read`)
        let mut buf = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if buf.contains("\"op\":\"create\"")
                && buf.contains("\"op\":\"write\"")
                && buf.contains("\"op\":\"read\"")
            {
                break;
            }
            if let Ok(Ok(Some(chunk))) =
                tokio::time::timeout(std::time::Duration::from_millis(500), sse_resp.chunk()).await
            {
                buf.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
        assert!(
            buf.contains("event: kg_activity"),
            "expected SSE event: kg_activity frame, got: {buf}"
        );
        assert!(buf.contains("\"op\":\"create\""), "missing create in SSE: {buf}");
        assert!(buf.contains("\"op\":\"write\""), "missing write in SSE: {buf}");
        assert!(buf.contains("\"op\":\"read\""), "missing read in SSE: {buf}");

        // Verify GET /api/graph/activity returns all 3 events
        let act_json: serde_json::Value = client
            .get(format!("http://{addr}/api/graph/activity"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(act_json["ok"], true);
        assert_eq!(act_json["count"], 3);
    }

    #[tokio::test]
    async fn m35_3_public_crowd_channel_broadcasts_to_nearby_npcs_and_streams_replies() {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn domain::DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::DailyHopPropagator),
                Arc::new(MockLlmAdapter),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                mcp,
            )
            .with_debug_callback(cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));
        let mut cmd_rx = rt.subscribe_outbound_commands();

        // Feed nearby living NPCs in Whiterun into LivePerceptionStore (no 1-on-1 dialogue open).
        rt.process_game_event(domain::GameEvent::PerceptionSnapshot {
            game_time_hours: 14.0,
            location_id: "whiterun".into(),
            is_interior: false,
            observations: vec![
                domain::NpcLiveAwareness {
                    npc_id: "0x00013BA1".into(),
                    base_form_id: Some("0x00013BA1".into()),
                    voice_type: None,
                    npc_name: "Belethor".into(),
                    location_id: "whiterun".into(),
                    is_interior: false,
                    can_see_player: true,
                    can_hear_player: true,
                    detection_level: 80,
                    distance_to_player_meters: 4.5,
                world_pos_meters: None,
                    player_is_sneaking: false,
                    player_weapon_drawn: false,
                    player_in_combat: false,
                    npc_in_combat: false,
                    npc_weapon_drawn: false,
                    npc_health_pct: 1.0,
                    npc_activity: None,
                    seen_entities: vec![],
                    heard_signals: vec![],
                    nearby_living_npcs: vec![],
                    nearby_dead_npcs: vec![],
                    nearby_items: vec![],
                    updated_game_time: 14.0,
                    updated_wall_ms: 0,
                },
                domain::NpcLiveAwareness {
                    npc_id: "0x00013BAB".into(),
                    base_form_id: Some("0x00013BAB".into()),
                    voice_type: None,
                    npc_name: "Ysolda".into(),
                    location_id: "whiterun".into(),
                    is_interior: false,
                    can_see_player: true,
                    can_hear_player: true,
                    detection_level: 70,
                    distance_to_player_meters: 7.0,
                world_pos_meters: None,
                    player_is_sneaking: false,
                    player_weapon_drawn: false,
                    player_in_combat: false,
                    npc_in_combat: false,
                    npc_weapon_drawn: false,
                    npc_health_pct: 1.0,
                    npc_activity: None,
                    seen_entities: vec![],
                    heard_signals: vec![],
                    nearby_living_npcs: vec![],
                    nearby_dead_npcs: vec![],
                    nearby_items: vec![],
                    updated_game_time: 14.0,
                    updated_wall_ms: 0,
                },
            ],
        })
        .await
        .unwrap();

        let app = dashboard_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://{addr}/api/dialogue/public"))
            .json(&serde_json::json!({
                "text": "Эй, народ! Кто-нибудь слышал новости про дракона?",
                "mode": "speech",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        let json: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(json["ok"], true);
        assert!(json["replies_count"].as_u64().unwrap() >= 1);
        let msgs = json["public_channel"]["messages"].as_array().unwrap();
        assert!(msgs.len() >= 2, "expected player shout + >=1 NPC reply in public_channel");

        // Verify NpcSpeakAmbient command pushed for 3D serialized playback!
        let mut ambient_count = 0usize;
        while let Ok(env) = cmd_rx.try_recv() {
            if matches!(env.body, domain::GameCommand::NpcSpeakAmbient { spatial_3d: true, .. }) {
                ambient_count += 1;
            }
        }
        assert!(ambient_count >= 1, "expected at least 1 NpcSpeakAmbient command");
    }

    #[tokio::test]
    async fn m37_3_dual_speed_status_and_public_crowd_live_lane_e2e() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let live_hits = Arc::new(AtomicUsize::new(0));
        let bg_hits = Arc::new(AtomicUsize::new(0));

        let live_hits_srv = Arc::clone(&live_hits);
        let live_app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let c = Arc::clone(&live_hits_srv);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "choices": [{ "message": { "role": "assistant", "content": "I heard you loud and clear in the square!" } }]
                    }))
                }
            }),
        );
        let live_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = live_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(live_listener, live_app).await.unwrap() });

        let bg_hits_srv = Arc::clone(&bg_hits);
        let bg_app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let c = Arc::clone(&bg_hits_srv);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "choices": [{ "message": { "role": "assistant", "content": "{\"stance\":\"Noted the commotion in Whiterun.\",\"sentiment\":\"mixed\",\"spoken_thought\":null}" } }]
                    }))
                }
            }),
        );
        let bg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bg_addr = bg_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(bg_listener, bg_app).await.unwrap() });

        let wp = Arc::new(load_world_pack());
        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(adapter_transport_ws::EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn domain::KnowledgeGraphPort> = Arc::new(
            adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let live_llm = Arc::new(adapter_llm::OpenAiCompatibleLlm::new(
            format!("http://{live_addr}/v1"),
            "gpt-realtime-mini",
            None,
        ));
        let bg_llm = Arc::new(adapter_llm::OpenAiCompatibleLlm::new(
            format!("http://{bg_addr}/v1"),
            "gemma4:e2b",
            None,
        ));
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                bg_llm,
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_live_llm(live_llm)
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, debug_cb));
        rt.set_llm_info(
            adapter_transport_ws::LlmEndpointInfo {
                provider: "ollama".into(),
                model: "gemma4:e2b".into(),
                base_url: Some(format!("http://{bg_addr}/v1")),
            },
            adapter_transport_ws::LlmEndpointInfo {
                provider: "ollama".into(),
                model: "gemma4:e2b".into(),
                base_url: Some(format!("http://{bg_addr}/v1")),
            },
        )
        .await;
        rt.set_live_llm_info(adapter_transport_ws::LlmEndpointInfo {
            provider: "openai-realtime".into(),
            model: "gpt-realtime-mini".into(),
            base_url: Some("wss://api.openai.com/v1/realtime".into()),
        })
        .await;

        rt.process_game_event(domain::GameEvent::PerceptionSnapshot {
            game_time_hours: 14.0,
            location_id: "whiterun".into(),
            is_interior: false,
            observations: vec![domain::NpcLiveAwareness {
                npc_id: "0x00013BA1".into(),
                base_form_id: Some("0x00013BA1".into()),
                voice_type: None,
                npc_name: "Belethor".into(),
                location_id: "whiterun".into(),
                is_interior: false,
                can_see_player: true,
                can_hear_player: true,
                detection_level: 80,
                distance_to_player_meters: 4.5,
                world_pos_meters: None,
                player_is_sneaking: false,
                player_weapon_drawn: false,
                player_in_combat: false,
                npc_in_combat: false,
                npc_weapon_drawn: false,
                npc_health_pct: 1.0,
                npc_activity: None,
                seen_entities: vec![],
                heard_signals: vec![],
                nearby_living_npcs: vec![],
                nearby_dead_npcs: vec![],
                nearby_items: vec![],
                updated_game_time: 14.0,
                updated_wall_ms: 0,
            }],
        })
        .await
        .unwrap();

        let app = dashboard_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();

        // 1. Verify /api/llm/status reports both lanes cleanly.
        let status: serde_json::Value = client
            .get(format!("http://{addr}/api/llm/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(status["live_llm"]["provider"], "openai-realtime");
        assert_eq!(status["live_llm"]["model"], "gpt-realtime-mini");
        assert_eq!(status["npc_llm"]["model"], "gemma4:e2b");

        // 2. Public street crowd utterance MUST route through live_llm (NOT background_llm).
        let resp = client
            .post(format!("http://{addr}/api/dialogue/public"))
            .json(&serde_json::json!({
                "text": "Any news from the Whiterun market?",
                "mode": "speech",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert!(live_hits.load(Ordering::SeqCst) >= 1, "public crowd shout must hit live_llm");
        assert_eq!(bg_hits.load(Ordering::SeqCst), 0, "public crowd shout must NOT hit background_llm");
    }

    #[tokio::test]
    async fn m38_1_voice_audio_ptt_endpoint_transcribes_and_routes_to_npc_and_crowd() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let stt_hits = Arc::new(AtomicUsize::new(0));
        let stt_hits_srv = Arc::clone(&stt_hits);
        let stt_app = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |body: axum::body::Bytes| {
                let c = Arc::clone(&stt_hits_srv);
                async move {
                    let idx = c.fetch_add(1, Ordering::SeqCst);
                    let raw = String::from_utf8_lossy(&body);
                    assert!(raw.contains("ptt.wav"), "multipart must include ptt.wav");
                    let text = if idx == 0 {
                        "Привет, Амрен! Как дела в Вайтране?"
                    } else {
                        "Эй, стражники, всё спокойно на рынке?"
                    };
                    Json(serde_json::json!({ "text": text }))
                }
            }),
        );
        let stt_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stt_addr = stt_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(stt_listener, stt_app).await.unwrap() });

        unsafe {
            std::env::set_var("STT_BASE_URL", format!("http://{stt_addr}/v1"));
            std::env::set_var("STT_MODEL", "gpt-4o-mini-transcribe");
            std::env::set_var("STT_API_KEY", "sk-test-stt");
        }

        let live_hits = Arc::new(AtomicUsize::new(0));
        let live_hits_srv = Arc::clone(&live_hits);
        let live_app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let c = Arc::clone(&live_hits_srv);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({
                        "choices": [{ "message": { "role": "assistant", "content": "Всё тихо, путник!" } }]
                    }))
                }
            }),
        );
        let live_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = live_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(live_listener, live_app).await.unwrap() });

        let wp = Arc::new(load_world_pack());
        let debug_cb: Arc<dyn domain::DebugCallbackPort> =
            Arc::new(adapter_transport_ws::EnvHttpDebugCallback::from_env());
        let kg: Arc<dyn domain::KnowledgeGraphPort> = Arc::new(
            adapter_kg_sqlite::SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let live_llm = Arc::new(adapter_llm::OpenAiCompatibleLlm::new(
            format!("http://{live_addr}/v1"),
            "gpt-realtime-mini",
            None,
        ));
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_live_llm(live_llm)
            .with_debug_callback(debug_cb.clone()),
        );
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, debug_cb));

        let app = dashboard_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();

        let mut fake_wav = vec![0u8; 204];
        fake_wav[0..4].copy_from_slice(b"RIFF");
        fake_wav[8..12].copy_from_slice(b"WAVE");

        rt.open_active_dialogue("0x00013BA1".into(), "Belethor".into(), "whiterun".into(), 12.0)
            .await;
        let r1: serde_json::Value = client
            .post(format!("http://{addr}/api/dialogue/voice_audio"))
            .header("Content-Type", "audio/wav")
            .body(fake_wav.clone())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["route"], "dialogue_1on1");
        assert_eq!(r1["npc_id"], "0x00013BA1");
        assert!(r1["transcript"].as_str().unwrap().contains("Амрен"));
        assert_eq!(r1["reply_text"], "Всё тихо, путник!");

        rt.close_active_dialogue(Some("0x00013BA1"), 12.1);
        rt.process_game_event(domain::GameEvent::PerceptionSnapshot {
            game_time_hours: 12.2,
            location_id: "whiterun".into(),
            is_interior: false,
            observations: vec![domain::NpcLiveAwareness {
                npc_id: "0x00013BA1".into(),
                base_form_id: Some("0x00013BA1".into()),
                voice_type: None,
                npc_name: "Belethor".into(),
                location_id: "whiterun".into(),
                is_interior: false,
                can_see_player: true,
                can_hear_player: true,
                detection_level: 80,
                distance_to_player_meters: 4.0,
                world_pos_meters: None,
                player_is_sneaking: false,
                player_weapon_drawn: false,
                player_in_combat: false,
                npc_in_combat: false,
                npc_weapon_drawn: false,
                npc_health_pct: 1.0,
                npc_activity: None,
                seen_entities: vec![],
                heard_signals: vec![],
                nearby_living_npcs: vec![],
                nearby_dead_npcs: vec![],
                nearby_items: vec![],
                updated_game_time: 12.2,
                updated_wall_ms: 0,
            }],
        })
        .await
        .unwrap();

        let r2: serde_json::Value = client
            .post(format!("http://{addr}/api/dialogue/voice_audio"))
            .header("Content-Type", "audio/wav")
            .body(fake_wav)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r2["ok"], true);
        assert_eq!(r2["route"], "public_crowd");
        assert!(r2["replies_count"].as_u64().unwrap() >= 1);
        assert_eq!(stt_hits.load(Ordering::SeqCst), 2);
        assert!(live_hits.load(Ordering::SeqCst) >= 2);

        unsafe {
            std::env::remove_var("STT_BASE_URL");
            std::env::remove_var("STT_MODEL");
            std::env::remove_var("STT_API_KEY");
        }
    }

    #[tokio::test]
    async fn m39_2_voice_audio_streaming_fast_path_pushes_chunks_and_dispatches_tools() {
        use std::sync::Mutex as StdMutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct RecordingCb(StdMutex<Vec<String>>);
        #[async_trait::async_trait]
        impl domain::DebugCallbackPort for RecordingCb {
            async fn emit(&self, label: &str, _payload: serde_json::Value) {
                self.0.lock().unwrap().push(label.to_string());
            }
        }

        struct MockStreamingVoice {
            calls: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl domain::StreamingVoicePort for MockStreamingVoice {
            async fn stream_audio_turn(
                &self,
                _request: domain::LlmRequest,
                _wav_or_pcm: &[u8],
                on_chunk: Arc<dyn Fn(String) + Send + Sync>,
            ) -> domain::DomainResult<domain::StreamingVoiceTurnOutcome> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                on_chunk("AQIDBA==".to_string());
                on_chunk("BQYHCA==".to_string());
                Ok(domain::StreamingVoiceTurnOutcome {
                    user_transcript: "Стража — лохи!".into(),
                    reply_text: "Ах ты мразь, тебе конец!".into(),
                    tool_calls: vec![domain::ToolCall {
                        id: "tc_stream_bounty".into(),
                        name: "report_crime".into(),
                        arguments: serde_json::json!({
                            "amount": 100,
                            "reason": "insulting guard",
                            "violent": true
                        }),
                    }],
                    usage: None,
                    chunks_sent: 2,
                    total_pcm_bytes: 8,
                    ttfa_ms: Some(180),
                    total_ms: 420,
                })
            }
            fn active_model(&self) -> String {
                "gpt-realtime-mini".into()
            }
        }

        let wp_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let wp_raw = std::fs::read_to_string(&wp_path).unwrap();
        let wp = Arc::new(serde_json::from_str::<WorldPack>(&wp_raw).unwrap());
        let kg: Arc<dyn KnowledgeGraphPort> =
            Arc::new(SqliteKnowledgeGraph::in_memory().unwrap().with_world_pack(wp.clone()));
        let root = kg.init_from_world_pack(&wp, 12.0).await.unwrap();
        let npc = wp.npcs[0].clone();
        let cb = Arc::new(RecordingCb(StdMutex::new(Vec::new())));
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(cb.clone()),
        );
        let mock_stream = Arc::new(MockStreamingVoice {
            calls: AtomicUsize::new(0),
        });
        let rt = Arc::new(
            SidecarRuntime::new(wp, kg, orch, cb.clone())
                .with_streaming_voice(mock_stream.clone()),
        );
        let mut cmd_rx = rt.subscribe_outbound_commands();

        rt.process_game_event(GameEvent::DialogueStarted {
            npc_id: npc.id.clone(),
            npc_name: npc.name.clone(),
            scene: domain::SceneContext {
                location_id: npc.current_location.clone(),
                weather: Some("Clear".into()),
                game_time_hours: 12.1,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
        })
        .await
        .unwrap();
        let _ = root;

        let app = dashboard_router(rt);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let fake_wav = vec![0u8; 256];
        let resp: serde_json::Value = reqwest::Client::new()
            .post(format!("http://{addr}/api/dialogue/voice_audio"))
            .header("Content-Type", "audio/wav")
            .body(fake_wav)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        assert_eq!(resp["ok"], true);
        assert_eq!(resp["route"], "dialogue_1on1_stream");
        assert_eq!(resp["chunks_sent"], 2);
        assert_eq!(mock_stream.calls.load(Ordering::SeqCst), 1);

        let mut saw_start = false;
        let mut chunk_count = 0usize;
        let mut saw_end = false;
        let mut saw_bounty_action = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                domain::GameCommand::NpcAudioStreamStart { priority, .. } => {
                    assert!(priority, "player PTT stream must preempt stale ambient");
                    saw_start = true;
                }
                domain::GameCommand::NpcAudioStreamChunk { .. } => chunk_count += 1,
                domain::GameCommand::NpcAudioStreamEnd { .. } => saw_end = true,
                domain::GameCommand::ExecuteWorldAction { ref tool_name, .. }
                    if tool_name == "report_crime" =>
                {
                    saw_bounty_action = true;
                }
                _ => {}
            }
        }
        assert!(saw_start, "expected NpcAudioStreamStart");
        assert_eq!(chunk_count, 2, "expected 2 NpcAudioStreamChunk commands");
        assert!(saw_end, "expected NpcAudioStreamEnd");
        assert!(saw_bounty_action, "expected report_crime ExecuteWorldAction");

        let labels = cb.0.lock().unwrap().clone();
        assert!(labels.contains(&"voice:stream_started".to_string()));
        assert!(labels.contains(&"voice:stream_first_chunk_pushed".to_string()));
        assert!(labels.contains(&"voice:stream_completed".to_string()));
    }

    #[tokio::test]
    async fn m42_3_streaming_voice_with_rvc_converter_transforms_pcm_and_emits_callbacks() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MockStreamingVoice;
        #[async_trait::async_trait]
        impl domain::StreamingVoicePort for MockStreamingVoice {
            async fn stream_audio_turn(
                &self,
                _request: domain::LlmRequest,
                _wav_or_pcm: &[u8],
                on_chunk: Arc<dyn Fn(String) + Send + Sync>,
            ) -> domain::DomainResult<domain::StreamingVoiceTurnOutcome> {
                // Base64 of [0x11, 0x11, 0x11] -> "ERER"
                on_chunk("ERER".to_string());
                on_chunk("ERER".to_string());
                Ok(domain::StreamingVoiceTurnOutcome {
                    user_transcript: "Привет, стражник!".into(),
                    reply_text: "Всё спокойно в Вайтране.".into(),
                    tool_calls: vec![],
                    usage: None,
                    chunks_sent: 2,
                    total_pcm_bytes: 6,
                    ttfa_ms: Some(120),
                    total_ms: 260,
                })
            }
            fn active_model(&self) -> String {
                "gpt-realtime-mini".into()
            }
        }

        struct MockRvcConverter {
            cb: Arc<dyn domain::DebugCallbackPort>,
            calls: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl domain::VoiceConverterPort for MockRvcConverter {
            fn is_enabled(&self) -> bool {
                true
            }
            fn endpoint_url(&self) -> Option<&str> {
                Some("http://192.168.1.48:17426")
            }
            async fn convert_pcm_chunk(
                &self,
                npc_id: &str,
                voice_type: &str,
                lang: &str,
                _sample_rate: u32,
                pcm16_le: &[u8],
            ) -> domain::DomainResult<Vec<u8>> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.cb
                    .emit(
                        "voice:rvc_chunk_converted",
                        serde_json::json!({
                            "npc_id": npc_id,
                            "voice_type": voice_type,
                            "lang": lang,
                            "passthrough": false,
                        }),
                    )
                    .await;
                // Transform [0x11, 0x11, 0x11] -> [0x7A, 0x7A, 0x7A] ("enp6" in base64)
                Ok(vec![0x7Au8; pcm16_le.len()])
            }
            async fn convert_wav(
                &self,
                _npc_id: &str,
                _voice_type: &str,
                _lang: &str,
                wav_bytes: &[u8],
            ) -> domain::DomainResult<Vec<u8>> {
                Ok(wav_bytes.to_vec())
            }
        }

        struct CaptureCb(std::sync::Mutex<Vec<String>>);
        #[async_trait::async_trait]
        impl domain::DebugCallbackPort for CaptureCb {
            async fn emit(&self, label: &str, _payload: serde_json::Value) {
                self.0.lock().unwrap().push(label.to_string());
            }
        }

        let wp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let wp_raw = std::fs::read_to_string(&wp_path).unwrap();
        let wp = Arc::new(serde_json::from_str::<WorldPack>(&wp_raw).unwrap());
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        let _ = kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb = Arc::new(CaptureCb(std::sync::Mutex::new(Vec::new())));
        let orch = Arc::new(
            domain::AgentOrchestrator::new(
                wp.clone(),
                kg.clone(),
                Arc::new(domain::GraphDistancePropagator),
                Arc::new(adapter_llm::MockLlmAdapter),
                Arc::new(adapter_tts::ProfileStubTtsAdapter),
                Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                    wp.supported_tools.clone(),
                )),
            )
            .with_debug_callback(cb.clone()),
        );
        let rvc = Arc::new(MockRvcConverter {
            cb: cb.clone(),
            calls: AtomicUsize::new(0),
        });
        let npc = wp.npcs[0].clone();
        let rt = Arc::new(
            SidecarRuntime::new(wp, kg, orch, cb.clone())
                .with_streaming_voice(Arc::new(MockStreamingVoice))
                .with_voice_converter(rvc.clone()),
        );
        let mut cmd_rx = rt.subscribe_outbound_commands();

        rt.process_game_event(GameEvent::DialogueStarted {
            npc_id: npc.id.clone(),
            npc_name: npc.name.clone(),
            scene: domain::SceneContext {
                location_id: npc.current_location.clone(),
                weather: Some("Clear".into()),
                game_time_hours: 10.5,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
        })
        .await
        .unwrap();

        let resp = rt.handle_streaming_voice_turn(&[0u8; 64]).await.unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(rvc.calls.load(Ordering::SeqCst), 2);

        let mut transformed_chunks = 0usize;
        while let Ok(env) = cmd_rx.try_recv() {
            if let domain::GameCommand::NpcAudioStreamChunk { pcm_b64, .. } = env.body {
                assert_eq!(pcm_b64, "enp6", "SKSE must receive RVC-transformed PCM bytes");
                transformed_chunks += 1;
            }
        }
        assert_eq!(transformed_chunks, 2);

        let labels = cb.0.lock().unwrap().clone();
        assert!(labels.contains(&"voice:rvc_pipeline_active".to_string()));
        assert!(labels.contains(&"voice:rvc_chunk_converted".to_string()));
    }

    #[tokio::test]
    async fn m51_3_sidecar_action_pipeline_and_behaviors_active_api() {
        let wp_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let wp_raw = std::fs::read_to_string(&wp_path).unwrap();
        let wp = Arc::new(serde_json::from_str::<WorldPack>(&wp_raw).unwrap());
        let kg: Arc<dyn KnowledgeGraphPort> = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp.clone()),
        );
        kg.init_from_world_pack(&wp, 10.0).await.unwrap();
        let cb: Arc<dyn domain::DebugCallbackPort> = Arc::new(domain::NoopDebugCallback);
        let orch = Arc::new(domain::AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(domain::GraphDistancePropagator),
            Arc::new(adapter_llm::MockLlmAdapter),
            Arc::new(adapter_tts::ProfileStubTtsAdapter),
            Arc::new(adapter_mcp_world::PortableWorldMcpAdapter::new(
                wp.supported_tools.clone(),
            )),
        ));
        let rt = Arc::new(SidecarRuntime::new(wp, kg, orch, cb));
        let mut cmd_rx = rt.subscribe_outbound_commands();

        // Execute a 3-step pipeline: ApproachActor -> SpeakAmbient -> FleeFrom
        let plan = domain::parse_action_graph_plan(
            "0x00013BA1",
            &serde_json::json!({
                "goal": "Approach Ralof, warn him, then retreat",
                "steps": [
                    { "id": "walk", "kind": "approach_actor", "target": "Ralof" },
                    { "id": "warn", "kind": "speak_ambient", "line": "Watch out, trouble is coming!" },
                    { "id": "flee", "kind": "flee_from", "threat": "player", "distance_m": 12.0 }
                ]
            }),
            0,
        )
        .unwrap();
        let rec = rt.execute_action_pipeline(plan, "whiterun").await.unwrap();
        assert_eq!(rec.status, domain::ActionPlanStatus::Completed);
        assert_eq!(rec.executed_nodes.len(), 3);

        let mut saw_approach = false;
        let mut saw_ambient = false;
        let mut saw_flee = false;
        while let Ok(env) = cmd_rx.try_recv() {
            match env.body {
                domain::GameCommand::ApproachActor { .. } => saw_approach = true,
                domain::GameCommand::NpcSpeakAmbient { .. } => saw_ambient = true,
                domain::GameCommand::FleeFromActor { .. } => saw_flee = true,
                _ => {}
            }
        }
        assert!(saw_approach, "must push GameCommand::ApproachActor");
        assert!(saw_ambient, "must push GameCommand::NpcSpeakAmbient");
        assert!(saw_flee, "must push GameCommand::FleeFromActor");

        // Verify GET /api/behaviors/active returns the recorded pipeline
        let app = dashboard_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let res: serde_json::Value = client
            .get(format!("http://{addr}/api/behaviors/active"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(res["count"], 1);
        assert_eq!(res["pipelines"][0]["executed_nodes"].as_array().unwrap().len(), 3);

        if let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL")
            && !cb_url.trim().is_empty()
        {
            let payload = serde_json::json!({
                "uuid": uuid::Uuid::new_v4().to_string(),
                "type": "notification",
                "label": "behavior:sidecar_pipeline_verified",
                "text": "M51-3 verified: SidecarActionExecutionAdapter dispatched ApproachActor + NpcSpeakAmbient + FleeFromActor and GET /api/behaviors/active returned 3-step pipeline state."
            });
            let _ = std::process::Command::new("curl")
                .args([
                    "-sS",
                    "-X",
                    "POST",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &payload.to_string(),
                    cb_url.trim(),
                ])
                .output();
        }
    }
}