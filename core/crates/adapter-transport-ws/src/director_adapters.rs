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
    AclGrant, AclScope, AuditStreamKind, DebugCallbackPort, Envelope, GameCommand, GraphDelta,
    GraphNode, KnowledgeGraphPort, LLMPort, LlmRequest, NewAuditRecord, NodeKind, NpcProfile,
    SceneContext, SessionAuditPort, SubgraphView, WorldPack,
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
}

impl SkyrimGameStreamAdapter {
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
                ..
            } => {
                let cmd = GameCommand::SpawnCourierNote {
                    request_id: Some(format!(
                        "req_courier_{}",
                        &Uuid::new_v4().simple().to_string()[..8]
                    )),
                    quest_id: quest_id.clone(),
                    sender: sender.clone(),
                    title: title.clone(),
                    body: body.clone(),
                    target_location_id: target_location_id.clone(),
                };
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

/// Adapter 3: Bridges `consequence_engine::DirectorLlmPort` to `domain::LLMPort`.
pub struct SkyrimLlmDirectorAdapter {
    pub llm: Arc<dyn LLMPort>,
    pub archetypes: Arc<SkyrimArchetypeRegistry>,
    pub language_tracker: Arc<domain::LanguageTracker>,
}

#[async_trait]
impl DirectorLlmPort for SkyrimLlmDirectorAdapter {
    async fn synthesize_consequence(
        &self,
        signal: &InboundWorldSignal,
        snapshot: &KnowledgeSnapshot,
        fallback_archetype_id: &str,
    ) -> EngineResult<Option<LlmConsequenceDraft>> {
        let recipient_name = snapshot
            .player_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Traveler");

        let lang_directive = self.language_tracker.prompt_directive();
        let system_directives = format!(
            concat!(
                "You are the Skyrim Global AI Consequence Director. Given a world event, player deed, or completed player quest, ",
                "invent a vivid, lore-friendly cascading RPG consequence (aftermath, courier letter, custom item, or multi-stage quest). ",
                "You NEVER use raw engine plumbing — use high-level semantic handles only. ",
                "Respond ONLY with compact JSON matching: ",
                "{{\"aftermath_summary\":\"<1-2 sentences>\",\"local_actor_memory\":\"<1 sentence>\",",
                "\"contract_sender\":\"<NPC or patron name>\",\"contract_title\":\"<short courier letter title>\",",
                "\"contract_body\":\"<1-2 concise sentences, max 175 characters, addressed directly to the recipient by their character name; NEVER call them 'Dragonborn' unless their name is Dragonborn>\",\"reward_currency\":650,",
                "\"custom_item_name\":\"<unique legendary Skyrim weapon/item name>\",\"custom_item_lore\":\"<1 sentence>\",",
                "\"base_archetype_id\":\"<keep provided hex FormID>\",\"power_multiplier\":1.65,",
                "\"agent_reaction_prompt\":\"<1 sentence directing local NPCs how to react>\",",
                "\"authored_quest\":null,\"skip_sequel_reason\":null}}. ",
                "[EXPERIMENTAL QUEST SEQUELS]: When event_kind is 'player_quest_completed', examine the player's quest history and decide whether a narrative sequel makes sense. ",
                "If the quest is already neatly concluded and needs no sequel, set \"skip_sequel_reason\" to a short explanation and leave \"authored_quest\":null. ",
                "If a compelling sequel fits, you may populate \"authored_quest\" with a declarative QuestBlueprint (quest_id, title, summary, issuer_name, location_id, activation: {{\"trigger\":\"on_read_letter\",\"letter_id\":\"...\"}} or {{\"trigger\":\"on_talk_to_npc\",\"npc_id\":\"...\"}}, opening_directives, stages, failure_rules, on_success, on_failure). ",
                "{} ",
                "No markdown fences."
            ),
            lang_directive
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
            user_message: format!(
                "Recipient (player character name): {}\nAddress the courier letter directly to {} by name (do NOT use 'Dragonborn').\nEvent: [{}] {} in {} ({})\nActor: {}\nLocal residents: {}\nRecent local history: {}\nPlayer quest history (vanilla + AI): {}\nBase item FormID to use: {}\nAvailable semantic archetypes for optional extra_directives: {}",
                recipient_name,
                recipient_name,
                signal.event_kind,
                signal.summary,
                snapshot.location_name,
                signal.category,
                signal.primary_actor_name.as_deref().unwrap_or("Local figure"),
                if local_names.is_empty() { "none".into() } else { local_names.join(", ") },
                if snapshot.recent_facts.is_empty() { "none".into() } else { snapshot.recent_facts.join("; ") },
                if snapshot.player_quests.is_empty() { "none".into() } else { snapshot.player_quests.join("; ") },
                fallback_archetype_id,
                self.archetypes.prompt_menu(),
            ),
            system_directives,
            available_tools: vec![],
            vision_context: None,
            turn_messages: vec![],
            state_augmentation: String::new(),
            rendered_system_prompt: None,
        };

        let Ok(resp) = self.llm.generate(req).await else {
            return Ok(None);
        };
        let trimmed = resp
            .reply_text
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let Ok(mut draft) = serde_json::from_str::<LlmConsequenceDraft>(trimmed) else {
            return Ok(None);
        };
        if draft.aftermath_summary.trim().is_empty() {
            return Ok(None);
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
