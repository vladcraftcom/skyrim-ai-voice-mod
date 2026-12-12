use async_trait::async_trait;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use domain::{
    AclGrant, AclScope, AgentOrchestrator, CommitId, DebugCallbackPort, DomainError, DomainResult,
    Envelope, GameCommand, GameEvent, GraphDelta, GraphNode, KnowledgeGraphPort,
    MemoryExtractionInput, NodeKind, NpcProfile, PerceptionChannel, PropagationRadius,
    ReputationEscalationEngine, WorldEvent, WorldPack,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionJournalEntry {
    pub id: String,
    pub timestamp: String,
    pub commit_id: Option<CommitId>,
    pub kind: String,
    pub summary: String,
    pub payload: serde_json::Value,
}

/// Env-gated HTTP callback emitter (`MULTITOOL_DEBUG_MODE=1` + `MULTITOOL_CALLBACK_URL`).
pub struct EnvHttpDebugCallback {
    client: reqwest::Client,
    url: Option<String>,
    enabled: bool,
}

impl EnvHttpDebugCallback {
    pub fn from_env() -> Self {
        let enabled = std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() == Some("1");
        let url = std::env::var("MULTITOOL_CALLBACK_URL").ok();
        Self {
            client: reqwest::Client::new(),
            url,
            enabled,
        }
    }

    pub fn with_url(url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: Some(url.into()),
            enabled: true,
        }
    }
}

#[async_trait]
impl DebugCallbackPort for EnvHttpDebugCallback {
    async fn emit(&self, label: &str, payload: serde_json::Value) {
        if !self.enabled {
            return;
        }
        let Some(url) = &self.url else {
            return;
        };
        let body = serde_json::json!({
            "uuid": Uuid::new_v4().to_string(),
            "type": "notification",
            "label": label,
            "text": payload.to_string(),
        });
        let _ = self.client.post(url).json(&body).send().await;
    }
}

/// Shared runtime state connecting WebSocket IPC, Dashboard API, and Domain Core.
pub struct SidecarRuntime {
    pub world_pack: Arc<WorldPack>,
    pub kg: Arc<dyn KnowledgeGraphPort>,
    pub orchestrator: Arc<AgentOrchestrator>,
    pub debug_cb: Arc<dyn DebugCallbackPort>,
    journal: Mutex<Vec<SessionJournalEntry>>,
    events_tx: broadcast::Sender<SessionJournalEntry>,
    current_game_time: Mutex<f64>,
    pub debug_gate: Arc<DebugGateState>,
}

impl SidecarRuntime {
    pub fn new(
        world_pack: Arc<WorldPack>,
        kg: Arc<dyn KnowledgeGraphPort>,
        orchestrator: Arc<AgentOrchestrator>,
        debug_cb: Arc<dyn DebugCallbackPort>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        let debug_token = std::env::var("MULTITOOL_DEBUG_TOKEN")
            .unwrap_or_else(|_| "dev-debug-token".to_string());
        let step_debug = std::env::var("MULTITOOL_STEP_DEBUG").ok().as_deref() == Some("1");
        Self {
            world_pack,
            kg,
            orchestrator,
            debug_cb,
            journal: Mutex::new(Vec::new()),
            events_tx,
            current_game_time: Mutex::new(0.0),
            debug_gate: Arc::new(DebugGateState::new(debug_token, step_debug)),
        }
    }

    pub fn current_game_time(&self) -> f64 {
        *self.current_game_time.lock().unwrap()
    }

    fn bump_game_time(&self, t: f64) {
        if let Ok(mut cur) = self.current_game_time.lock()
            && t > *cur
        {
            *cur = t;
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<SessionJournalEntry> {
        self.events_tx.subscribe()
    }

    pub fn list_journal(&self, commit_filter: Option<&str>) -> Vec<SessionJournalEntry> {
        let entries = self.journal.lock().unwrap();
        match commit_filter {
            Some(cid) => entries
                .iter()
                .filter(|e| e.commit_id.as_deref() == Some(cid))
                .cloned()
                .collect(),
            None => entries.clone(),
        }
    }

    fn record_journal(
        &self,
        commit_id: Option<CommitId>,
        kind: &str,
        summary: String,
        payload: serde_json::Value,
    ) {
        let entry = SessionJournalEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now().to_rfc3339(),
            commit_id,
            kind: kind.to_string(),
            summary,
            payload,
        };
        if let Ok(mut list) = self.journal.lock() {
            list.push(entry.clone());
        }
        let _ = self.events_tx.send(entry);
    }

    async fn ensure_head(&self, game_time: f64) -> DomainResult<CommitId> {
        if let Some(head) = self.kg.head().await? {
            return Ok(head);
        }
        self.kg
            .init_from_world_pack(&self.world_pack, game_time)
            .await
    }

    async fn check_and_commit_escalations(
        &self,
        head: &CommitId,
        game_time: f64,
    ) -> DomainResult<CommitId> {
        let events = self.kg.list_world_events(head).await?;
        let already = self.kg.list_triggered_escalations(head).await?;
        let engine = ReputationEscalationEngine::default();
        let triggered = engine
            .evaluate_and_emit(
                &self.world_pack,
                &events,
                &already,
                game_time,
                self.debug_cb.as_ref(),
            )
            .await;
        if triggered.is_empty() {
            return Ok(head.clone());
        }
        let mut deltas = Vec::new();
        let mut summaries = Vec::new();
        for (key, ev) in triggered {
            summaries.push(ev.summary.clone());
            deltas.push(GraphDelta::RecordEscalation(key));
            deltas.push(GraphDelta::UpsertNode(GraphNode {
                id: ev.id.clone(),
                kind: NodeKind::Event,
                label: ev.event_kind.clone(),
                summary: ev.summary.clone(),
                game_time: ev.game_time,
                metadata: std::collections::HashMap::from([
                    ("location_id".into(), serde_json::json!(ev.location_id)),
                    ("escalated".into(), serde_json::json!(true)),
                    (
                        "propagation_radius".into(),
                        serde_json::json!(ev.propagation_radius),
                    ),
                ]),
            }));
            deltas.push(GraphDelta::RecordWorldEvent(ev));
        }
        let next = self
            .kg
            .append_commit(
                head,
                game_time,
                format!("Reputation Escalation ({})", summaries.len()),
                None,
                deltas,
            )
            .await?;
        self.record_journal(
            Some(next.clone()),
            "reputation_escalated",
            summaries.join(" | "),
            serde_json::json!({ "summaries": summaries }),
        );
        Ok(next)
    }

    /// Processes a single normalized `GameEvent` through the real Domain Core and returns outbound `GameCommand`s.
    pub async fn process_game_event(&self, event: GameEvent) -> DomainResult<Vec<GameCommand>> {
        self.debug_cb
            .emit(
                "ws:game_event_received",
                serde_json::to_value(&event).unwrap_or_default(),
            )
            .await;

        self.debug_gate.pause_if_step_mode("game_event", 1).await;

        match event {
            GameEvent::SessionNewGame {
                game_id,
                world_pack,
            } => {
                let cid = self.kg.init_from_world_pack(&self.world_pack, 0.0).await?;
                self.record_journal(
                    Some(cid.clone()),
                    "session_new_game",
                    format!("New game ({game_id} / {world_pack})"),
                    serde_json::json!({ "commit_id": cid }),
                );
                Ok(vec![GameCommand::ConsoleNotice {
                    text: format!("AI Core initialized (commit {cid})"),
                }])
            }
            GameEvent::SessionSave {
                save_name,
                game_time_hours,
            } => {
                let parent = self.ensure_head(game_time_hours).await?;
                let cid = self
                    .kg
                    .append_commit(
                        &parent,
                        game_time_hours,
                        format!("Save: {save_name}"),
                        Some(save_name.clone()),
                        Vec::new(),
                    )
                    .await?;
                self.record_journal(
                    Some(cid.clone()),
                    "session_save",
                    format!("Saved '{save_name}' -> commit {cid}"),
                    serde_json::json!({ "save_name": save_name, "commit_id": cid }),
                );
                Ok(vec![GameCommand::SaveCommitAck {
                    commit_id: cid,
                    save_name,
                }])
            }
            GameEvent::SessionLoad {
                commit_id,
                save_name,
            } => {
                let rec = self.kg.checkout(&commit_id).await?;
                self.record_journal(
                    Some(rec.commit_id.clone()),
                    "session_load",
                    format!("Loaded '{save_name}' -> HEAD switched to {}", rec.commit_id),
                    serde_json::json!({ "save_name": save_name, "commit_id": rec.commit_id }),
                );
                Ok(vec![GameCommand::ConsoleNotice {
                    text: format!("AI Core loaded save '{save_name}' (commit {})", rec.commit_id),
                }])
            }
            GameEvent::DialogueStarted {
                npc_id,
                npc_name,
                scene,
            }
            | GameEvent::NpcActivated {
                npc_id,
                npc_name,
                scene,
            } => {
                let mut head = self.ensure_head(scene.game_time_hours).await?;
                if self.kg.get_npc(&head, &npc_id).await?.is_none() {
                    let loc = if self
                        .world_pack
                        .locations
                        .iter()
                        .any(|l| l.id == scene.location_id)
                    {
                        scene.location_id.clone()
                    } else {
                        self.world_pack
                            .locations
                            .first()
                            .map(|l| l.id.clone())
                            .unwrap_or_else(|| "whiterun".into())
                    };
                    let dynamic_npc = NpcProfile {
                        id: npc_id.clone(),
                        name: npc_name.clone(),
                        race: "Nord".into(),
                        gender: "Unknown".into(),
                        current_location: loc.clone(),
                        factions: vec![],
                        traits: vec!["citizen".into()],
                        base_lore: format!("{npc_name}, an inhabitant of {loc}."),
                        player_relationship: 0.0,
                        capabilities: vec!["give_item".into(), "drop_item".into(), "sit".into()],
                        voice_profile: None,
                        backstory: String::new(),
                        motivations: vec![],
                        values_and_taboos: vec![],
                        speech_style: String::new(),
                        social_links: vec![],
                        knowledge_boundaries: vec![],
                        quest_archetypes: vec![],
                    };
                    head = self
                        .kg
                        .append_commit(
                            &head,
                            scene.game_time_hours,
                            format!("Discovered NPC {npc_name} ({npc_id})"),
                            None,
                            vec![
                                GraphDelta::UpsertNpc(dynamic_npc),
                                GraphDelta::GrantAcl(AclGrant {
                                    node_id: npc_id.clone(),
                                    scope: AclScope::Location(loc),
                                    known_since_game_time: scene.game_time_hours,
                                    certainty: 1.0,
                                    distortion_note: None,
                                }),
                            ],
                        )
                        .await?;
                }

                let prewarm = self
                    .orchestrator
                    .prewarm_dialogue(&head, &npc_id, &scene)
                    .await?;
                self.record_journal(
                    Some(head),
                    "dialogue_prewarm",
                    format!(
                        "Pre-warmed {} ({} visible nodes, {} tools)",
                        npc_name,
                        prewarm.knowledge.nodes.len(),
                        prewarm.eligible_tools.len()
                    ),
                    serde_json::json!({
                        "npc_id": npc_id,
                        "npc_name": npc_name,
                        "visible_nodes": prewarm.knowledge.nodes.len(),
                        "tools": prewarm.eligible_tools.iter().map(|t| &t.name).collect::<Vec<_>>(),
                    }),
                );
                Ok(vec![GameCommand::ConsoleNotice {
                    text: format!(
                        "AI Core ready for {} ({} known facts)",
                        npc_name,
                        prewarm.knowledge.nodes.len()
                    ),
                }])
            }
            GameEvent::WorldEventOccurred(ev) => {
                self.bump_game_time(ev.game_time);
                let head = self.ensure_head(ev.game_time).await?;
                let game_time = ev.game_time;
                let summary = format!("WorldEvent: {} @ {} — {}", ev.event_kind, ev.location_id, ev.summary);
                let payload = serde_json::to_value(&ev).unwrap_or_default();
                let next = self.orchestrator.record_world_event(&head, ev).await?;
                self.record_journal(Some(next.clone()), "world_event", summary, payload);
                let _ = self.check_and_commit_escalations(&next, game_time).await?;
                Ok(Vec::new())
            }
            GameEvent::GameTimeAdvanced {
                new_game_time_hours,
            } => {
                self.bump_game_time(new_game_time_hours);
                let head = self.ensure_head(new_game_time_hours).await?;
                let (next, grants) = self
                    .orchestrator
                    .advance_time_and_propagate(&head, new_game_time_hours)
                    .await?;
                if !grants.is_empty() {
                    self.record_journal(
                        Some(next),
                        "rumor_propagated",
                        format!(
                            "Time t={new_game_time_hours:.1}h: {} new rumor ACL grants",
                            grants.len()
                        ),
                        serde_json::to_value(&grants).unwrap_or_default(),
                    );
                }
                Ok(Vec::new())
            }
            GameEvent::PlayerUtterance {
                npc_id,
                text,
                mode,
                scene,
            } => {
                self.bump_game_time(scene.game_time_hours);
                let head = self.ensure_head(scene.game_time_hours).await?;
                let out = self
                    .orchestrator
                    .handle_player_input(&head, &npc_id, &text, mode, &scene)
                    .await?;
                self.record_journal(
                    Some(out.new_commit_id.clone()),
                    "dialogue_turn",
                    format!("[{:?}] Player -> {}: {} | Reply: {}", mode, npc_id, text, out.reply_text),
                    serde_json::to_value(&out).unwrap_or_default(),
                );
                // P-4 Tier 2 Scribe + Gatekeeper (personal facts, clamped drift, gossip candidates).
                let npc_name = self
                    .kg
                    .get_npc(&out.new_commit_id, &npc_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|n| n.name)
                    .unwrap_or_else(|| npc_id.clone());
                let scribe_in = MemoryExtractionInput {
                    npc_id: npc_id.clone(),
                    npc_name,
                    speaker_text: text,
                    npc_reply: out.reply_text.clone(),
                    scene: scene.clone(),
                    game_time: scene.game_time_hours,
                };
                if let Ok((scribe_commit, gk)) = self
                    .orchestrator
                    .run_memory_scribe(&out.new_commit_id, &scribe_in)
                    .await
                    && gk.accepted_proposals > 0
                {
                    self.record_journal(
                        Some(scribe_commit),
                        "memory_committed",
                        format!(
                            "Scribe committed {} proposals ({} deltas) for {}",
                            gk.accepted_proposals,
                            gk.deltas.len(),
                            npc_id
                        ),
                        serde_json::json!({
                            "npc_id": npc_id,
                            "accepted": gk.accepted_proposals,
                            "rejected_scopes": gk.rejected_scopes,
                            "clamped_shifts": gk.clamped_shifts,
                        }),
                    );
                }
                Ok(out.commands)
            }
            GameEvent::LocationEntered {
                location_id,
                game_time_hours,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let (next, cmds) = self
                    .orchestrator
                    .handle_location_entered(&head, &location_id, game_time_hours)
                    .await?;
                if !cmds.is_empty() {
                    self.record_journal(
                        Some(next),
                        "aftermath_materialized",
                        format!("Entered {location_id}: materialized {} aftermath(s)", cmds.len()),
                        serde_json::to_value(&cmds).unwrap_or_default(),
                    );
                }
                Ok(cmds)
            }
            GameEvent::SimulationTick {
                player_location,
                game_time_hours,
                seed,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                match self
                    .orchestrator
                    .run_offline_simulation_tick(&head, &player_location, game_time_hours, seed)
                    .await?
                {
                    Some((next, outcome, cmds)) => {
                        self.record_journal(
                            Some(next),
                            "offline_sim",
                            format!(
                                "OfflineSim: {} @ {} ({})",
                                outcome.event.event_kind,
                                outcome.event.location_id,
                                outcome
                                    .quest
                                    .as_ref()
                                    .map(|q| q.title.as_str())
                                    .unwrap_or("no quest")
                            ),
                            serde_json::to_value(&outcome).unwrap_or_default(),
                        );
                        Ok(cmds)
                    }
                    None => Ok(Vec::new()),
                }
            }
            GameEvent::CombatHit {
                attacker_id,
                target_id,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let ev = WorldEvent {
                    id: format!("ev_hit_{}", Uuid::new_v4().simple()),
                    event_kind: "combat_hit".into(),
                    actor_id: attacker_id,
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!("Player struck {target_id} in {location_id}."),
                    significance: 0.45,
                    perception_radius_meters: 25.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(0),
                    reputation_delta: -10.0,
                    witnesses,
                    involved_factions: vec![],
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    "combat_hit",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::ActorDeath {
                killer_id,
                victim_id,
                victim_name,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let ev = WorldEvent {
                    id: format!("ev_death_{}", Uuid::new_v4().simple()),
                    event_kind: "actor_death".into(),
                    actor_id: killer_id,
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!("{victim_name} ({victim_id}) was slain in {location_id}."),
                    significance: 0.85,
                    perception_radius_meters: 30.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::MaxHops(1),
                    reputation_delta: -35.0,
                    witnesses,
                    involved_factions: vec![],
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    "actor_death",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::CrimeDetected {
                actor_id,
                crime_kind,
                location_id,
                game_time_hours,
                witnesses,
                reputation_delta,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let rep = if reputation_delta.abs() > f32::EPSILON {
                    reputation_delta
                } else {
                    -25.0
                };
                let ev = WorldEvent {
                    id: format!("ev_crime_{}", Uuid::new_v4().simple()),
                    event_kind: crime_kind.clone(),
                    actor_id,
                    location_id: location_id.clone(),
                    game_time: game_time_hours,
                    summary: format!("Crime ({crime_kind}) committed in {location_id}."),
                    significance: 0.6,
                    perception_radius_meters: 15.0,
                    perception_channel: PerceptionChannel::DetectionOnly,
                    propagation_radius: PropagationRadius::MaxHops(0),
                    reputation_delta: rep,
                    witnesses,
                    involved_factions: vec![],
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    "crime_detected",
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::QuestStageChanged {
                quest_id,
                stage,
                location_id,
                game_time_hours,
                summary,
                witnesses,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let (ev, mapped) = match self.world_pack.resolve_quest_event(
                    &quest_id,
                    stage,
                    &location_id,
                    game_time_hours,
                    witnesses.clone(),
                ) {
                    Some(mapped_ev) => {
                        self.debug_cb
                            .emit(
                                "quest:mapped_event",
                                serde_json::json!({
                                    "quest_id": quest_id,
                                    "stage": stage,
                                    "event_id": mapped_ev.id,
                                    "location_id": mapped_ev.location_id,
                                    "propagation_radius": mapped_ev.propagation_radius,
                                    "reputation_delta": mapped_ev.reputation_delta,
                                }),
                            )
                            .await;
                        (mapped_ev, true)
                    }
                    None => (
                        WorldEvent {
                            id: format!("ev_quest_{quest_id}_{stage}"),
                            event_kind: "quest_stage".into(),
                            actor_id: "player".into(),
                            location_id,
                            game_time: game_time_hours,
                            summary,
                            significance: 0.75,
                            perception_radius_meters: 40.0,
                            perception_channel: PerceptionChannel::Sight,
                            propagation_radius: PropagationRadius::MaxHops(2),
                            reputation_delta: 15.0,
                            witnesses,
                            involved_factions: vec![],
                        },
                        false,
                    ),
                };
                let next = self.orchestrator.record_world_event(&head, ev.clone()).await?;
                self.record_journal(
                    Some(next.clone()),
                    if mapped { "quest_mapped" } else { "quest_stage" },
                    ev.summary.clone(),
                    serde_json::to_value(&ev).unwrap_or_default(),
                );
                let _ = self.check_and_commit_escalations(&next, game_time_hours).await?;
                Ok(Vec::new())
            }
            GameEvent::RadiantBanterTriggered {
                npc_a,
                npc_b,
                location_id,
                game_time_hours,
                witnesses,
            } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let banter = self
                    .orchestrator
                    .handle_radiant_banter(
                        &head,
                        &npc_a,
                        &npc_b,
                        &location_id,
                        &witnesses,
                        game_time_hours,
                    )
                    .await?;
                self.record_journal(
                    Some(banter.new_commit_id.clone()),
                    "radiant_banter",
                    format!(
                        "Banter {} <-> {} @ {} (shared {} gossip)",
                        npc_a, npc_b, location_id, banter.shared_gossip_count
                    ),
                    serde_json::to_value(&banter).unwrap_or_default(),
                );
                Ok(banter.commands)
            }
            GameEvent::SocialGossipTick { game_time_hours } => {
                self.bump_game_time(game_time_hours);
                let head = self.ensure_head(game_time_hours).await?;
                let (next, grants) = self
                    .orchestrator
                    .run_social_gossip_tick(&head, game_time_hours)
                    .await?;
                if !grants.is_empty() {
                    self.record_journal(
                        Some(next),
                        "social_gossip",
                        format!(
                            "Offline social gossip spread: {} new NPC grants",
                            grants.len()
                        ),
                        serde_json::to_value(&grants).unwrap_or_default(),
                    );
                }
                Ok(Vec::new())
            }
        }
    }
}

/// Builds the WebSocket IPC router (`/ws/game`).
pub fn ws_router(runtime: Arc<SidecarRuntime>) -> Router {
    Router::new()
        .route("/ws/game", get(ws_upgrade_handler))
        .with_state(runtime)
}

async fn ws_upgrade_handler(
    ws: WebSocketUpgrade,
    State(runtime): State<Arc<SidecarRuntime>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_connection(socket, runtime))
}

async fn handle_ws_connection(socket: WebSocket, runtime: Arc<SidecarRuntime>) {
    let (mut sender, mut receiver) = socket.split();
    while let Some(Ok(msg)) = receiver.next().await {
        let Message::Text(text) = msg else {
            continue;
        };

        let parsed: Result<GameEvent, _> = serde_json::from_str::<Envelope<GameEvent>>(&text)
            .map(|env| env.body)
            .or_else(|_| serde_json::from_str::<GameEvent>(&text));

        let commands = match parsed {
            Ok(ev) => match runtime.process_game_event(ev).await {
                Ok(cmds) => cmds,
                Err(err) => vec![GameCommand::ConsoleNotice {
                    text: format!("AI Core error: {err}"),
                }],
            },
            Err(err) => vec![GameCommand::ConsoleNotice {
                text: format!("AI Core invalid JSON: {err}"),
            }],
        };

        for cmd in commands {
            let env = Envelope::new(0.0, cmd);
            if let Ok(json) = serde_json::to_string(&env)
                && sender.send(Message::Text(json.into())).await.is_err()
            {
                return;
            }
        }
    }
}

// --- Env-gated Step-Debug Router (matches harness `debug_contract` OpenAPI 3.0.3 verbatim) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStatus {
    pub waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
}

pub struct DebugGateState {
    token: String,
    step_debug: bool,
    status: Mutex<DebugStatus>,
    notify: Notify,
}

impl DebugGateState {
    pub fn new(token: String, step_debug: bool) -> Self {
        Self {
            token,
            step_debug,
            status: Mutex::new(DebugStatus {
                waiting: false,
                instance: None,
                node: None,
            }),
            notify: Notify::new(),
        }
    }

    pub async fn pause_if_step_mode(&self, instance: &str, node: u32) {
        if !self.step_debug {
            return;
        }
        {
            let mut st = self.status.lock().unwrap();
            st.waiting = true;
            st.instance = Some(instance.to_string());
            st.node = Some(node);
        }
        self.notify.notified().await;
    }

    fn check_auth(&self, headers: &HeaderMap) -> bool {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .map(|t| t == self.token)
            .unwrap_or(false)
    }

    pub fn current_status(&self) -> DebugStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn approve(&self) -> Result<DebugStatus, DomainError> {
        let mut st = self.status.lock().unwrap();
        if !st.waiting {
            return Err(DomainError::ActionRejected("nothing is waiting".into()));
        }
        st.waiting = false;
        let out = st.clone();
        drop(st);
        self.notify.notify_one();
        Ok(out)
    }
}

/// Mounts `/debug/status` and `/debug/approve` ONLY when `debug_enabled == true` (MULTITOOL_DEBUG_MODE=1).
pub fn maybe_debug_router(gate: Arc<DebugGateState>, debug_enabled: bool) -> Router {
    if !debug_enabled {
        return Router::new();
    }
    Router::new()
        .route("/debug/status", get(debug_status_handler))
        .route("/debug/approve", post(debug_approve_handler))
        .with_state(gate)
}

async fn debug_status_handler(
    headers: HeaderMap,
    State(gate): State<Arc<DebugGateState>>,
) -> impl IntoResponse {
    if !gate.check_auth(&headers) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "unauthorized" })))
            .into_response();
    }
    (StatusCode::OK, Json(gate.current_status())).into_response()
}

async fn debug_approve_handler(
    headers: HeaderMap,
    State(gate): State<Arc<DebugGateState>>,
) -> impl IntoResponse {
    if !gate.check_auth(&headers) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "unauthorized" })))
            .into_response();
    }
    match gate.approve() {
        Ok(st) => (StatusCode::OK, Json(st)).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "nothing is waiting" })),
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
    use adapter_tts::ProfileStubTtsAdapter;
    use domain::{GraphDistancePropagator, InputMode, SceneContext, WorldEvent};
    use std::path::PathBuf;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message as WsMsg;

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

    fn build_runtime() -> Arc<SidecarRuntime> {
        let wp = Arc::new(load_world_pack());
        let cb: Arc<dyn DebugCallbackPort> = Arc::new(EnvHttpDebugCallback::from_env());
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_debug_callback(cb.clone()),
        );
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
        Arc::new(SidecarRuntime::new(wp, kg, orch, cb))
    }

    #[tokio::test]
    async fn ws_roundtrip_and_env_gated_debug_router_contract() {
        let runtime = build_runtime();

        // 1. Verify debug router is 404 when debug_enabled == false (production gate).
        let prod_app = ws_router(runtime.clone()).merge(maybe_debug_router(runtime.debug_gate.clone(), false));
        let prod_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let prod_addr = prod_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(prod_listener, prod_app).await.unwrap();
        });
        let client = reqwest::Client::new();
        let prod_resp = client
            .get(format!("http://{prod_addr}/debug/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(prod_resp.status(), StatusCode::NOT_FOUND);

        // 2. Launch debug-enabled server (MULTITOOL_DEBUG_MODE=1 equivalent).
        let debug_app = ws_router(runtime.clone()).merge(maybe_debug_router(runtime.debug_gate.clone(), true));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, debug_app).await.unwrap();
        });

        // Unauthorized -> 401
        let unauth = client
            .get(format!("http://{addr}/debug/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Authorized -> 200 { waiting: false }
        let token = std::env::var("MULTITOOL_DEBUG_TOKEN").unwrap_or_else(|_| "dev-debug-token".into());
        let ok_status: DebugStatus = client
            .get(format!("http://{addr}/debug/status"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!ok_status.waiting);

        // Approve when nothing waiting -> 409
        let conflict = client
            .post(format!("http://{addr}/debug/approve"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        // 3. Full WebSocket round-trip: NewGame -> WorldEvent -> Save -> Load -> Utterance -> NpcSpeak + MCP!
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/game"))
            .await
            .unwrap();

        let send_ev = |ev: GameEvent| WsMsg::Text(serde_json::to_string(&Envelope::new(1.0, ev)).unwrap().into());

        ws.send(send_ev(GameEvent::SessionNewGame {
            game_id: "skyrim".into(),
            world_pack: "skyrim".into(),
        }))
        .await
        .unwrap();
        let _ack_new = ws.next().await.unwrap().unwrap();

        ws.send(send_ev(GameEvent::WorldEventOccurred(WorldEvent {
            id: "ev_ws_dragon".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "riverwood".into(),
            game_time: 2.0,
            summary: "Dragon defeated near Riverwood.".into(),
            significance: 1.0,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: 40.0,
            witnesses: vec!["0x0002BF9E".into()],
            involved_factions: vec![],
        })))
        .await
        .unwrap();

        ws.send(send_ev(GameEvent::SessionSave {
            save_name: "Save1_Riverwood".into(),
            game_time_hours: 2.0,
        }))
        .await
        .unwrap();
        let save_msg = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let save_env: Envelope<GameCommand> = serde_json::from_str(&save_msg).unwrap();
        let saved_commit = match save_env.body {
            GameCommand::SaveCommitAck { commit_id, .. } => commit_id,
            other => panic!("expected SaveCommitAck, got {other:?}"),
        };

        ws.send(send_ev(GameEvent::SessionLoad {
            commit_id: saved_commit,
            save_name: "Save1_Riverwood".into(),
        }))
        .await
        .unwrap();
        let _load_ack = ws.next().await.unwrap().unwrap();

        ws.send(send_ev(GameEvent::PlayerUtterance {
            npc_id: "0x0002BF9E".into(),
            text: "Can you spare some gold?".into(),
            mode: InputMode::Speech,
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: Some("Clear".into()),
                game_time_hours: 2.5,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec!["0x0002BF9E".into()],
                nearby_items: vec![],
            },
        }))
        .await
        .unwrap();

        let msg1 = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let msg2 = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let env1: Envelope<GameCommand> = serde_json::from_str(&msg1).unwrap();
        let env2: Envelope<GameCommand> = serde_json::from_str(&msg2).unwrap();
        let cmds = vec![env1.body, env2.body];
        assert!(cmds.iter().any(|c| matches!(c, GameCommand::ExecuteWorldAction { tool_name, .. } if tool_name == "give_currency")));
        assert!(cmds.iter().any(|c| matches!(c, GameCommand::NpcSpeak { npc_id, .. } if npc_id == "0x0002BF9E")));
    }
}
