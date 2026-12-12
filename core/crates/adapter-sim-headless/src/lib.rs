use async_trait::async_trait;
use domain::{DomainResult, GameAdapterPort, GameCommand, GameEvent, WorldPack};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Headless GameAdapterPort for deterministic E2E simulation & testing without launching a game.
pub struct HeadlessSimAdapter {
    world_pack: WorldPack,
    inbound_queue: Mutex<VecDeque<GameEvent>>,
    dispatched_commands: Mutex<Vec<GameCommand>>,
}

impl HeadlessSimAdapter {
    pub fn new(world_pack: WorldPack) -> Self {
        Self {
            world_pack,
            inbound_queue: Mutex::new(VecDeque::new()),
            dispatched_commands: Mutex::new(Vec::new()),
        }
    }

    pub fn push_event(&self, event: GameEvent) {
        self.inbound_queue.lock().unwrap().push_back(event);
    }

    pub fn dispatched_commands(&self) -> Vec<GameCommand> {
        self.dispatched_commands.lock().unwrap().clone()
    }
}

#[async_trait]
impl GameAdapterPort for HeadlessSimAdapter {
    fn game_id(&self) -> &str {
        &self.world_pack.game_id
    }

    fn world_pack(&self) -> &WorldPack {
        &self.world_pack
    }

    async fn dispatch_command(&self, command: GameCommand) -> DomainResult<()> {
        self.dispatched_commands.lock().unwrap().push(command);
        Ok(())
    }

    async fn next_event(&self) -> Option<GameEvent> {
        self.inbound_queue.lock().unwrap().pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adapter_kg_sqlite::SqliteKnowledgeGraph;
    use adapter_llm::MockLlmAdapter;
    use adapter_mcp_world::PortableWorldMcpAdapter;
    use adapter_tts::ProfileStubTtsAdapter;
    use domain::{
        AgentOrchestrator, DebugCallbackPort, GraphDistancePropagator, InputMode,
        KnowledgeGraphPort, PerceptionChannel, PropagationRadius, QuestDelivery, SceneContext,
        WorldEvent,
    };
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::path::PathBuf;
    use std::sync::Arc;
    use uuid::Uuid;

    struct EnvCallback;

    #[async_trait]
    impl DebugCallbackPort for EnvCallback {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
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

    fn load_skyrim_world_pack() -> WorldPack {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let wp: WorldPack = serde_json::from_str(&raw).expect("valid world_pack.json");
        wp.validate().expect("world_pack passes validation");
        wp
    }

    #[tokio::test]
    async fn skyrim_headless_e2e_text_dialogue_interact_mcp_and_rumor_wave() {
        let wp = load_skyrim_world_pack();
        let sim = HeadlessSimAdapter::new(wp.clone());
        let wp_arc = Arc::new(wp.clone());
        let cb = Arc::new(EnvCallback);

        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = AgentOrchestrator::new(
            wp_arc.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        )
        .with_debug_callback(cb.clone());

        let root = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // Dragon attack at Helgen at t=1.0h
        let c1 = orch
            .record_world_event(
                &root,
                WorldEvent {
                    id: "ev_helgen_dragon".into(),
                    event_kind: "dragon_attack".into(),
                    actor_id: "alduin".into(),
                    location_id: "helgen".into(),
                    game_time: 1.0,
                    summary: "Alduin attacked Helgen during the execution!".into(),
                    significance: 1.0,
                    perception_radius_meters: 150.0,
                    perception_channel: PerceptionChannel::Sight,
                    propagation_radius: PropagationRadius::Unbounded,
                    reputation_delta: 0.0,
                    witnesses: vec!["0x0002BF9E".into()], // Ralof
                    involved_factions: vec!["stormcloaks".into()],
                },
            )
            .await
            .unwrap();

        // Advance time to t=4.0h -> Riverwood hears, Rorikstead does NOT
        let (c2, _) = orch.advance_time_and_propagate(&c1, 4.0).await.unwrap();

        let scene = SceneContext {
            location_id: "riverwood".into(),
            weather: Some("Clear".into()),
            game_time_hours: 4.0,
            player_activity: Some("standing".into()),
            npc_activity: Some("talking".into()),
            nearby_npcs: vec!["0x0002BF9E".into()],
            nearby_items: vec![],
        };

        // Pre-warm Ralof + send Interact action asking for gold/courier
        let _ = orch
            .prewarm_dialogue(&c2, &"0x0002BF9E".into(), &scene)
            .await
            .unwrap();

        let out = orch
            .handle_player_input(
                &c2,
                &"0x0002BF9E".into(),
                "I show him my empty coin pouch and ask for some gold",
                InputMode::Interact,
                &scene,
            )
            .await
            .unwrap();

        for cmd in out.commands {
            sim.dispatch_command(cmd).await.unwrap();
        }

        let cmds = sim.dispatched_commands();
        assert!(cmds.iter().any(|c| matches!(
            c,
            GameCommand::ExecuteWorldAction { tool_name, .. } if tool_name == "give_currency"
        )));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, GameCommand::NpcSpeak { npc_id, text, .. } if npc_id == "0x0002BF9E" && text.contains("Alduin"))));

        // Meanwhile Ennis in remote Rorikstead still hasn't heard about Helgen at t=4.0h!
        let ennis_scene = SceneContext {
            location_id: "rorikstead".into(),
            weather: Some("Cloudy".into()),
            game_time_hours: 4.0,
            player_activity: None,
            npc_activity: None,
            nearby_npcs: vec!["rorik_farmer".into()],
            nearby_items: vec![],
        };
        let ennis_out = orch
            .handle_player_input(
                &out.new_commit_id,
                &"rorik_farmer".into(),
                "Any news?",
                InputMode::Speech,
                &ennis_scene,
            )
            .await
            .unwrap();
        assert!(!ennis_out.reply_text.contains("Alduin"));
    }

    #[tokio::test]
    async fn offline_simulation_dynamic_quests_aftermath_idempotency_and_save_rollback() {
        let wp = load_skyrim_world_pack();
        // 4. Enriched world_pack.json validates and contains deep NPC lore.
        let ralof = wp.npcs.iter().find(|n| n.id == "0x0002BF9E").unwrap();
        assert!(!ralof.backstory.is_empty());
        assert!(!ralof.motivations.is_empty());
        assert!(!ralof.social_links.is_empty());

        let wp_arc = Arc::new(wp.clone());
        let cb = Arc::new(EnvCallback);
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = AgentOrchestrator::new(
            wp_arc.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        )
        .with_debug_callback(cb.clone());

        let save_a = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // 1. Offline sim tick (odd seed => CourierNote) skips player_location = "whiterun".
        let (c1, outcome1, cmds1) = orch
            .run_offline_simulation_tick(&save_a, "whiterun", 12.0, 1)
            .await
            .unwrap()
            .expect("should produce offline simulation outcome");
        assert_ne!(outcome1.event.location_id, "whiterun");
        assert_eq!(
            outcome1.quest.as_ref().unwrap().delivery,
            QuestDelivery::CourierNote
        );
        assert!(cmds1
            .iter()
            .any(|c| matches!(c, GameCommand::SpawnCourierNote { .. })));

        // Even seed => AnyNpc quest delivery.
        let (c2, outcome2, cmds2) = orch
            .run_offline_simulation_tick(&c1, "whiterun", 14.0, 2)
            .await
            .unwrap()
            .expect("should produce second offline simulation outcome");
        assert_ne!(outcome2.event.location_id, "whiterun");
        assert_eq!(
            outcome2.quest.as_ref().unwrap().delivery,
            QuestDelivery::AnyNpc
        );
        assert!(cmds2.is_empty());

        // 2. Entering target location triggers GameCommand::MaterializeAftermath ONCE (idempotent on re-entry).
        let target_loc = outcome1.aftermath.location_id.clone();
        let (c3, mat_cmds) = orch
            .handle_location_entered(&c2, &target_loc, 16.0)
            .await
            .unwrap();
        assert!(mat_cmds.iter().any(|c| matches!(
            c,
            GameCommand::MaterializeAftermath { aftermath_id, .. } if aftermath_id == &outcome1.aftermath.id
        )));

        let (c4, repeat_cmds) = orch
            .handle_location_entered(&c3, &target_loc, 17.0)
            .await
            .unwrap();
        assert_eq!(c4, c3);
        assert!(repeat_cmds.is_empty());

        // 3. Loading earlier save branch (save_a) rolls back simulated event, aftermath, and quests!
        kg.checkout(&save_a).await.unwrap();
        assert!(kg.list_world_events(&save_a).await.unwrap().is_empty());
        assert!(kg.list_pending_aftermath(&save_a).await.unwrap().is_empty());
        assert!(kg.list_quests(&save_a).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn m3_offline_social_gossip_tick_and_online_radiant_banter_without_hivemind() {
        let wp = load_skyrim_world_pack();
        let wp_arc = Arc::new(wp.clone());
        let cb = Arc::new(EnvCallback);
        let kg = Arc::new(
            SqliteKnowledgeGraph::in_memory()
                .unwrap()
                .with_world_pack(wp_arc.clone())
                .with_debug_callback(cb.clone()),
        );
        let mcp = Arc::new(PortableWorldMcpAdapter::new(wp.supported_tools.clone()));
        let orch = AgentOrchestrator::new(
            wp_arc.clone(),
            kg.clone(),
            Arc::new(GraphDistancePropagator),
            Arc::new(MockLlmAdapter),
            Arc::new(ProfileStubTtsAdapter),
            mcp,
        )
        .with_debug_callback(cb.clone());

        let c0 = kg.init_from_world_pack(&wp, 0.0).await.unwrap();

        // 1. Player makes a promise to Ralof (0x0002BF9E) -> P-4 Scribe creates PersonalFact + shareable GossipCandidate.
        let scribe_in = domain::MemoryExtractionInput {
            npc_id: "0x0002BF9E".into(),
            npc_name: "Ralof".into(),
            speaker_text: "I promise to defend Riverwood from bandits!".into(),
            npc_reply: "By Talos, I won't forget that!".into(),
            scene: SceneContext {
                location_id: "riverwood".into(),
                weather: Some("Clear".into()),
                game_time_hours: 10.0,
                player_activity: None,
                npc_activity: None,
                nearby_npcs: vec![],
                nearby_items: vec![],
            },
            game_time: 10.0,
        };
        let (c1, gk_out) = orch.run_memory_scribe(&c0, &scribe_in).await.unwrap();
        assert!(gk_out.accepted_proposals >= 2);

        // Before gossip tick: Alvor (0x00013482) and Ennis (rorik_farmer) do NOT know Ralof's gossip.
        let alvor_before = kg
            .query_for_npc(&c1, &"0x00013482".into(), 11.0)
            .await
            .unwrap();
        assert!(!alvor_before.nodes.iter().any(|n| n.kind == domain::NodeKind::Gossip));

        // 2. Run Offline Social Gossip Tick (Zero-LLM!): spreads from Ralof along social_links -> Alvor & Hadvar & Riften Guard.
        let (c2, gossip_grants) = orch.run_social_gossip_tick(&c1, 12.0).await.unwrap();
        assert!(!gossip_grants.is_empty());

        let alvor_after = kg
            .query_for_npc(&c2, &"0x00013482".into(), 12.0)
            .await
            .unwrap();
        assert!(alvor_after.nodes.iter().any(|n| n.kind == domain::NodeKind::Gossip));
        // Decayed certainty (0.85) on transferred gossip grant!
        assert!(alvor_after
            .grants
            .iter()
            .any(|g| g.certainty < 1.0 && g.distortion_note.is_some()));

        // Unlinked Ennis (rorik_farmer) still knows ZERO gossip!
        let ennis_after = kg
            .query_for_npc(&c2, &"rorik_farmer".into(), 12.0)
            .await
            .unwrap();
        assert!(!ennis_after.nodes.iter().any(|n| n.kind == domain::NodeKind::Gossip));

        // 3. Online Radiant Banter: Alvor (0x00013482) talks to Jarl Balgruuf (0x0001A677, linked via hold_subject)
        // with Hadvar (0x0002BFA2) nearby as physical witness!
        // First ensure Balgruuf does not know the gossip yet.
        let balgruuf_before = kg
            .query_for_npc(&c2, &"0x0001A677".into(), 13.0)
            .await
            .unwrap();
        assert!(!balgruuf_before
            .nodes
            .iter()
            .any(|n| n.kind == domain::NodeKind::Gossip));

        let banter = orch
            .handle_radiant_banter(
                &c2,
                &"0x00013482".into(),
                &"0x0001A677".into(),
                &"whiterun".into(),
                &["0x0002BFA2".into()],
                14.0,
            )
            .await
            .unwrap();
        assert_eq!(banter.lines.len(), 2);
        assert_eq!(banter.commands.len(), 2);
        assert!(banter.shared_gossip_count >= 1);

        // Balgruuf now knows the gossip (with decayed certainty); distant Ennis STILL knows nothing!
        let balgruuf_after = kg
            .query_for_npc(&banter.new_commit_id, &"0x0001A677".into(), 14.0)
            .await
            .unwrap();
        assert!(balgruuf_after
            .nodes
            .iter()
            .any(|n| n.kind == domain::NodeKind::Gossip));

        let ennis_final = kg
            .query_for_npc(&banter.new_commit_id, &"rorik_farmer".into(), 14.0)
            .await
            .unwrap();
        assert!(!ennis_final.nodes.iter().any(|n| n.kind == domain::NodeKind::Gossip));
    }
}
