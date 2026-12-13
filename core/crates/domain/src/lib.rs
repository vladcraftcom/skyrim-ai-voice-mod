pub mod error;
pub mod escalation;
pub mod memory;
pub mod model;
pub mod orchestrator;
pub mod perception;
pub mod ports;
pub mod protocol;
pub mod quest_templates;
pub mod rumor;
pub mod simulation;
pub mod world_pack;

pub use error::{DomainError, DomainResult};
pub use escalation::{ReputationEscalationConfig, ReputationEscalationEngine};
pub use memory::{
    GatekeeperOutcome, MAX_TURN_RELATIONSHIP_DELTA, MemoryExtractionInput, MemoryExtractorPort,
    MemoryGatekeeper, MemoryProposal, RuleBasedMemoryExtractor,
};
pub use model::*;
pub use orchestrator::{
    AgentOrchestrator, BanterOutcome, PrewarmedContext, TurnOutcome, parse_interact_narration,
};
pub use perception::{
    DEFAULT_PERCEPTION_TTL_MS, HeardSignal, LivePerceptionStore, NpcLiveAwareness, SeenEntity,
};
pub use ports::*;
pub use protocol::{Envelope, GameCommand, GameEvent, InputMode};
pub use quest_templates::{
    ActiveTemplateQuest, QuestTemplateEngine, QuestTemplateKind, QuestTemplateRequest,
    QuestTransition, TemplateQuestStatus,
};
pub use rumor::GraphDistancePropagator;
pub use simulation::{DefaultWorldSimulationEngine, OFFLINE_EVENT_ARCHETYPES, run_gossip_tick};
pub use world_pack::{QuestBlastRadiusMapping, WorldPack};

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::{HashMap, HashSet};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    // --- In-memory test double for KnowledgeGraphPort ---
    struct InMemoryKg {
        world_pack: Arc<WorldPack>,
        propagator: Arc<dyn PropagationPolicyPort>,
        state: Mutex<KgState>,
    }

    impl InMemoryKg {
        fn new(world_pack: Arc<WorldPack>) -> Self {
            Self {
                world_pack,
                propagator: Arc::new(GraphDistancePropagator),
                state: Mutex::new(KgState::default()),
            }
        }
    }

    #[derive(Default)]
    struct KgState {
        head: Option<CommitId>,
        commits: Vec<CommitRecord>,
        deltas_by_commit: HashMap<CommitId, Vec<GraphDelta>>,
        parent_by_commit: HashMap<CommitId, Option<CommitId>>,
    }

    impl KgState {
        fn materialize(&self, commit_id: &CommitId) -> DomainResult<Materialized> {
            if !self.parent_by_commit.contains_key(commit_id) {
                return Err(DomainError::CommitNotFound(commit_id.clone()));
            }
            let mut chain = Vec::new();
            let mut cur = Some(commit_id.clone());
            while let Some(cid) = cur {
                chain.push(cid.clone());
                cur = self.parent_by_commit.get(&cid).cloned().flatten();
            }
            chain.reverse();

            let mut mat = Materialized::default();
            for cid in chain {
                if let Some(deltas) = self.deltas_by_commit.get(&cid) {
                    for d in deltas {
                        match d {
                            GraphDelta::UpsertNode(n) => {
                                mat.nodes.insert(n.id.clone(), n.clone());
                            }
                            GraphDelta::UpsertEdge(e) => {
                                mat.edges.push(e.clone());
                            }
                            GraphDelta::UpsertNpc(npc) => {
                                mat.npcs.insert(npc.id.clone(), npc.clone());
                            }
                            GraphDelta::GrantAcl(g) => {
                                mat.grants.push(g.clone());
                            }
                            GraphDelta::RecordWorldEvent(ev) => {
                                mat.events.push(ev.clone());
                            }
                            GraphDelta::AddMemorySummary(m) => {
                                mat.nodes.insert(
                                    m.id.clone(),
                                    GraphNode {
                                        id: m.id.clone(),
                                        kind: NodeKind::MemorySummary,
                                        label: "memory_summary".into(),
                                        summary: m.summary.clone(),
                                        game_time: m.game_time,
                                        metadata: HashMap::new(),
                                    },
                                );
                            }
                            GraphDelta::UpdateRelationship(r) => {
                                if let Some(npc) = mat.npcs.get_mut(&r.npc_id) {
                                    npc.player_relationship =
                                        (npc.player_relationship + r.delta).clamp(-100.0, 100.0);
                                    if let Some(t) = &r.add_trait
                                        && !npc.traits.contains(t)
                                    {
                                        npc.traits.push(t.clone());
                                    }
                                }
                            }
                            GraphDelta::AddPendingAftermath(a) => {
                                mat.aftermath.insert(a.id.clone(), a.clone());
                            }
                            GraphDelta::MarkAftermathMaterialized { aftermath_id, .. } => {
                                if let Some(a) = mat.aftermath.get_mut(aftermath_id) {
                                    a.materialized = true;
                                }
                            }
                            GraphDelta::UpsertQuest(q) => {
                                mat.quests.insert(q.id.clone(), q.clone());
                            }
                            GraphDelta::RecordEscalation(key) => {
                                mat.escalations.insert(key.clone());
                            }
                            GraphDelta::MarkActorDead { actor_id, .. } => {
                                if let Some(npc) = mat.npcs.get_mut(actor_id) {
                                    npc.is_dead = true;
                                }
                                if let Some(node) = mat.nodes.get_mut(actor_id) {
                                    node.metadata
                                        .insert("is_dead".into(), serde_json::json!(true));
                                }
                            }
                            GraphDelta::MarkPlayerDead { .. } => {
                                mat.player_dead = true;
                            }
                        }
                    }
                }
            }
            Ok(mat)
        }
    }

    #[derive(Default)]
    struct Materialized {
        nodes: HashMap<EntityId, GraphNode>,
        edges: Vec<GraphEdge>,
        npcs: HashMap<EntityId, NpcProfile>,
        grants: Vec<AclGrant>,
        events: Vec<WorldEvent>,
        aftermath: HashMap<EntityId, PendingWorldAftermath>,
        quests: HashMap<EntityId, DynamicQuest>,
        escalations: HashSet<EscalationKey>,
        player_dead: bool,
    }

    #[async_trait]
    impl KnowledgeGraphPort for InMemoryKg {
        async fn init_from_world_pack(
            &self,
            world_pack: &WorldPack,
            game_time: f64,
        ) -> DomainResult<CommitId> {
            world_pack.validate()?;
            let mut deltas = Vec::new();
            for npc in &world_pack.npcs {
                deltas.push(GraphDelta::UpsertNpc(npc.clone()));
            }
            for lore in &world_pack.global_lore {
                deltas.push(GraphDelta::UpsertNode(lore.clone()));
                deltas.push(GraphDelta::GrantAcl(AclGrant {
                    node_id: lore.id.clone(),
                    scope: AclScope::Global,
                    known_since_game_time: game_time,
                    certainty: 1.0,
                    distortion_note: None,
                }));
            }
            let cid = new_commit_id();
            let mut st = self.state.lock().unwrap();
            st.head = Some(cid.clone());
            st.parent_by_commit.insert(cid.clone(), None);
            st.deltas_by_commit.insert(cid.clone(), deltas);
            st.commits.push(CommitRecord {
                commit_id: cid.clone(),
                parent_id: None,
                save_label: Some("new_game".into()),
                game_time,
                created_at: "test".into(),
                summary: "Init WorldPack".into(),
            });
            Ok(cid)
        }

        async fn append_commit(
            &self,
            parent: &CommitId,
            game_time: f64,
            summary: String,
            save_label: Option<String>,
            deltas: Vec<GraphDelta>,
        ) -> DomainResult<CommitId> {
            let cid = new_commit_id();
            let mut st = self.state.lock().unwrap();
            if !st.parent_by_commit.contains_key(parent) {
                return Err(DomainError::CommitNotFound(parent.clone()));
            }
            st.parent_by_commit.insert(cid.clone(), Some(parent.clone()));
            st.deltas_by_commit.insert(cid.clone(), deltas);
            st.head = Some(cid.clone());
            st.commits.push(CommitRecord {
                commit_id: cid.clone(),
                parent_id: Some(parent.clone()),
                save_label,
                game_time,
                created_at: "test".into(),
                summary,
            });
            Ok(cid)
        }

        async fn head(&self) -> DomainResult<Option<CommitId>> {
            Ok(self.state.lock().unwrap().head.clone())
        }

        async fn checkout(&self, commit_id: &CommitId) -> DomainResult<CommitRecord> {
            let mut st = self.state.lock().unwrap();
            let rec = st
                .commits
                .iter()
                .find(|c| &c.commit_id == commit_id)
                .cloned()
                .ok_or_else(|| DomainError::CommitNotFound(commit_id.clone()))?;
            st.head = Some(commit_id.clone());
            Ok(rec)
        }

        async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
            Ok(self.state.lock().unwrap().commits.clone())
        }

        async fn query_full(&self, commit_id: &CommitId) -> DomainResult<SubgraphView> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            Ok(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: None,
                npc_profile: None,
                nodes: mat.nodes.into_values().collect(),
                edges: mat.edges,
                grants: mat.grants,
                reputation: None,
            })
        }

        async fn query_for_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
            current_game_time: f64,
        ) -> DomainResult<SubgraphView> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            let npc = mat
                .npcs
                .get(npc_id)
                .cloned()
                .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
            let factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();

            // P-3 + INV-1 + INV-2: read-time evaluation of WorldEvents + 4-layer reputation.
            let (dynamic_grants, reputation) = self.propagator.evaluate_for_npc(
                &self.world_pack,
                &npc,
                &mat.events,
                current_game_time,
            );

            // Exclude WorldEvent IDs from static grants so read-time evaluation is authoritative.
            let event_ids: HashSet<&str> = mat.events.iter().map(|e| e.id.as_str()).collect();
            let mut visible_grants: Vec<AclGrant> = mat
                .grants
                .into_iter()
                .filter(|g| !event_ids.contains(g.node_id.as_str()))
                .filter(|g| match &g.scope {
                    AclScope::Global => true,
                    AclScope::Npc(id) => id == &npc.id,
                    AclScope::Location(loc) => loc == &npc.current_location,
                    AclScope::Faction(f) => factions.contains(f.as_str()),
                })
                .collect();
            visible_grants.extend(dynamic_grants);

            let visible_ids: HashSet<&str> = visible_grants
                .iter()
                .map(|g| g.node_id.as_str())
                .collect();

            let nodes = mat
                .nodes
                .into_values()
                .filter(|n| visible_ids.contains(n.id.as_str()))
                .collect();

            let mut edges = mat.edges;
            let blast_edges = self.propagator.compute_blast_radius_edges(
                &self.world_pack,
                &mat.events,
                current_game_time,
            );
            edges.extend(
                blast_edges
                    .into_iter()
                    .filter(|e| visible_ids.contains(e.from.as_str())),
            );

            Ok(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: Some(npc.id.clone()),
                npc_profile: Some(npc),
                nodes,
                edges,
                grants: visible_grants,
                reputation: Some(reputation),
            })
        }

        async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.events)
        }

        async fn list_pending_aftermath(
            &self,
            commit_id: &CommitId,
        ) -> DomainResult<Vec<PendingWorldAftermath>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.aftermath.into_values().collect())
        }

        async fn list_quests(&self, commit_id: &CommitId) -> DomainResult<Vec<DynamicQuest>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.quests.into_values().collect())
        }

        async fn list_triggered_escalations(
            &self,
            commit_id: &CommitId,
        ) -> DomainResult<HashSet<EscalationKey>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.escalations)
        }

        async fn get_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
        ) -> DomainResult<Option<NpcProfile>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.npcs.get(npc_id).cloned())
        }

        async fn is_player_dead(&self, commit_id: &CommitId) -> DomainResult<bool> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.player_dead)
        }
    }

    struct MockLlm {
        seen_node_counts: Mutex<HashMap<EntityId, usize>>,
    }

    #[async_trait]
    impl LLMPort for MockLlm {
        async fn generate(&self, request: LlmRequest) -> DomainResult<LlmResponse> {
            self.seen_node_counts
                .lock()
                .unwrap()
                .insert(request.npc.id.clone(), request.knowledge.nodes.len());

            let mut tool_calls = Vec::new();
            if request.user_message.contains("drop") || request.user_message.contains("Golden Claw")
            {
                tool_calls.push(ToolCall {
                    id: "tc_1".into(),
                    name: "give_currency".into(),
                    arguments: serde_json::json!({ "amount": 50 }),
                });
            }

            Ok(LlmResponse {
                reply_text: format!(
                    "{} responds (knows {} facts)",
                    request.npc.name,
                    request.knowledge.nodes.len()
                ),
                tool_calls,
                relationship_delta: Some(5.0),
                new_trait: Some("trusts_player".into()),
            })
        }
    }

    struct MockTts;

    #[async_trait]
    impl TTSPort for MockTts {
        fn resolve_voice_profile(&self, npc: &NpcProfile) -> VoiceProfile {
            VoiceProfile {
                voice_id: format!("{}_{}", npc.race.to_lowercase(), npc.gender.to_lowercase()),
                race: npc.race.clone(),
                gender: npc.gender.clone(),
                pitch: 1.0,
                clone_reference_path: None,
            }
        }

        async fn synthesize(&self, text: &str, profile: &VoiceProfile) -> DomainResult<TtsResult> {
            Ok(TtsResult {
                audio_path: None,
                duration_ms: (text.len() as u64 * 40).max(500),
                voice_profile: profile.clone(),
            })
        }
    }

    struct MockMcp;

    #[async_trait]
    impl WorldActionMCPPort for MockMcp {
        fn eligible_tools(&self, npc: &NpcProfile, _scene: &SceneContext) -> Vec<ToolDefinition> {
            npc.capabilities
                .iter()
                .map(|cap| ToolDefinition {
                    name: cap.clone(),
                    description: format!("World action {cap}"),
                    parameters_schema: serde_json::json!({ "type": "object" }),
                })
                .collect()
        }

        async fn validate_and_translate(
            &self,
            npc: &NpcProfile,
            _scene: &SceneContext,
            call: &ToolCall,
        ) -> DomainResult<GameCommand> {
            if !npc.capabilities.contains(&call.name) {
                return Err(DomainError::ActionRejected(format!(
                    "{} cannot invoke {}",
                    npc.id, call.name
                )));
            }
            Ok(GameCommand::ExecuteWorldAction {
                request_id: call.id.clone(),
                npc_id: npc.id.clone(),
                tool_name: call.name.clone(),
                args: call.arguments.clone(),
            })
        }
    }

    /// Env-gated HTTP callback emitter used in Debug Pipeline tests when MULTITOOL_DEBUG_MODE=1.
    struct EnvDebugCallback {
        recorded: Mutex<Vec<String>>,
    }

    impl EnvDebugCallback {
        fn new() -> Self {
            Self {
                recorded: Mutex::new(Vec::new()),
            }
        }

        fn post_if_enabled(label: &str, payload: &serde_json::Value) {
            if std::env::var("MULTITOOL_DEBUG_MODE").ok().as_deref() != Some("1") {
                return;
            }
            let Ok(url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
                return;
            };
            let Some(rest) = url.strip_prefix("http://") else {
                return;
            };
            let Some((host_port, path)) = rest.split_once('/') else {
                return;
            };
            let body = serde_json::json!({
                "uuid": Uuid::new_v4().to_string(),
                "type": "notification",
                "label": label,
                "text": payload.to_string(),
            })
            .to_string();
            if let Ok(mut stream) = TcpStream::connect(host_port) {
                let req = format!(
                    "POST /{path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(req.as_bytes());
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf);
            }
        }
    }

    #[async_trait]
    impl DebugCallbackPort for EnvDebugCallback {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
            self.recorded.lock().unwrap().push(label.to_string());
            Self::post_if_enabled(label, &payload);
        }
    }

    fn make_npc(
        id: &str,
        name: &str,
        loc: &str,
        factions: Vec<&str>,
        rel: f32,
        caps: Vec<&str>,
    ) -> NpcProfile {
        NpcProfile {
            id: id.into(),
            name: name.into(),
            race: "Nord".into(),
            gender: "Male".into(),
            current_location: loc.into(),
            factions: factions.into_iter().map(Into::into).collect(),
            traits: vec!["loyal".into()],
            base_lore: format!("{name} from {loc}."),
            player_relationship: rel,
            capabilities: caps.into_iter().map(Into::into).collect(),
            voice_profile: None,
            backstory: String::new(),
            motivations: vec![],
            values_and_taboos: vec![],
            speech_style: String::new(),
            social_links: vec![],
            knowledge_boundaries: vec![],
            quest_archetypes: vec![],
            is_dead: false,
        }
    }

    fn sample_skyrim_world() -> WorldPack {
        WorldPack {
            game_id: "skyrim".into(),
            name: "Skyrim Starter".into(),
            version: "0.2.0".into(),
            locations: vec![
                Location {
                    id: "whiterun".into(),
                    name: "Whiterun".into(),
                    tier: SettlementTier::MajorCity,
                },
                Location {
                    id: "riverwood".into(),
                    name: "Riverwood".into(),
                    tier: SettlementTier::Town,
                },
                Location {
                    id: "helgen".into(),
                    name: "Helgen".into(),
                    tier: SettlementTier::Town,
                },
                Location {
                    id: "rorikstead".into(),
                    name: "Rorikstead".into(),
                    tier: SettlementTier::RemoteVillage,
                },
                Location {
                    id: "riften".into(),
                    name: "Riften".into(),
                    tier: SettlementTier::MajorCity,
                },
            ],
            roads: vec![
                RoadEdge {
                    from: "whiterun".into(),
                    to: "riverwood".into(),
                    travel_hours: 4.0,
                },
                RoadEdge {
                    from: "riverwood".into(),
                    to: "helgen".into(),
                    travel_hours: 3.0,
                },
                RoadEdge {
                    from: "whiterun".into(),
                    to: "rorikstead".into(),
                    travel_hours: 12.0,
                },
                RoadEdge {
                    from: "helgen".into(),
                    to: "riften".into(),
                    travel_hours: 16.0,
                },
            ],
            factions: vec![Faction {
                id: "stormcloaks".into(),
                name: "Stormcloaks".into(),
                internal_spread_hours: 3.0,
            }],
            npcs: vec![
                make_npc(
                    "ralof",
                    "Ralof",
                    "riverwood",
                    vec!["stormcloaks"],
                    10.0,
                    vec!["give_currency", "follow_player"],
                ),
                make_npc("gerdur", "Gerdur", "riverwood", vec![], 5.0, vec![]),
                make_npc("whiterun_guard", "Whiterun Guard", "whiterun", vec![], 0.0, vec![]),
                make_npc("helgen_guard", "Helgen Guard", "helgen", vec![], 0.0, vec![]),
                make_npc("rorik_farmer", "Ennis", "rorikstead", vec![], 0.0, vec![]),
                make_npc("brynjolf", "Brynjolf", "riften", vec![], 0.0, vec![]),
            ],
            global_lore: vec![GraphNode {
                id: "lore_civil_war".into(),
                kind: NodeKind::Lore,
                label: "Skyrim Civil War".into(),
                summary: "Stormcloaks and Empire are at war.".into(),
                game_time: 0.0,
                metadata: HashMap::new(),
            }],
            supported_tools: vec!["give_currency".into(), "follow_player".into()],
            quest_mappings: vec![],
        }
    }

    #[test]
    fn rumor_reaches_town_faster_than_remote_village() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let event = WorldEvent {
            id: "ev_dragon".into(),
            event_kind: "dragon_slain".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Player slew Mirmulnir outside Whiterun.".into(),
            significance: 1.0,
            perception_radius_meters: 100.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: 40.0,
            witnesses: vec!["whiterun_guard".into()],
            involved_factions: vec![],
        };

        // After 4 hours: Riverwood reached (4 * 1.0 * 0.7 = 2.8h), Rorikstead NOT reached (12 * 1.8 * 0.7 = 15.12h).
        let grants_4h = prop.compute_new_grants(&wp, &[event.clone()], &[], 14.0);
        let locs_4h: HashSet<_> = grants_4h
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.as_str()),
                _ => None,
            })
            .collect();
        assert!(locs_4h.contains("whiterun"));
        assert!(locs_4h.contains("riverwood"));
        assert!(!locs_4h.contains("rorikstead"));

        // After 20 hours: Rorikstead finally hears the rumor.
        let grants_20h = prop.compute_new_grants(&wp, &[event], &grants_4h, 30.0);
        assert!(grants_20h
            .iter()
            .any(|g| g.scope == AclScope::Location("rorikstead".into())));
    }

    #[test]
    fn inv1_zero_witness_silence_grants_nothing_and_shifts_zero_reputation() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let silent_crime = WorldEvent {
            id: "ev_silent_theft".into(),
            event_kind: "theft".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 10.0,
            summary: "Player stole a diamond unseen in Whiterun.".into(),
            significance: 0.9,
            perception_radius_meters: 15.0,
            perception_channel: PerceptionChannel::DetectionOnly,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: -50.0,
            witnesses: vec![], // INV-1: zero witnesses!
            involved_factions: vec!["stormcloaks".into()],
        };

        // Even 200 hours later, ZERO grants, ZERO blast_radius edges, ZERO reputation change for ALL NPCs.
        assert!(prop
            .compute_new_grants(&wp, &[silent_crime.clone()], &[], 210.0)
            .is_empty());
        assert!(prop
            .compute_blast_radius_edges(&wp, &[silent_crime.clone()], 210.0)
            .is_empty());

        for npc in &wp.npcs {
            let (grants, rep) = prop.evaluate_for_npc(&wp, npc, &[silent_crime.clone()], 210.0);
            assert!(grants.is_empty(), "NPC {} must not know silent crime", npc.id);
            assert_eq!(rep.personal, npc.player_relationship);
            assert_eq!(rep.local, 0.0);
            assert_eq!(rep.global, 0.0);
            assert!(rep.factions.values().all(|&v| v == 0.0));
        }
    }

    #[test]
    fn p2_max_hops_zero_impacts_whiterun_only_never_leaks_to_helgen_or_riften() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let guard_kill = WorldEvent {
            id: "ev_guard_kill".into(),
            event_kind: "murder".into(),
            actor_id: "player".into(),
            location_id: "whiterun".into(),
            game_time: 5.0,
            summary: "Player killed a Whiterun guard in the market.".into(),
            significance: 0.9,
            perception_radius_meters: 30.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::MaxHops(0),
            reputation_delta: -35.0,
            witnesses: vec!["whiterun_guard".into()],
            involved_factions: vec![],
        };

        let whiterun_npc = wp.npcs.iter().find(|n| n.id == "whiterun_guard").unwrap();
        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();

        // Immediately at t=5.0: Whiterun local reputation drops.
        let (w_grants, w_rep) = prop.evaluate_for_npc(&wp, whiterun_npc, &[guard_kill.clone()], 5.0);
        assert!(!w_grants.is_empty());
        assert_eq!(w_rep.local, -35.0);
        assert_eq!(w_rep.global, 0.0); // Not Unbounded!

        // Even 100 hours later (t=105.0): Helgen and Riften know NOTHING.
        let (h_grants, h_rep) = prop.evaluate_for_npc(&wp, helgen_npc, &[guard_kill.clone()], 105.0);
        assert!(h_grants.is_empty());
        assert_eq!(h_rep.local, 0.0);
        assert_eq!(h_rep.global, 0.0);

        let (r_grants, r_rep) = prop.evaluate_for_npc(&wp, riften_npc, &[guard_kill.clone()], 105.0);
        assert!(r_grants.is_empty());
        assert_eq!(r_rep.local, 0.0);
        assert_eq!(r_rep.global, 0.0);

        // City-centric blast_radius edge connects ONLY to whiterun!
        let br_edges: Vec<_> = prop
            .compute_blast_radius_edges(&wp, &[guard_kill], 105.0)
            .into_iter()
            .filter(|e| e.relation == EDGE_BLAST_RADIUS)
            .collect();
        assert_eq!(br_edges.len(), 1);
        assert_eq!(br_edges[0].to, "whiterun");
    }

    #[test]
    fn inv2_unbounded_empire_invasion_propagates_and_updates_global_rep_when_heard() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let invasion = WorldEvent {
            id: "ev_empire_invasion".into(),
            event_kind: "empire_invasion".into(),
            actor_id: "empire".into(),
            location_id: "helgen".into(),
            game_time: 10.0,
            summary: "Imperial Legion marched through Helgen!".into(),
            significance: 1.0,
            perception_radius_meters: 150.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: PropagationRadius::Unbounded,
            reputation_delta: -50.0,
            witnesses: vec!["helgen_guard".into()],
            involved_factions: vec![],
        };

        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();

        // At t=10.0: Helgen knows immediately; Riften has NOT heard yet (global == 0.0).
        let (_, h_rep_0) = prop.evaluate_for_npc(&wp, helgen_npc, &[invasion.clone()], 10.0);
        assert_eq!(h_rep_0.global, -50.0);

        let (r_grants_0, r_rep_0) = prop.evaluate_for_npc(&wp, riften_npc, &[invasion.clone()], 10.0);
        assert!(r_grants_0.is_empty());
        assert_eq!(r_rep_0.global, 0.0);

        // At t=40.0 (+30h): wave has reached Riften (16 * 0.75 * 0.7 = 8.4h) -> global rep updates!
        let (r_grants_30, r_rep_30) = prop.evaluate_for_npc(&wp, riften_npc, &[invasion.clone()], 40.0);
        assert!(!r_grants_30.is_empty());
        assert!(r_rep_30.global < 0.0);

        // Settlement-centric blast_radius edges link invasion to ALL 5 settlements (cities + towns + villages).
        let br_targets: HashSet<_> = prop
            .compute_blast_radius_edges(&wp, &[invasion], 40.0)
            .into_iter()
            .filter(|e| e.relation == EDGE_BLAST_RADIUS)
            .map(|e| e.to)
            .collect();
        assert_eq!(br_targets.len(), 5);
        assert!(br_targets.contains("helgen"));
        assert!(br_targets.contains("riverwood"));
        assert!(br_targets.contains("whiterun"));
        assert!(br_targets.contains("rorikstead"));
        assert!(br_targets.contains("riften"));
    }

    #[test]
    fn p2_private_dialogue_witnesses_only_visible_exclusively_to_witnesses() {
        let wp = sample_skyrim_world();
        let prop = GraphDistancePropagator;
        let private_talk = WorldEvent {
            id: "ev_private_chat".into(),
            event_kind: "dialogue".into(),
            actor_id: "player".into(),
            location_id: "riverwood".into(),
            game_time: 12.0,
            summary: "Player whispered a secret plan to Ralof.".into(),
            significance: 0.4,
            perception_radius_meters: 10.0,
            perception_channel: PerceptionChannel::Hearing,
            propagation_radius: PropagationRadius::WitnessesOnly,
            reputation_delta: 15.0,
            witnesses: vec!["ralof".into()],
            involved_factions: vec![],
        };

        let ralof = wp.npcs.iter().find(|n| n.id == "ralof").unwrap();
        let gerdur = wp.npcs.iter().find(|n| n.id == "gerdur").unwrap(); // Same town (Riverwood)!

        let (ralof_grants, ralof_rep) =
            prop.evaluate_for_npc(&wp, ralof, &[private_talk.clone()], 112.0);
        assert_eq!(ralof_grants.len(), 1);
        assert_eq!(ralof_grants[0].certainty, 1.0);
        assert_eq!(ralof_rep.personal, 25.0); // 10.0 base + 15.0
        assert_eq!(ralof_rep.local, 0.0);

        // Gerdur in the SAME town (Riverwood) knows NOTHING even 100 hours later!
        let (gerdur_grants, gerdur_rep) =
            prop.evaluate_for_npc(&wp, gerdur, &[private_talk.clone()], 112.0);
        assert!(gerdur_grants.is_empty());
        assert_eq!(gerdur_rep.personal, 5.0);
        assert_eq!(gerdur_rep.local, 0.0);

        // Zero city blast_radius edges; only 1 witnessed_by edge to ralof.
        let edges = prop.compute_blast_radius_edges(&wp, &[private_talk], 112.0);
        assert!(edges.iter().all(|e| e.relation == EDGE_WITNESSED_BY));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to, "ralof");
    }

    #[test]
    fn interact_parser_detects_physical_action_hints() {
        let parsed = parse_interact_narration("I place the Golden Claw on the counter");
        assert_eq!(parsed.verb_hint, "transfer_or_place_item");
    }

    #[tokio::test]
    async fn full_mocked_pipeline_prewarm_acl_mcp_and_group_no_hivemind() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::new(wp.clone()));
        let llm = Arc::new(MockLlm {
            seen_node_counts: Mutex::new(HashMap::new()),
        });
        let cb = Arc::new(EnvDebugCallback::new());

        let orch = AgentOrchestrator::new(
            wp.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            llm.clone(),
            Arc::new(MockTts),
            Arc::new(MockMcp),
        )
        .with_debug_callback(cb.clone())
        .with_summarize_every_turns(1);

        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // Record a witnessed dragon event at Whiterun at t=10h.
        let c1 = orch
            .record_world_event(
                &root,
                WorldEvent {
                    id: "ev_dragon".into(),
                    event_kind: "dragon_slain".into(),
                    actor_id: "player".into(),
                    location_id: "whiterun".into(),
                    game_time: 10.0,
                    summary: "Dragon slain at Whiterun!".into(),
                    significance: 1.0,
                    perception_radius_meters: 100.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::Unbounded,
                    reputation_delta: 40.0,
                    witnesses: vec!["whiterun_guard".into()],
                    involved_factions: vec!["stormcloaks".into()],
                },
            )
            .await
            .unwrap();

        // Advance time to t=14h -> news reaches Riverwood (Ralof) & Stormcloaks, NOT Rorikstead (Ennis).
        let (c2, grants) = orch.advance_time_and_propagate(&c1, 14.0).await.unwrap();
        assert!(!grants.is_empty());

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 14.0,
            player_activity: Some("standing".into()),
            npc_activity: Some("talking".into()),
            nearby_npcs: vec!["ralof".into(), "rorik_farmer".into()],
            nearby_items: vec!["Golden Claw".into()],
        };

        // Pre-warm dialogue for Ralof (evaluates 4-layer reputation + emits reputation:evaluated).
        let prewarm = orch
            .prewarm_dialogue(&c2, &"ralof".into(), &scene)
            .await
            .unwrap();
        assert_eq!(prewarm.eligible_tools.len(), 2);
        let rep = prewarm.knowledge.reputation.as_ref().unwrap();
        assert!(rep.local > 0.0);
        assert!(rep.global > 0.0);

        // Interact turn with Ralof -> uses prewarm, triggers MCP give_currency, updates relationship & summary.
        let out = orch
            .handle_player_input(
                &c2,
                &"ralof".into(),
                "I place the Golden Claw on the table",
                InputMode::Interact,
                &scene,
            )
            .await
            .unwrap();
        assert!(out.used_prewarm);
        assert!(out
            .commands
            .iter()
            .any(|c| matches!(c, GameCommand::ExecuteWorldAction { tool_name, .. } if tool_name == "give_currency")));

        // Verify anti-hivemind in group turn: Ralof knows ev_dragon + turns; Ennis in Rorikstead knows ONLY global lore!
        let group = orch
            .handle_group_turn(
                &out.new_commit_id,
                &["ralof".into(), "rorik_farmer".into()],
                "Heard any news?",
                &scene,
            )
            .await
            .unwrap();
        assert_eq!(group.len(), 2);
        let counts = llm.seen_node_counts.lock().unwrap();
        assert!(counts["ralof"] > counts["rorik_farmer"]);
        assert_eq!(counts["rorik_farmer"], 1); // Only global lore_civil_war!

        // Verify planned callbacks fired in sequence (including M2 reputation:evaluated).
        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"rumor:propagated".to_string()));
        assert!(labels.contains(&"reputation:evaluated".to_string()));
        assert!(labels.contains(&"pipeline:prewarm_ready".to_string()));
        assert!(labels.contains(&"mcp:action_dispatched".to_string()));
    }

    #[tokio::test]
    async fn p4_memory_gatekeeper_enforces_hard_acl_ceiling_clamp_and_dedup() {
        let cb = EnvDebugCallback::new();
        let extractor = RuleBasedMemoryExtractor;
        let input = MemoryExtractionInput {
            npc_id: "ralof".into(),
            npc_name: "Ralof".into(),
            speaker_text: "I promise to protect Riverwood!".into(),
            npc_reply: "I'll hold you to that, friend.".into(),
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: Some("Clear".into()),
                game_time_hours: 15.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec!["gerdur".into()],
                nearby_items: vec![],
            },
            game_time: 15.0,
        };
        let mut proposals = extractor.extract(&input).await.unwrap();
        assert!(proposals.len() >= 3);

        // Adversarial/buggy LLM tries to leak a secret globally, grant to distant NPC, and shift rep by +99.
        proposals.push(MemoryProposal::PersonalFact {
            summary: "Ralof suspects the player is secretly a Thalmor spy.".into(),
            subject_id: Some("player".into()),
            importance: 0.9,
            requested_scopes: vec![
                AclScope::Global,
                AclScope::Location("whiterun".into()),
                AclScope::Faction("stormcloaks".into()),
                AclScope::Npc("brynjolf".into()), // NOT a physical witness!
            ],
        });
        proposals.push(MemoryProposal::RelationshipShift {
            delta: 99.0,
            reason: "Hallucinated devotion".into(),
            add_trait: None,
        });
        // Duplicate of the promise summary (different casing/whitespace)
        proposals.push(MemoryProposal::PersonalFact {
            summary: "  player made a promise to ralof: \"i promise to protect riverwood!\"  ".into(),
            subject_id: Some("player".into()),
            importance: 0.8,
            requested_scopes: vec![],
        });

        let existing = HashSet::new();
        let outcome = MemoryGatekeeper::validate_and_emit(
            &"ralof".into(),
            &["gerdur".into()],
            15.0,
            &proposals,
            &existing,
            &cb,
        )
        .await;

        // All 4 unauthorized scopes rejected!
        assert_eq!(outcome.rejected_scopes, 4);
        // 1 duplicate dropped!
        assert_eq!(outcome.deduplicated_count, 1);
        // +99.0 shift clamped to +10.0!
        assert_eq!(outcome.clamped_shifts, 1);

        // Verify EVERY GrantAcl in deltas is strictly Npc("ralof") or Npc("gerdur").
        for d in &outcome.deltas {
            if let GraphDelta::GrantAcl(g) = d {
                match &g.scope {
                    AclScope::Npc(id) => assert!(id == "ralof" || id == "gerdur"),
                    other => panic!("Gatekeeper leaked unauthorized scope: {other:?}"),
                }
            }
            if let GraphDelta::UpdateRelationship(r) = d {
                assert!(r.delta.abs() <= MAX_TURN_RELATIONSHIP_DELTA);
            }
        }

        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"memory:proposed".to_string()));
        assert!(labels.contains(&"memory:committed".to_string()));
    }

    #[tokio::test]
    async fn m3_reputation_threshold_escalation_overflows_local_crimes_idempotently() {
        let wp = sample_skyrim_world();
        let cb = EnvDebugCallback::new();
        let engine = ReputationEscalationEngine::default();
        let prop = GraphDistancePropagator;

        // 2 local MaxHops(0) crimes in Whiterun (-35 each => -70 total, crosses Tier 1 >= 60).
        let mut events = vec![
            WorldEvent {
                id: "ev_crime_1".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 10.0,
                summary: "Crime 1 in Whiterun".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["whiterun_guard".into()],
                involved_factions: vec![],
            },
            WorldEvent {
                id: "ev_crime_2".into(),
                event_kind: "murder".into(),
                actor_id: "player".into(),
                location_id: "whiterun".into(),
                game_time: 11.0,
                summary: "Crime 2 in Whiterun".into(),
                significance: 0.8,
                perception_radius_meters: 25.0,
                perception_channel: PerceptionChannel::Sight,
                propagation_radius: PropagationRadius::MaxHops(0),
                reputation_delta: -35.0,
                witnesses: vec!["whiterun_guard".into()],
                involved_factions: vec![],
            },
        ];

        let mut triggered = HashSet::new();
        let escalations = engine
            .evaluate_and_emit(&wp, &events, &triggered, 11.0, &cb)
            .await;
        assert_eq!(escalations.len(), 1);
        let (key1, esc_ev1) = &escalations[0];
        assert_eq!(key1.location_id, "whiterun");
        assert_eq!(key1.tier, 1);
        assert!(!key1.positive);
        assert_eq!(esc_ev1.propagation_radius, PropagationRadius::MaxHops(2));
        triggered.insert(key1.clone());
        events.push(esc_ev1.clone());

        // Re-running with same state is strictly idempotent (0 new escalations).
        let repeat = engine
            .evaluate_and_emit(&wp, &events, &triggered, 12.0, &cb)
            .await;
        assert!(repeat.is_empty());

        // Verify the synthetic Tier 1 MaxHops(2) event reaches Riverwood & Helgen over time!
        let helgen_npc = wp.npcs.iter().find(|n| n.id == "helgen_guard").unwrap();
        let (h_grants, h_rep) = prop.evaluate_for_npc(&wp, helgen_npc, &events, 30.0);
        assert!(h_grants.iter().any(|g| g.node_id == esc_ev1.id));
        assert!(h_rep.local < 0.0);

        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"reputation:escalated".to_string()));
    }

    #[test]
    fn m3_quest_blast_radius_mapping_resolves_macro_event_and_spreads() {
        let mut wp = sample_skyrim_world();
        wp.quest_mappings.push(QuestBlastRadiusMapping {
            quest_id: "MQ104".into(),
            stage: 160,
            event_kind: "dragon_rising".into(),
            summary_template: "The Dragonborn slew Mirmulnir outside {location}!".into(),
            origin_location_id: Some("whiterun".into()),
            propagation_radius: PropagationRadius::Unbounded,
            involved_factions: vec!["stormcloaks".into()],
            reputation_delta: 45.0,
            significance: 1.0,
        });
        wp.validate().unwrap();

        let ev = wp
            .resolve_quest_event("MQ104", 160, "riverwood", 20.0, vec![])
            .expect("MQ104 stage 160 must resolve");
        assert_eq!(ev.location_id, "whiterun");
        assert_eq!(ev.propagation_radius, PropagationRadius::Unbounded);
        assert!(!ev.witnesses.is_empty());
        assert!(ev.summary.contains("Mirmulnir"));

        // Unknown stage returns None.
        assert!(wp
            .resolve_quest_event("MQ104", 999, "whiterun", 20.0, vec![])
            .is_none());

        // Propagates to distant Riften over time via GraphDistancePropagator.
        let prop = GraphDistancePropagator;
        let riften_npc = wp.npcs.iter().find(|n| n.id == "brynjolf").unwrap();
        let (grants, rep) = prop.evaluate_for_npc(&wp, riften_npc, &[ev], 60.0);
        assert!(!grants.is_empty());
        assert!(rep.global > 0.0);
    }

    #[test]
    fn live_perception_store_ttl_sight_hearing_and_anti_hivemind() {
        let store = LivePerceptionStore::default();
        assert_eq!(store.ttl_ms(), 60_000);

        let ralof_aw = NpcLiveAwareness {
            npc_id: "ralof".into(),
            npc_name: "Ralof".into(),
            location_id: "helgen".into(),
            is_interior: true,
            can_see_player: true,
            can_hear_player: true,
            detection_level: 100,
            distance_to_player_meters: 3.2,
            player_is_sneaking: false,
            player_weapon_drawn: true,
            player_in_combat: true,
            npc_in_combat: true,
            npc_weapon_drawn: true,
            npc_health_pct: 0.9,
            npc_activity: Some("combat".into()),
            seen_entities: vec![
                SeenEntity {
                    entity_id: "player".into(),
                    label: "Player".into(),
                    kind: "player".into(),
                    distance_meters: 3.2,
                    state_tags: vec!["weapon_drawn".into(), "in_combat".into()],
                },
                SeenEntity {
                    entity_id: "0xFF000D24".into(),
                    label: "Imperial Captain".into(),
                    kind: "corpse".into(),
                    distance_meters: 4.1,
                    state_tags: vec!["dead".into()],
                },
            ],
            heard_signals: vec![HeardSignal {
                source_id: Some("player".into()),
                signal_kind: "combat".into(),
                summary: "Steel clashing nearby".into(),
                distance_meters: 3.2,
                muffled_by_wall: false,
            }],
            nearby_living_npcs: vec![],
            nearby_dead_npcs: vec!["0xFF000D24".into()],
            updated_game_time: 11.0,
            updated_wall_ms: 1_000_000,
        };

        let guard_aw = NpcLiveAwareness {
            npc_id: "riften_guard".into(),
            npc_name: "Riften Guard".into(),
            location_id: "riften".into(),
            is_interior: false,
            can_see_player: false,
            can_hear_player: false,
            detection_level: 0,
            distance_to_player_meters: 999.0,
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
            updated_game_time: 11.0,
            updated_wall_ms: 1_000_000,
        };

        // First insert reports meaningful change.
        assert!(store.upsert_observation(ralof_aw.clone()));
        assert!(store.upsert_observation(guard_aw.clone()));
        // Identical tick is suppressed (no meaningful diff).
        assert!(!store.upsert_observation(ralof_aw.clone()));

        // Fresh at +30s (within 60s TTL), anti-hivemind holds.
        let r = store.get_fresh_at(&"ralof".into(), 1_030_000).unwrap();
        let g = store.get_fresh_at(&"riften_guard".into(), 1_030_000).unwrap();
        assert!(r.can_see_player);
        assert_eq!(r.seen_entities.len(), 2);
        assert_eq!(r.heard_signals.len(), 1);
        assert!(!g.can_see_player);
        assert!(g.seen_entities.is_empty());

        // Expired at +61s (> 60s TTL).
        assert!(store.get_fresh_at(&"ralof".into(), 1_061_000).is_none());

        // Clear wipes all volatile awareness (SessionLoad / NewGame).
        store.clear();
        assert!(store.get_fresh_at(&"ralof".into(), 1_000_500).is_none());
    }
}
