pub mod error;
pub mod model;
pub mod orchestrator;
pub mod ports;
pub mod protocol;
pub mod rumor;
pub mod world_pack;

pub use error::{DomainError, DomainResult};
pub use model::*;
pub use orchestrator::{AgentOrchestrator, PrewarmedContext, TurnOutcome, parse_interact_narration};
pub use ports::*;
pub use protocol::{Envelope, GameCommand, GameEvent, InputMode};
pub use rumor::GraphDistancePropagator;
pub use world_pack::WorldPack;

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
    #[derive(Default)]
    struct InMemoryKg {
        state: Mutex<KgState>,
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
            })
        }

        async fn query_for_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
        ) -> DomainResult<SubgraphView> {
            let st = self.state.lock().unwrap();
            let mat = st.materialize(commit_id)?;
            let npc = mat
                .npcs
                .get(npc_id)
                .cloned()
                .ok_or_else(|| DomainError::EntityNotFound(npc_id.clone()))?;
            let factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();

            let visible_grants: Vec<AclGrant> = mat
                .grants
                .into_iter()
                .filter(|g| match &g.scope {
                    AclScope::Global => true,
                    AclScope::Npc(id) => id == &npc.id,
                    AclScope::Location(loc) => loc == &npc.current_location,
                    AclScope::Faction(f) => factions.contains(f.as_str()),
                })
                .collect();

            let visible_ids: HashSet<&str> = visible_grants
                .iter()
                .map(|g| g.node_id.as_str())
                .collect();

            let nodes = mat
                .nodes
                .into_values()
                .filter(|n| visible_ids.contains(n.id.as_str()))
                .collect();

            Ok(SubgraphView {
                commit_id: commit_id.clone(),
                viewed_as_npc: Some(npc.id.clone()),
                npc_profile: Some(npc),
                nodes,
                edges: mat.edges,
                grants: visible_grants,
            })
        }

        async fn list_world_events(&self, commit_id: &CommitId) -> DomainResult<Vec<WorldEvent>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.events)
        }

        async fn get_npc(
            &self,
            commit_id: &CommitId,
            npc_id: &EntityId,
        ) -> DomainResult<Option<NpcProfile>> {
            let st = self.state.lock().unwrap();
            Ok(st.materialize(commit_id)?.npcs.get(npc_id).cloned())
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

    fn sample_skyrim_world() -> WorldPack {
        WorldPack {
            game_id: "skyrim".into(),
            name: "Skyrim Starter".into(),
            version: "0.1.0".into(),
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
                    id: "rorikstead".into(),
                    name: "Rorikstead".into(),
                    tier: SettlementTier::RemoteVillage,
                },
            ],
            roads: vec![
                RoadEdge {
                    from: "whiterun".into(),
                    to: "riverwood".into(),
                    travel_hours: 4.0,
                },
                RoadEdge {
                    from: "whiterun".into(),
                    to: "rorikstead".into(),
                    travel_hours: 12.0,
                },
            ],
            factions: vec![Faction {
                id: "stormcloaks".into(),
                name: "Stormcloaks".into(),
                internal_spread_hours: 3.0,
            }],
            npcs: vec![
                NpcProfile {
                    id: "ralof".into(),
                    name: "Ralof".into(),
                    race: "Nord".into(),
                    gender: "Male".into(),
                    current_location: "riverwood".into(),
                    factions: vec!["stormcloaks".into()],
                    traits: vec!["loyal".into()],
                    base_lore: "Stormcloak soldier from Riverwood.".into(),
                    player_relationship: 10.0,
                    capabilities: vec!["give_currency".into(), "follow_player".into()],
                    voice_profile: None,
                },
                NpcProfile {
                    id: "rorik_farmer".into(),
                    name: "Ennis".into(),
                    race: "Nord".into(),
                    gender: "Male".into(),
                    current_location: "rorikstead".into(),
                    factions: vec![],
                    traits: vec!["cautious".into()],
                    base_lore: "Farmer in remote Rorikstead.".into(),
                    player_relationship: 0.0,
                    capabilities: vec![],
                    voice_profile: None,
                },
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
            witnesses: vec![],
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
    fn interact_parser_detects_physical_action_hints() {
        let parsed = parse_interact_narration("I place the Golden Claw on the counter");
        assert_eq!(parsed.verb_hint, "transfer_or_place_item");
    }

    #[tokio::test]
    async fn full_mocked_pipeline_prewarm_acl_mcp_and_group_no_hivemind() {
        let wp = Arc::new(sample_skyrim_world());
        let kg = Arc::new(InMemoryKg::default());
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

        // Record a dragon event at Whiterun at t=10h.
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
                    witnesses: vec![],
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

        // Pre-warm dialogue for Ralof.
        let prewarm = orch
            .prewarm_dialogue(&c2, &"ralof".into(), &scene)
            .await
            .unwrap();
        assert_eq!(prewarm.eligible_tools.len(), 2);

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

        // Verify planned callbacks fired in sequence.
        let labels = cb.recorded.lock().unwrap().clone();
        assert!(labels.contains(&"rumor:propagated".to_string()));
        assert!(labels.contains(&"pipeline:prewarm_ready".to_string()));
        assert!(labels.contains(&"mcp:action_dispatched".to_string()));
    }
}
