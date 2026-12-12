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
        KnowledgeGraphPort, SceneContext, WorldEvent,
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
}
