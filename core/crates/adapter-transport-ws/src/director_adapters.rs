//! Skyrim Host Adapters for the standalone, decoupled `consequence-engine` crate (M16-2).
//!
//! Bridges `consequence-engine`'s game-agnostic ports to:
//! - `KnowledgeGraphPort` + `WorldPack` (`SkyrimKgConsequenceAdapter`)
//! - `SidecarRuntime` WebSocket/SSE/Journal stream (`SkyrimGameStreamAdapter`)
//! - `LLMPort` (`SkyrimLlmDirectorAdapter`)
//! - `DebugCallbackPort` (`SkyrimTelemetryAdapter`)

use crate::scenario_router::{PendingScenarioQueue, SkyrimArchetypeRegistry};
use crate::SessionJournalEntry;
use async_trait::async_trait;
use chrono::Utc;
use consequence_engine::{
    ActorRef, DirectorLlmPort, DirectorTelemetryPort, EngineError, EngineResult, GameDirective,
    GameStreamAdapterPort, InboundWorldSignal, KnowledgeAdapterPort, KnowledgeSnapshot,
    KnowledgeWriteIntent, LlmConsequenceDraft,
};
use domain::{
    AclGrant, AclScope, AuditStreamKind, ContractSpec, DebugCallbackPort, Envelope, GameCommand,
    GraphDelta, GraphNode, KnowledgeGraphPort, LLMPort, LlmRequest, NewAuditRecord, NodeKind,
    NpcProfile, SceneContext, SessionAuditPort, SubgraphView, WorldPack, execute_with_contract,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

/// Adapter 1: Bridges `consequence_engine::KnowledgeAdapterPort` to Skyrim's Save-DAG `KnowledgeGraphPort`.
pub struct SkyrimKgConsequenceAdapter {
    pub world_pack: Arc<WorldPack>,
    pub kg: Arc<dyn KnowledgeGraphPort>,
    pub debug_cb: Arc<dyn DebugCallbackPort>,
    pub active_player_name: Arc<Mutex<Option<String>>>,
    pub player_quest_history: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl KnowledgeAdapterPort for SkyrimKgConsequenceAdapter {
    async fn fetch_context(
        &self,
        location_id: &str,
        primary_actor_id: Option<&str>,
    ) -> EngineResult<KnowledgeSnapshot> {
        let location_name = self
            .world_pack
            .locations
            .iter()
            .find(|l| l.id == location_id)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| location_id.to_string());

        let mut local_actors: Vec<ActorRef> = self
            .world_pack
            .npcs
            .iter()
            .filter(|n| !n.is_dead && n.current_location == location_id)
            .take(8)
            .map(|n| ActorRef {
                actor_id: n.id.clone(),
                name: n.name.clone(),
                role: n.traits.first().cloned(),
                factions: n.factions.clone(),
                is_dead: n.is_dead,
            })
            .collect();

        if let Some(pid) = primary_actor_id
            && !local_actors.iter().any(|a| a.actor_id == pid)
            && let Some(npc) = self.world_pack.npcs.iter().find(|n| n.id == pid)
        {
            local_actors.insert(
                0,
                ActorRef {
                    actor_id: npc.id.clone(),
                    name: npc.name.clone(),
                    role: npc.traits.first().cloned(),
                    factions: npc.factions.clone(),
                    is_dead: npc.is_dead,
                },
            );
        }

        let mut recent_facts = Vec::new();
        if let Ok(Some(head)) = self.kg.head().await
            && let Ok(events) = self.kg.list_world_events(&head).await
        {
            for ev in events
                .iter()
                .rev()
                .filter(|e| e.location_id == location_id)
                .take(5)
            {
                recent_facts.push(ev.summary.clone());
            }
        }

        let player_name = self
            .active_player_name
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let player_quests = self
            .player_quest_history
            .lock()
            .ok()
            .map(|list| list.iter().rev().take(10).cloned().collect())
            .unwrap_or_default();

        Ok(KnowledgeSnapshot {
            location_id: location_id.to_string(),
            location_name,
            local_actors,
            recent_facts,
            player_standing: 0.0,
            player_name,
            player_quests,
        })
    }

    async fn commit_intents(
        &self,
        consequence_id: &str,
        summary: &str,
        game_time_hours: f64,
        intents: &[KnowledgeWriteIntent],
    ) -> EngineResult<String> {
        let head = match self
            .kg
            .head()
            .await
            .map_err(|e| EngineError::KnowledgeAdapter(e.to_string()))?
        {
            Some(h) => h,
            None => self
                .kg
                .init_from_world_pack(&self.world_pack, game_time_hours)
                .await
                .map_err(|e| EngineError::KnowledgeAdapter(e.to_string()))?,
        };

        let mut deltas = Vec::new();
        for intent in intents {
            match intent {
                KnowledgeWriteIntent::SettlementAftermath {
                    node_id,
                    label,
                    location_id,
                    summary,
                    metadata,
                } => {
                    deltas.push(GraphDelta::UpsertNode(GraphNode {
                        id: node_id.clone(),
                        kind: NodeKind::Event,
                        label: label.clone(),
                        summary: summary.clone(),
                        game_time: game_time_hours,
                        metadata: metadata.clone(),
                    }));
                    deltas.push(GraphDelta::GrantAcl(AclGrant {
                        node_id: node_id.clone(),
                        scope: AclScope::Location(location_id.clone()),
                        known_since_game_time: game_time_hours,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }));
                }
                KnowledgeWriteIntent::ActorMemoryFact {
                    node_id,
                    actor_id,
                    summary,
                    hud_memory_notice,
                } => {
                    let mut meta = HashMap::new();
                    meta.insert("owner_npc_id".into(), serde_json::json!(actor_id));
                    meta.insert("consequence_id".into(), serde_json::json!(consequence_id));
                    if let Some(notice) = hud_memory_notice {
                        meta.insert("hud_memory_notice".into(), serde_json::json!(notice));
                    }
                    deltas.push(GraphDelta::UpsertNode(GraphNode {
                        id: node_id.clone(),
                        kind: NodeKind::PersonalFact,
                        label: "consequence_memory".into(),
                        summary: summary.clone(),
                        game_time: game_time_hours,
                        metadata: meta,
                    }));
                    deltas.push(GraphDelta::GrantAcl(AclGrant {
                        node_id: node_id.clone(),
                        scope: AclScope::Npc(actor_id.clone()),
                        known_since_game_time: game_time_hours,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(domain::EpistemicProvenance::SawFirsthand),
                    }));
                }
                KnowledgeWriteIntent::ActorRelationshipDelta {
                    source_actor_id,
                    target_actor_id,
                    delta,
                    reason,
                } => {
                    deltas.push(GraphDelta::AdjustDirectedRelationship {
                        source_npc_id: source_actor_id.clone(),
                        target_id: target_actor_id.clone(),
                        delta: *delta,
                        reason: reason.clone(),
                        game_time: game_time_hours,
                    });
                }
            }
        }

        if deltas.is_empty() {
            return Ok(head);
        }
        let delta_count = deltas.len();
        let next = self
            .kg
            .append_commit(&head, game_time_hours, summary.to_string(), None, deltas)
            .await
            .map_err(|e| EngineError::KnowledgeAdapter(e.to_string()))?;

        self.debug_cb
            .emit(
                "kg:commit_created",
                serde_json::json!({
                    "commit_id": next,
                    "parent_id": head,
                    "deltas": delta_count,
                    "summary": summary,
                    "save_label": serde_json::Value::Null,
                }),
            )
            .await;

        Ok(next)
    }
}

/// Rate-limits, batches (2-3 distinct-arc letters per visit), and queues outbound courier
/// deliveries (`Extreme` ~60s vs `Normal` 180-300s, M24-3 #459, M26-3 #528, #506).
#[derive(Debug)]
pub struct CourierGateState {
    pub cooldown_secs: u64,
    pub batch_size: usize,
    pub last_sent_at: Option<std::time::Instant>,
    /// Queued `(game_time, arc_key, GameCommand::SpawnCourierNote)` items.
    pub queued: Vec<(f64, String, GameCommand)>,
}

impl Default for CourierGateState {
    fn default() -> Self {
        Self {
            cooldown_secs: 0,
            batch_size: 3,
            last_sent_at: None,
            queued: Vec::new(),
        }
    }
}

/// Formats a courier letter title with a localized chronological part suffix (`ч.1`/`ч.2` in RU,
/// `P.1`/`P.2` in EN) so all letters in the same arc sort chronologically in Skyrim's inventory (M26-3, #533).
pub fn format_arc_letter_title(base_title: &str, part_number: u8, lang_code: &str) -> String {
    let trimmed = base_title.trim();
    if part_number == 0 || trimmed.is_empty() {
        return trimmed.to_string();
    }
    let suffix = if lang_code.trim().to_ascii_lowercase().starts_with("ru") {
        format!(" ч.{part_number}")
    } else {
        format!(" P.{part_number}")
    };
    if trimmed.ends_with(&suffix) {
        trimmed.to_string()
    } else {
        format!("{trimmed}{suffix}")
    }
}

impl CourierGateState {
    pub fn seconds_until_next(&self) -> u64 {
        if self.cooldown_secs == 0 {
            return 0;
        }
        match self.last_sent_at {
            Some(last) => std::time::Duration::from_secs(self.cooldown_secs)
                .saturating_sub(last.elapsed())
                .as_secs(),
            None => 0,
        }
    }
}

/// Adapter 2: Bridges `consequence_engine::GameStreamAdapterPort` to Skyrim WS commands + SSE/Journal,
/// with verified `SkyrimArchetypeRegistry` resolution and location-aware `PendingScenarioQueue` (M17-2).
pub struct SkyrimGameStreamAdapter {
    pub outbound_cmd_tx: broadcast::Sender<Envelope<GameCommand>>,
    pub events_tx: broadcast::Sender<SessionJournalEntry>,
    pub journal: Arc<Mutex<Vec<SessionJournalEntry>>>,
    pub debug_cb: Arc<dyn DebugCallbackPort>,
    pub archetypes: Arc<SkyrimArchetypeRegistry>,
    pub pending_scenarios: Arc<PendingScenarioQueue>,
    pub quest_lifecycle: Arc<Mutex<domain::QuestLifecycleEngine>>,
    pub session_audit: Arc<dyn SessionAuditPort>,
    pub courier_gate: Arc<Mutex<CourierGateState>>,
    pub language_tracker: Arc<domain::LanguageTracker>,
}

impl SkyrimGameStreamAdapter {
    /// Flushes up to `batch_size` queued courier letters from DISTINCT arcs in a single courier
    /// visit once the configured courier cooldown has elapsed (M24-3 #459, M26-3 #528, #506).
    pub async fn flush_due_couriers(&self) -> usize {
        let (due, remaining_queued, batch_size, arc_ids): (
            Vec<(f64, GameCommand)>,
            usize,
            usize,
            Vec<String>,
        ) = {
            let mut gate = self.courier_gate.lock().unwrap();
            if gate.queued.is_empty() || gate.seconds_until_next() > 0 {
                return 0;
            }
            let max_batch = gate.batch_size.clamp(1, 5);
            let mut selected = Vec::new();
            let mut selected_arcs = Vec::new();
            let mut leftover = Vec::new();
            let mut seen_arcs = std::collections::HashSet::new();
            for (gt, arc_key, cmd) in std::mem::take(&mut gate.queued) {
                if selected.len() < max_batch && seen_arcs.insert(arc_key.clone()) {
                    selected_arcs.push(arc_key);
                    selected.push((gt, cmd));
                } else {
                    leftover.push((gt, arc_key, cmd));
                }
            }
            gate.queued = leftover;
            if !selected.is_empty() {
                gate.last_sent_at = Some(std::time::Instant::now());
            }
            (selected, gate.queued.len(), max_batch, selected_arcs)
        };
        let count = due.len();
        for (gt, cmd) in due {
            self.push_cmd(cmd, gt).await;
        }
        if count > 0 {
            self.debug_cb
                .emit(
                    "courier:batch_dispatched",
                    serde_json::json!({
                        "dispatched_count": count,
                        "remaining_queued": remaining_queued,
                        "batch_size": batch_size,
                        "arc_ids": arc_ids,
                    }),
                )
                .await;
        }
        count
    }

    async fn push_cmd(&self, cmd: GameCommand, game_time_hours: f64) -> usize {
        let cmd_json = serde_json::to_value(&cmd).unwrap_or_default();
        let corr_id = cmd_json
            .pointer("/payload/request_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let cmd_type = cmd_json
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("command");
        let _ = self
            .session_audit
            .append(NewAuditRecord {
                game_time_hours,
                commit_id: None,
                correlation_id: corr_id,
                stream_kind: AuditStreamKind::GameCommand,
                source: "consequence_director".into(),
                summary: format!("GameCommand::{cmd_type}"),
                raw_json: cmd_json.to_string(),
            })
            .await;
        let env = Envelope::new(game_time_hours, cmd);
        let receivers = self.outbound_cmd_tx.send(env).unwrap_or(0);
        self.debug_cb
            .emit(
                "game:command_pushed",
                serde_json::json!({
                    "command": cmd_json,
                    "receivers": receivers,
                }),
            )
            .await;
        receivers
    }

    /// Materializes a single `GameDirective` immediately into Skyrim WS `GameCommand`s + SSE/Journal.
    /// Used both for immediate dispatch and when draining `PendingScenarioQueue` on `LocationEntered`.
    pub async fn materialize_directive(&self, dir: &GameDirective, game_time_hours: f64) -> usize {
        match dir {
            GameDirective::DeliverContract {
                quest_id,
                sender,
                title,
                body,
                target_location_id,
                arc_id,
                part_number,
                ..
            } => {
                let lang_code = self.language_tracker.effective().effective_code;
                let norm_sender = domain::glossary::normalize_localized_text(sender, &lang_code);
                let norm_title = domain::glossary::normalize_localized_text(title, &lang_code);
                let norm_body = domain::glossary::normalize_localized_text(body, &lang_code);
                let total_glossary =
                    norm_sender.replacements + norm_title.replacements + norm_body.replacements;
                if total_glossary > 0 {
                    self.debug_cb
                        .emit(
                            "localization:glossary_applied",
                            serde_json::json!({
                                "source": "courier_letter",
                                "language": lang_code,
                                "quest_id": quest_id,
                                "replacements": total_glossary,
                            }),
                        )
                        .await;
                }
                let letter_title = format_arc_letter_title(&norm_title.text, *part_number, &lang_code);
                let arc_key = arc_id
                    .clone()
                    .unwrap_or_else(|| quest_id.clone());

                // M26-3 (journal#528, #518): Auto-register every ConsequenceDirector quest contract
                // (`arc_id.is_some()`) into QuestLifecycleEngine & push BindNativeQuestSlot so it
                // appears in Skyrim's native Menu -> Quests journal automatically without duplicating
                // standalone `AuthorQuest` opening letters (`arc_id: None`).
                let auto_bound_slot: Option<u8> = if arc_id.is_some() {
                    let mut engine = self.quest_lifecycle.lock().unwrap();
                    if engine.get_quest(quest_id).is_none() {
                        let bp = consequence_engine::QuestBlueprint {
                            quest_id: quest_id.clone(),
                            title: norm_title.text.clone(),
                            summary: norm_body.text.clone(),
                            issuer_npc_id: None,
                            issuer_name: norm_sender.text.clone(),
                            location_id: target_location_id.clone(),
                            activation: consequence_engine::QuestActivationTrigger::Immediate,
                            opening_directives: vec![],
                            stages: vec![consequence_engine::QuestStageSpec {
                                stage_id: "stage_1".into(),
                                summary: norm_body.text.clone(),
                                objective: consequence_engine::QuestObjectiveRule::VisitLocation {
                                    location_id: target_location_id.clone(),
                                },
                                on_enter_spawns: vec![],
                                branches: vec![],
                                is_terminal: true,
                            }],
                            failure_rules: vec![],
                            on_success: consequence_engine::QuestOutcomeSpec::default(),
                            on_failure: consequence_engine::QuestOutcomeSpec::default(),
                            source_quest_id: None,
                        };
                        let _ = engine.register_quest(bp, game_time_hours);
                        engine.get_quest(quest_id).and_then(|q| q.native_slot)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(slot_index) = auto_bound_slot {
                    let bind_cmd = GameCommand::BindNativeQuestSlot {
                        request_id: format!(
                            "req_qauto_{}",
                            &Uuid::new_v4().simple().to_string()[..8]
                        ),
                        quest_id: quest_id.clone(),
                        slot_index,
                        title: norm_title.text.clone(),
                        summary: norm_body.text.clone(),
                        objective_text: norm_body.text.clone(),
                        target_location_id: target_location_id.clone(),
                    };
                    self.push_cmd(bind_cmd, game_time_hours).await;
                    self.debug_cb
                        .emit(
                            "quest:native_auto_registered",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "arc_id": arc_key,
                                "slot_index": slot_index,
                                "title": norm_title.text,
                                "target_location_id": target_location_id,
                            }),
                        )
                        .await;
                }

                let cmd = GameCommand::SpawnCourierNote {
                    request_id: Some(format!(
                        "req_courier_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    )),
                    quest_id: quest_id.clone(),
                    sender: norm_sender.text,
                    title: letter_title.clone(),
                    body: norm_body.text,
                    target_location_id: target_location_id.clone(),
                };
                // M24-3 (#459) + M26-3 (#528, #506): Enforce configurable courier cooldown & queue
                // pending letters for distinct-arc batch delivery.
                let deferred: Option<(u64, u64, usize)> = {
                    let mut gate = self.courier_gate.lock().unwrap();
                    let rem = gate.seconds_until_next();
                    if gate.cooldown_secs > 0 && rem > 0 {
                        gate.queued.push((game_time_hours, arc_key.clone(), cmd.clone()));
                        Some((gate.cooldown_secs, rem, gate.queued.len()))
                    } else {
                        gate.last_sent_at = Some(std::time::Instant::now());
                        None
                    }
                };
                if let Some((cooldown_secs, seconds_remaining, queued_count)) = deferred {
                    self.debug_cb
                        .emit(
                            "courier:cooldown_deferred",
                            serde_json::json!({
                                "quest_id": quest_id,
                                "arc_id": arc_key,
                                "title": letter_title,
                                "cooldown_secs": cooldown_secs,
                                "seconds_remaining": seconds_remaining,
                                "queued_count": queued_count,
                            }),
                        )
                        .await;
                    return 0;
                }
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::SpawnCustomArtifact {
                item_id,
                base_archetype_id,
                custom_name,
                lore_description,
                power_multiplier,
                value_bonus,
                target_actor_id,
                ..
            } => {
                let resolved_form = self.archetypes.resolve_item(base_archetype_id);
                let cmd = GameCommand::SpawnCustomItem {
                    request_id: format!(
                        "req_item_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    ),
                    item_id: item_id.clone(),
                    base_form_id: resolved_form,
                    custom_name: custom_name.clone(),
                    lore_description: lore_description.clone(),
                    temper_health_mult: *power_multiplier,
                    value_bonus: *value_bonus,
                    target_actor_id: target_actor_id.clone(),
                    near_actor_id: "player".into(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::SpawnActors {
                archetype_id,
                count,
                custom_name,
                hostile_to_player,
                ..
            } => {
                let resolved_form = self.archetypes.resolve_actor(archetype_id);
                let cmd = GameCommand::SpawnActor {
                    request_id: format!(
                        "req_actor_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    ),
                    base_form_id: resolved_form,
                    near_actor_id: "player".into(),
                    distance_meters: 8.0,
                    count: (*count).clamp(1, 6),
                    hostile: *hostile_to_player,
                    custom_name: custom_name.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::SpawnSkirmish {
                encounter_id,
                side_a_archetype_id,
                side_a_count,
                side_a_label,
                side_b_archetype_id,
                side_b_count,
                side_b_label,
                summary,
                ..
            } => {
                let side_a_form = self.archetypes.resolve_actor(side_a_archetype_id);
                let side_b_form = self.archetypes.resolve_actor(side_b_archetype_id);
                let cmd = GameCommand::SpawnSkirmish {
                    request_id: format!(
                        "req_skirmish_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    ),
                    encounter_id: encounter_id.clone(),
                    side_a_base_form_id: side_a_form,
                    side_a_count: (*side_a_count).clamp(1, 5),
                    side_a_label: side_a_label.clone(),
                    side_b_base_form_id: side_b_form,
                    side_b_count: (*side_b_count).clamp(1, 5),
                    side_b_label: side_b_label.clone(),
                    distance_meters: 14.0,
                    summary: summary.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::NotifyPlayer {
                category,
                title,
                summary,
                detail,
                game_time_hours: gt,
            } => {
                let entry = SessionJournalEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: Utc::now().to_rfc3339(),
                    commit_id: None,
                    kind: format!("overlay_{}", category.to_ascii_lowercase()),
                    summary: format!("[{}] {}: {}", category.to_ascii_uppercase(), title, summary),
                    payload: serde_json::json!({
                        "category": category,
                        "npc_name": title,
                        "summary": summary,
                        "detail": detail,
                        "game_time_hours": gt,
                        "hud_routed": true,
                    }),
                };
                if let Ok(mut list) = self.journal.lock() {
                    list.push(entry.clone());
                }
                let _ = self.events_tx.send(entry);

                let cmd = GameCommand::DebugOverlayEvent {
                    category: category.clone(),
                    npc_name: title.clone(),
                    summary: summary.clone(),
                    detail: detail.clone(),
                    game_time_hours: *gt,
                };
                let receivers = self.outbound_cmd_tx.send(Envelope::new(*gt, cmd)).unwrap_or(0);
                self.debug_cb
                    .emit(
                        "overlay:event_emitted",
                        serde_json::json!({
                            "category": category,
                            "npc_name": title,
                            "summary": summary,
                            "detail": detail,
                            "game_time_hours": gt,
                            "hud_routed": true,
                            "receivers": receivers,
                        }),
                    )
                    .await;
                1
            }
            GameDirective::AgentReactionDirective {
                actor_id,
                location_id,
                reaction_prompt,
                urgency,
            } => {
                let entry = SessionJournalEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: Utc::now().to_rfc3339(),
                    commit_id: None,
                    kind: "director_agent_reaction".into(),
                    summary: format!("[DIRECTOR -> {actor_id} @ {location_id}] {reaction_prompt}"),
                    payload: serde_json::json!({
                        "actor_id": actor_id,
                        "location_id": location_id,
                        "reaction_prompt": reaction_prompt,
                        "urgency": urgency,
                    }),
                };
                if let Ok(mut list) = self.journal.lock() {
                    list.push(entry.clone());
                }
                let _ = self.events_tx.send(entry);
                1
            }
            GameDirective::AuthorQuest(bp) => {
                let bp_owned = (**bp).clone();
                let activation_json = serde_json::to_value(&bp_owned.activation).unwrap_or_default();
                let stages_count = bp_owned.stages.len();
                let source_quest_id = bp_owned.source_quest_id.clone();
                let transitions = {
                    let mut engine = self.quest_lifecycle.lock().unwrap();
                    engine.register_quest(bp_owned, game_time_hours)
                };
                let mut total = 1usize;
                for tr in transitions {
                    match tr {
                        domain::QuestTransitionEvent::Authored {
                            quest_id,
                            title,
                            dormant,
                            opening_directives,
                        } => {
                            let authored_payload = serde_json::json!({
                                "quest_id": quest_id,
                                "title": title,
                                "dormant": dormant,
                                "activation": activation_json,
                                "stages_count": stages_count,
                                "source_quest_id": source_quest_id,
                                "game_time_hours": game_time_hours,
                            });
                            let _ = self
                                .session_audit
                                .append(NewAuditRecord {
                                    game_time_hours,
                                    commit_id: None,
                                    correlation_id: Some(quest_id.clone()),
                                    stream_kind: AuditStreamKind::QuestLifecycle,
                                    source: "quest_lifecycle".into(),
                                    summary: format!(
                                        "Quest authored: {title} ({})",
                                        if dormant { "dormant" } else { "immediate" }
                                    ),
                                    raw_json: authored_payload.to_string(),
                                })
                                .await;
                            self.debug_cb
                                .emit("quest:authored", authored_payload)
                                .await;
                            let entry = SessionJournalEntry {
                                id: Uuid::new_v4().to_string(),
                                timestamp: Utc::now().to_rfc3339(),
                                commit_id: None,
                                kind: "quest_authored".into(),
                                summary: format!(
                                    "[QUEST AUTHORED] {title} ({})",
                                    if dormant { "dormant" } else { "immediate" }
                                ),
                                payload: serde_json::json!({
                                    "quest_id": quest_id,
                                    "title": title,
                                    "dormant": dormant,
                                }),
                            };
                            if let Ok(mut list) = self.journal.lock() {
                                list.push(entry.clone());
                            }
                            let _ = self.events_tx.send(entry);
                            if !opening_directives.is_empty()
                                && let Ok(n) = Box::pin(
                                    self.dispatch_directives(&opening_directives, game_time_hours),
                                )
                                .await
                            {
                                total += n;
                            }
                        }
                        domain::QuestTransitionEvent::Activated {
                            quest_id,
                            title,
                            stage_id,
                            stage_summary,
                            on_enter_spawns,
                        } => {
                            self.debug_cb
                                .emit(
                                    "quest:activated",
                                    serde_json::json!({
                                        "quest_id": quest_id,
                                        "title": title,
                                        "stage_id": stage_id,
                                        "stage_summary": stage_summary,
                                        "game_time_hours": game_time_hours,
                                    }),
                                )
                                .await;
                            let _ = self
                                .push_cmd(
                                    GameCommand::ShowNotification {
                                        text: format!("[QUEST] Started: {title} - {stage_summary}"),
                                    },
                                    game_time_hours,
                                )
                                .await;
                            if !on_enter_spawns.is_empty()
                                && let Ok(n) = Box::pin(
                                    self.dispatch_directives(&on_enter_spawns, game_time_hours),
                                )
                                .await
                            {
                                total += n;
                            }
                        }
                        _ => {}
                    }
                }
                total
            }
            GameDirective::GrantSpell { spell_key, reason } => {
                let (spell_form_id, spell_name) = self.archetypes.resolve_spell(spell_key);
                let cmd = GameCommand::GrantSpell {
                    request_id: format!("req_spell_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    spell_form_id: spell_form_id.clone(),
                    spell_name: spell_name.clone(),
                    reason: reason.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                self.debug_cb
                    .emit(
                        "quest_dag:reward_granted",
                        serde_json::json!({
                            "kind": "grant_spell",
                            "spell_key": spell_key,
                            "spell_form_id": spell_form_id,
                            "spell_name": spell_name,
                            "reason": reason,
                        }),
                    )
                    .await;
                1
            }
            GameDirective::GrantShout {
                shout_key,
                unlock_words,
                reason,
            } => {
                let (shout_form_id, shout_name) = self.archetypes.resolve_shout(shout_key);
                let cmd = GameCommand::GrantShout {
                    request_id: format!("req_shout_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    shout_form_id: shout_form_id.clone(),
                    shout_name: shout_name.clone(),
                    unlock_words: (*unlock_words).clamp(1, 3),
                    reason: reason.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                self.debug_cb
                    .emit(
                        "quest_dag:reward_granted",
                        serde_json::json!({
                            "kind": "grant_shout",
                            "shout_key": shout_key,
                            "shout_form_id": shout_form_id,
                            "shout_name": shout_name,
                            "unlock_words": unlock_words,
                            "reason": reason,
                        }),
                    )
                    .await;
                1
            }
            GameDirective::GrantSkillXp {
                skill_name,
                xp_amount,
                reason,
            } => {
                let normalized = SkyrimArchetypeRegistry::normalize_skill(skill_name);
                let cmd = GameCommand::GrantSkillXp {
                    request_id: format!("req_xp_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    skill_name: normalized.to_string(),
                    xp_amount: xp_amount.clamp(10.0, 5000.0),
                    reason: reason.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                self.debug_cb
                    .emit(
                        "quest_dag:reward_granted",
                        serde_json::json!({
                            "kind": "grant_skill_xp",
                            "skill_name": normalized,
                            "xp_amount": xp_amount,
                            "reason": reason,
                        }),
                    )
                    .await;
                1
            }
            GameDirective::GrantPerkPoints { count, reason } => {
                let cmd = GameCommand::GrantPerkPoints {
                    request_id: format!("req_perk_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    count: (*count).clamp(1, 5),
                    reason: reason.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                self.debug_cb
                    .emit(
                        "quest_dag:reward_granted",
                        serde_json::json!({
                            "kind": "grant_perk_points",
                            "count": count,
                            "reason": reason,
                        }),
                    )
                    .await;
                1
            }
            GameDirective::SetFollowPlayer {
                actor_tag,
                actor_name,
                enable,
                destination_location_id,
                activate_to_follow,
            } => {
                let cmd = GameCommand::SetFollowPlayer {
                    request_id: format!("req_follow_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    actor_id: actor_tag.clone(),
                    actor_name: actor_name.clone(),
                    enable: *enable,
                    destination_location_id: destination_location_id.clone(),
                    activate_to_follow: *activate_to_follow,
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::AdvanceQuest {
                quest_id,
                stage_index,
                objective_summary,
            } => {
                let lang_code = self.language_tracker.effective().effective_code;
                let norm_obj =
                    domain::glossary::normalize_localized_text(objective_summary, &lang_code).text;
                let slot_index = self
                    .quest_lifecycle
                    .lock()
                    .ok()
                    .and_then(|e| e.get_quest(quest_id).and_then(|q| q.native_slot))
                    .unwrap_or(0);
                let cmd = GameCommand::AdvanceNativeQuestSlot {
                    request_id: format!("req_qadv_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    quest_id: quest_id.clone(),
                    slot_index,
                    stage_index: (*stage_index).min(u16::MAX as u32) as u16,
                    objective_text: norm_obj,
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::CompleteQuest {
                quest_id,
                outcome: _,
                summary,
            } => {
                let lang_code = self.language_tracker.effective().effective_code;
                let norm_sum = domain::glossary::normalize_localized_text(summary, &lang_code).text;
                let slot_index = self
                    .quest_lifecycle
                    .lock()
                    .ok()
                    .and_then(|e| e.get_quest(quest_id).and_then(|q| q.native_slot))
                    .unwrap_or(0);
                let cmd = GameCommand::CompleteNativeQuestSlot {
                    request_id: format!("req_qcomp_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    quest_id: quest_id.clone(),
                    slot_index,
                    summary: norm_sum,
                };
                self.push_cmd(cmd, game_time_hours).await;
                1
            }
            GameDirective::SpawnBranchingNpc {
                encounter_id: _,
                npc_name,
                archetype_id,
                role_label,
                location_id,
                out_of_sight_distance_m,
                dialogue_tree,
                kg_knowledge_ids,
            } => {
                let resolved_form = self.archetypes.resolve_actor(archetype_id);
                let domain_tree = domain::BranchingDialogueTree {
                    tree_id: dialogue_tree.tree_id.clone(),
                    greeting: dialogue_tree.greeting.clone(),
                    root_node_id: dialogue_tree.root_node_id.clone(),
                    nodes: dialogue_tree
                        .nodes
                        .iter()
                        .map(|n| domain::DialogueBranchNode {
                            node_id: n.node_id.clone(),
                            speaker_text: n.speaker_text.clone(),
                            choices: n
                                .choices
                                .iter()
                                .map(|c| domain::DialogueBranchChoice {
                                    choice_id: c.choice_id.clone(),
                                    player_label: c.player_label.clone(),
                                    next_node_id: c.next_node_id.clone(),
                                    quest_hook_id: c.quest_hook_id.clone(),
                                    mood_delta: c.mood_delta,
                                    rumor_node_id: c.rumor_node_id.clone(),
                                })
                                .collect(),
                        })
                        .collect(),
                };
                let nodes_count = domain_tree.nodes.len();
                let cmd = GameCommand::SpawnBranchingNpc {
                    request_id: format!(
                        "req_bnpc_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    ),
                    npc_name: npc_name.clone(),
                    base_form_id: resolved_form,
                    archetype_id: archetype_id.clone(),
                    role_label: role_label.clone(),
                    location_id: location_id.clone(),
                    out_of_sight_distance_m: (*out_of_sight_distance_m).clamp(24.0, 50.0),
                    dialogue_tree: domain_tree,
                    kg_knowledge_ids: kg_knowledge_ids.clone(),
                };
                self.push_cmd(cmd, game_time_hours).await;
                self.debug_cb
                    .emit(
                        "dialogue:branching_npc_spawned",
                        serde_json::json!({
                            "npc_name": npc_name,
                            "archetype_id": archetype_id,
                            "location_id": location_id,
                            "nodes_count": nodes_count,
                            "kg_knowledge_count": kg_knowledge_ids.len(),
                            "out_of_sight_distance_m": (*out_of_sight_distance_m).clamp(24.0, 50.0),
                        }),
                    )
                    .await;
                1
            }
        }
    }
}

#[async_trait]
impl GameStreamAdapterPort for SkyrimGameStreamAdapter {
    async fn dispatch_directives(
        &self,
        directives: &[GameDirective],
        game_time_hours: f64,
    ) -> EngineResult<usize> {
        let mut dispatched = 0usize;
        for dir in directives {
            let defer_location: Option<&str> = match dir {
                GameDirective::SpawnActors { location_id, .. }
                    if !self.pending_scenarios.should_materialize_now(location_id) =>
                {
                    Some(location_id.as_str())
                }
                GameDirective::SpawnSkirmish { location_id, .. }
                    if !self.pending_scenarios.should_materialize_now(location_id) =>
                {
                    Some(location_id.as_str())
                }
                GameDirective::SpawnBranchingNpc { location_id, .. }
                    if !self.pending_scenarios.should_materialize_now(location_id) =>
                {
                    Some(location_id.as_str())
                }
                GameDirective::SpawnCustomArtifact {
                    target_actor_id,
                    target_location_id,
                    ..
                } if target_actor_id.as_deref() != Some("player")
                    && !self
                        .pending_scenarios
                        .should_materialize_now(target_location_id) =>
                {
                    Some(target_location_id.as_str())
                }
                _ => None,
            };

            if let Some(loc) = defer_location {
                self.pending_scenarios
                    .enqueue(loc, game_time_hours, dir.clone());
                self.debug_cb
                    .emit(
                        "director:scenario_queued",
                        serde_json::json!({
                            "location_id": loc,
                            "game_time_hours": game_time_hours,
                            "directive": dir,
                        }),
                    )
                    .await;
                dispatched += 1;
            } else {
                dispatched += self.materialize_directive(dir, game_time_hours).await;
            }
        }
        Ok(dispatched)
    }
}

/// Adapter 3: Bridges `consequence_engine::DirectorLlmPort` to `domain::LLMPort`
/// with mandatory M24-2 PASM typed contract enforcement + self-healing repair loop.
pub struct SkyrimLlmDirectorAdapter {
    pub llm: Arc<dyn LLMPort>,
    pub archetypes: Arc<SkyrimArchetypeRegistry>,
    pub language_tracker: Arc<domain::LanguageTracker>,
    pub debug_cb: Arc<dyn DebugCallbackPort>,
}

#[derive(serde::Deserialize)]
#[serde(transparent)]
struct ConsequenceDraftContract(LlmConsequenceDraft);

impl ContractSpec for ConsequenceDraftContract {
    fn contract_name() -> &'static str {
        "consequence_director_draft"
    }

    fn schema_description() -> &'static str {
        r#"{"aftermath_summary":"<1-2 sentences>","local_actor_memory":"<1 sentence>","contract_sender":"<NPC/patron name>","contract_title":"<short courier letter title>","contract_body":"<1-2 concise sentences, max 175 chars, addressed to player by name>","reward_currency":650,"custom_item_name":"<optional unique item name>","custom_item_lore":"<1 sentence>","base_archetype_id":"<hex FormID>","power_multiplier":1.65,"agent_reaction_prompt":"<1 sentence>","authored_quest":null,"skip_sequel_reason":null}"#
    }

    fn json_example() -> &'static str {
        r#"{"aftermath_summary":"Word spread through Whiterun that stray wolves chased farmers off Pelagia Farm.","local_actor_memory":"Heard wolves drove farmhands back toward the Whiterun gates.","contract_sender":"Severio Pelagia","contract_title":"Help Needed at Pelagia Farm","contract_body":"Traveler, wolves scattered my herd outside Whiterun. Meet me at the gate before nightfall — 400 septims for your help.","reward_currency":400,"custom_item_name":null,"custom_item_lore":null,"base_archetype_id":"0x00013989","power_multiplier":1.0,"agent_reaction_prompt":"Whiterun locals talk nervously about the wolves near the farms.","authored_quest":null,"skip_sequel_reason":null}"#
    }

    fn validate(&self) -> Result<(), String> {
        if self.0.aftermath_summary.trim().is_empty() {
            return Err("aftermath_summary must not be empty".into());
        }
        if let Some(ref title) = self.0.contract_title
            && title.trim().is_empty()
        {
            return Err("contract_title must not be empty when present".into());
        }
        if let Some(ref body) = self.0.contract_body
            && body.trim().is_empty()
        {
            return Err("contract_body must not be empty when present".into());
        }
        Ok(())
    }
}

#[async_trait]
impl DirectorLlmPort for SkyrimLlmDirectorAdapter {
    async fn synthesize_consequence(
        &self,
        signal: &InboundWorldSignal,
        snapshot: &KnowledgeSnapshot,
        fallback_archetype_id: &str,
    ) -> EngineResult<Option<LlmConsequenceDraft>> {
        let lang_code = self.language_tracker.effective().effective_code;
        let lang_directive = self.language_tracker.prompt_directive();
        let glossary_snippet = domain::glossary::prompt_glossary_snippet(&lang_code);
        let lean_system_prompt = format!(
            "You are the Skyrim Global AI Consequence Director (System). Given a world event, player deed, or completed player quest, \
             synthesize a lore-friendly cascading RPG consequence using high-level semantic handles only. \
             Write courier letters as IMPERSONAL PUBLIC NOTICES / BROADSHEETS distributed to all travelers, mercenaries, and citizens (e.g., 'Всем путникам и наёмникам...', 'Объявление стражи...', 'Public Notice:'). \
             NEVER address the player by personal name and NEVER use 'Dragonborn' — pure informational world bulletin, max 175 chars. \
             For autonomous world developments ('ignored_contract_fallout', 'cascading_aftermath'), NEVER mention player inaction or blame the player ('because of your inaction', 'из-за вашего бездействия'); simply report how events unfolded on their own. Mention the player's actions ONLY when the player actively participated. \
             When prior arc history is provided, DO NOT repeat earlier stages; advance the storyline to the NEXT concrete development. \
             When event_kind is 'player_quest_completed', either populate authored_quest with a QuestBlueprint sequel or explain why in skip_sequel_reason. \
             {lang_directive} {glossary_snippet}"
        );

        let local_names: Vec<String> = snapshot
            .local_actors
            .iter()
            .take(5)
            .map(|a| a.name.clone())
            .collect();

        let npc_stub = NpcProfile {
            id: "global_director".into(),
            name: "World Consequence Director".into(),
            race: "System".into(),
            gender: "Unknown".into(),
            current_location: signal.location_id.clone(),
            factions: vec![],
            traits: vec![],
            base_lore: String::new(),
            player_relationship: 0.0,
            capabilities: vec![],
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
            birthsign: None,
            mood_score: 50,
        };

        let req = LlmRequest {
            npc: npc_stub,
            knowledge: SubgraphView {
                commit_id: String::new(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: vec![],
                edges: vec![],
                grants: vec![],
                reputation: None,
            },
            scene: SceneContext {
                location_id: signal.location_id.clone(),
                game_time_hours: signal.game_time_hours,
                weather: Some("Clear".into()),
                player_activity: None,
                npc_activity: None,
                nearby_npcs: local_names.clone(),
                nearby_items: vec![],
            },
            user_message: {
                let arc_history_str = signal
                    .metadata
                    .get("arc_history")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "none (this is Part 1 of a new storyline)".into());
                let theme_lens = signal
                    .metadata
                    .get("quest_theme_lens")
                    .and_then(|v| v.as_str())
                    .unwrap_or("THEME LENS [Local Adventure]: Focus on a vivid, grounded Skyrim story.");
                format!(
                    "Letter format: Impersonal public bulletin / broadsheet for all travelers and mercenaries (do NOT address any individual player by name; do NOT use 'Dragonborn').\n{theme_lens}\nEvent: [{}] {} in {} ({})\nPrior arc chronology (DO NOT repeat earlier parts; advance forward): {}\nActor: {}\nLocal residents: {}\nRecent local history: {}\nPlayer quest history (vanilla + AI): {}\nBase item FormID to use: {}\nAvailable semantic archetypes for optional extra_directives: {}",
                    signal.event_kind,
                    signal.summary,
                    snapshot.location_name,
                    signal.category,
                    arc_history_str,
                    signal.primary_actor_name.as_deref().unwrap_or("Local figure"),
                    if local_names.is_empty() { "none".into() } else { local_names.join(", ") },
                    if snapshot.recent_facts.is_empty() { "none".into() } else { snapshot.recent_facts.join("; ") },
                    if snapshot.player_quests.is_empty() { "none".into() } else { snapshot.player_quests.join("; ") },
                    fallback_archetype_id,
                    self.archetypes.prompt_menu(),
                )
            },
            system_directives: lean_system_prompt.clone(),
            available_tools: vec![],
            vision_context: None,
            history_messages: vec![],
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: Some(lean_system_prompt),
            conversation_id: None,
        };

        let Ok(exec) = execute_with_contract::<ConsequenceDraftContract>(
            self.llm.as_ref(),
            req,
            2,
            Some(self.debug_cb.as_ref()),
        )
        .await
        else {
            return Ok(None);
        };
        let mut draft = exec.value.0;
        // M26-2 (journal#527): Apply canonical Tamriel glossary normalizer to ConsequenceDirector LLM output.
        let mut glossary_replacements = 0usize;
        let norm_aftermath =
            domain::glossary::normalize_localized_text(&draft.aftermath_summary, &lang_code);
        glossary_replacements += norm_aftermath.replacements;
        draft.aftermath_summary = norm_aftermath.text;
        if let Some(mem) = draft.local_actor_memory.take() {
            let n = domain::glossary::normalize_localized_text(&mem, &lang_code);
            glossary_replacements += n.replacements;
            draft.local_actor_memory = Some(n.text);
        }
        if let Some(title) = draft.contract_title.take() {
            let n = domain::glossary::normalize_localized_text(&title, &lang_code);
            glossary_replacements += n.replacements;
            draft.contract_title = Some(n.text);
        }
        if let Some(body) = draft.contract_body.take() {
            let n = domain::glossary::normalize_localized_text(&body, &lang_code);
            glossary_replacements += n.replacements;
            draft.contract_body = Some(n.text);
        }
        if let Some(rp) = draft.agent_reaction_prompt.take() {
            let n = domain::glossary::normalize_localized_text(&rp, &lang_code);
            glossary_replacements += n.replacements;
            draft.agent_reaction_prompt = Some(n.text);
        }
        if glossary_replacements > 0 {
            self.debug_cb
                .emit(
                    "localization:glossary_applied",
                    serde_json::json!({
                        "source": "consequence_director",
                        "language": lang_code,
                        "signal_id": signal.signal_id,
                        "replacements": glossary_replacements,
                    }),
                )
                .await;
        }
        // Always enforce valid Skyrim hex FormID for base_archetype_id.
        let valid_hex = draft
            .base_archetype_id
            .as_deref()
            .map(|s| s.starts_with("0x") && s.len() >= 6)
            .unwrap_or(false);
        if !valid_hex {
            draft.base_archetype_id = Some(fallback_archetype_id.to_string());
        }
        Ok(Some(draft))
    }
}

/// Adapter 4: Bridges `consequence_engine::DirectorTelemetryPort` to `domain::DebugCallbackPort`
/// and appends every `director:*` decision into `SessionAuditPort` (M20-2).
pub struct SkyrimTelemetryAdapter {
    pub debug_cb: Arc<dyn DebugCallbackPort>,
    pub session_audit: Arc<dyn SessionAuditPort>,
}

#[async_trait]
impl DirectorTelemetryPort for SkyrimTelemetryAdapter {
    async fn emit(&self, event_name: &str, payload: serde_json::Value) {
        if event_name.starts_with("director:") {
            let game_time = payload
                .get("game_time_hours")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let commit_id = payload
                .get("commit_ref")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let corr_id = payload
                .get("consequence_id")
                .or_else(|| payload.get("signal_id"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let _ = self
                .session_audit
                .append(NewAuditRecord {
                    game_time_hours: game_time,
                    commit_id,
                    correlation_id: corr_id,
                    stream_kind: AuditStreamKind::DirectorDecision,
                    source: "consequence_director".into(),
                    summary: format!("{event_name}"),
                    raw_json: payload.to_string(),
                })
                .await;
        }
        self.debug_cb.emit(event_name, payload).await;
    }
}
