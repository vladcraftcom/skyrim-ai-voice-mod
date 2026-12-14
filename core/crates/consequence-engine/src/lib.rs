//! Standalone, game-agnostic AI Consequence & Agent Directive Orchestrator (`consequence-engine`).
//!
//! Designed for cross-game reuse (Skyrim, S.T.A.L.K.E.R. 2, and any RPG) with **zero**
//! direct dependency on any Knowledge Graph crate or Game Event Stream transport.

pub mod catalogs;
pub mod engine;
pub mod model;
pub mod ports;

pub use catalogs::{
    catalog_for_game, skyrim_director_catalog, stalker2_director_catalog, ConsequenceCatalog,
    ConsequenceTemplate,
};
pub use engine::ConsequenceDirector;
pub use model::{
    ActorRef, ConsequencePlan, ConsequencePolicy, DirectorStatus, EngineError, EngineResult,
    EvaluationOutcome, GameDirective, InboundWorldSignal, KnowledgeSnapshot, KnowledgeWriteIntent,
    LlmConsequenceDraft, QuestActivationTrigger, QuestBlueprint, QuestFailureRule,
    QuestObjectiveRule, QuestOutcomeSpec, QuestStageSpec, ScenarioDirectiveRequest,
};
pub use ports::{
    DirectorLlmPort, DirectorTelemetryPort, GameStreamAdapterPort, KnowledgeAdapterPort,
    NoopDirectorLlm, NoopDirectorTelemetry,
};

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    struct MockKnowledgeAdapter {
        snapshot: KnowledgeSnapshot,
        committed: Mutex<Vec<(String, Vec<KnowledgeWriteIntent>)>>,
    }

    #[async_trait]
    impl KnowledgeAdapterPort for MockKnowledgeAdapter {
        async fn fetch_context(
            &self,
            _location_id: &str,
            _primary_actor_id: Option<&str>,
        ) -> EngineResult<KnowledgeSnapshot> {
            Ok(self.snapshot.clone())
        }

        async fn commit_intents(
            &self,
            consequence_id: &str,
            _summary: &str,
            _game_time_hours: f64,
            intents: &[KnowledgeWriteIntent],
        ) -> EngineResult<String> {
            let mut list = self.committed.lock().unwrap();
            list.push((consequence_id.to_string(), intents.to_vec()));
            Ok(format!("mock_commit_{}", list.len()))
        }
    }

    struct MockGameStreamAdapter {
        dispatched: Mutex<Vec<GameDirective>>,
    }

    #[async_trait]
    impl GameStreamAdapterPort for MockGameStreamAdapter {
        async fn dispatch_directives(
            &self,
            directives: &[GameDirective],
            _game_time_hours: f64,
        ) -> EngineResult<usize> {
            let mut list = self.dispatched.lock().unwrap();
            list.extend(directives.iter().cloned());
            Ok(directives.len())
        }
    }

    struct MockLlmDirector {
        draft: Option<LlmConsequenceDraft>,
    }

    #[async_trait]
    impl DirectorLlmPort for MockLlmDirector {
        async fn synthesize_consequence(
            &self,
            _signal: &InboundWorldSignal,
            _snapshot: &KnowledgeSnapshot,
            _fallback_archetype_id: &str,
        ) -> EngineResult<Option<LlmConsequenceDraft>> {
            Ok(self.draft.clone())
        }
    }

    struct RecordingTelemetry {
        events: Mutex<Vec<String>>,
        callback_url: Option<String>,
        http: reqwest::Client,
    }

    impl RecordingTelemetry {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
                callback_url: std::env::var("MULTITOOL_CALLBACK_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty()),
                http: reqwest::Client::new(),
            }
        }
    }

    #[async_trait]
    impl DirectorTelemetryPort for RecordingTelemetry {
        async fn emit(&self, event_name: &str, payload: serde_json::Value) {
            self.events.lock().unwrap().push(event_name.to_string());
            if let Some(ref url) = self.callback_url {
                let body = serde_json::json!({
                    "uuid": uuid::Uuid::new_v4().to_string(),
                    "type": "notification",
                    "label": event_name,
                    "text": payload.to_string(),
                });
                let _ = self.http.post(url).json(&body).send().await;
            }
        }
    }

    #[tokio::test]
    async fn m16_1_standalone_stalker2_director_with_mock_adapters_zero_skyrim_leaks() {
        let kg = Arc::new(MockKnowledgeAdapter {
            snapshot: KnowledgeSnapshot {
                location_id: "zalissya".into(),
                location_name: "Zalissya".into(),
                local_actors: vec![ActorRef {
                    actor_id: "stalker_skif_contact".into(),
                    name: "Hamster".into(),
                    role: Some("Trader".into()),
                    factions: vec!["loners".into()],
                    is_dead: false,
                }],
                recent_facts: vec!["Emission swept Lesser Zone at dawn.".into()],
                player_standing: 15.0,
                player_name: Some("Skif".into()),
                player_quests: vec![],
            },
            committed: Mutex::new(Vec::new()),
        });
        let stream = Arc::new(MockGameStreamAdapter {
            dispatched: Mutex::new(Vec::new()),
        });
        let telemetry = Arc::new(RecordingTelemetry::new());
        let director = ConsequenceDirector::new(
            catalog_for_game("stalker2"),
            kg.clone(),
            stream.clone(),
            Arc::new(NoopDirectorLlm),
            telemetry.clone(),
            ConsequencePolicy {
                enabled: true,
                use_llm: false,
                min_significance: 0.6,
                cooldown_secs: 60,
                max_per_session: 10,
                experimental_quest_sequels: true,
            },
        );

        let signal = InboundWorldSignal {
            signal_id: "sig_zone_001".into(),
            game_id: "stalker2".into(),
            event_kind: "anomaly_surge".into(),
            category: "anomaly".into(),
            location_id: "zalissya".into(),
            location_name: "Zalissya".into(),
            summary: "Gravitational anomaly surged near Zalissya outskirts.".into(),
            primary_actor_id: Some("stalker_skif_contact".into()),
            primary_actor_name: Some("Hamster".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.9,
            game_time_hours: 14.2,
            metadata: HashMap::new(),
        };

        let out = director
            .evaluate_signal(&signal, None, None, false)
            .await
            .unwrap();
        let EvaluationOutcome::Triggered {
            plan,
            dispatched_count,
        } = out
        else {
            panic!("expected Triggered outcome");
        };

        assert_eq!(plan.game_id, "stalker2");
        assert!(!plan.generated_by_llm);
        assert_eq!(dispatched_count, 4);
        assert_eq!(kg.committed.lock().unwrap().len(), 1);
        assert_eq!(stream.dispatched.lock().unwrap().len(), 4);

        let events = telemetry.events.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![
                "director:signal_evaluated",
                "director:consequence_committed",
                "director:directives_dispatched"
            ]
        );

        let json = serde_json::to_string(&plan).unwrap().to_ascii_lowercase();
        for forbidden in ["skyrim", "whiterun", "riverwood", "septim", "jarl", "dragon"] {
            assert!(
                !json.contains(forbidden),
                "Skyrim word '{forbidden}' leaked into STALKER 2 plan: {json}"
            );
        }
    }

    #[tokio::test]
    async fn m16_1_llm_director_synthesis_and_cooldown_rate_limiting() {
        let kg = Arc::new(MockKnowledgeAdapter {
            snapshot: KnowledgeSnapshot {
                location_id: "whiterun".into(),
                location_name: "Whiterun".into(),
                local_actors: vec![],
                recent_facts: vec![],
                player_standing: 5.0,
                player_name: Some("James".into()),
                player_quests: vec![],
            },
            committed: Mutex::new(Vec::new()),
        });
        let stream = Arc::new(MockGameStreamAdapter {
            dispatched: Mutex::new(Vec::new()),
        });
        let llm = Arc::new(MockLlmDirector {
            draft: Some(LlmConsequenceDraft {
                aftermath_summary: "Eorlund quenched 'Skyforge Dawnbreaker' under a crimson moon.".into(),
                local_actor_memory: Some("Eorlund vows never to sell Skyforge Dawnbreaker to Thalmor agents.".into()),
                contract_sender: Some("Vignar Gray-Mane".into()),
                contract_title: Some("A Blade Worthy of Companions".into()),
                contract_body: Some("Claim Skyforge Dawnbreaker before Battle-Born spies intercept it.".into()),
                reward_currency: Some(950),
                custom_item_name: Some("Skyforge Dawnbreaker".into()),
                custom_item_lore: Some("Tempered at the Skyforge during an eclipse.".into()),
                base_archetype_id: Some("0x0009F25D".into()),
                power_multiplier: Some(1.85),
                agent_reaction_prompt: Some("Speak with awe about Skyforge Dawnbreaker.".into()),
                extra_directives: vec![],
                authored_quest: None,
                skip_sequel_reason: None,
            }),
        });
        let telemetry = Arc::new(RecordingTelemetry::new());
        let director = ConsequenceDirector::new(
            catalog_for_game("skyrim"),
            kg.clone(),
            stream.clone(),
            llm,
            telemetry.clone(),
            ConsequencePolicy {
                enabled: true,
                use_llm: true,
                min_significance: 0.7,
                cooldown_secs: 120,
                max_per_session: 5,
                experimental_quest_sequels: true,
            },
        );

        let sig = InboundWorldSignal {
            signal_id: "sig_wr_001".into(),
            game_id: "skyrim".into(),
            event_kind: "legendary_forging".into(),
            category: "craft".into(),
            location_id: "whiterun".into(),
            location_name: "Whiterun".into(),
            summary: "Eorlund worked the Skyforge all night.".into(),
            primary_actor_id: Some("0x0001A683".into()),
            primary_actor_name: Some("Eorlund Gray-Mane".into()),
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: 34.0,
            metadata: HashMap::new(),
        };

        // 1. First signal triggers LLM-generated consequence.
        let first = director.evaluate_signal(&sig, None, None, false).await.unwrap();
        match first {
            EvaluationOutcome::Triggered { plan, .. } => {
                assert!(plan.generated_by_llm);
                assert!(plan.aftermath_summary.contains("Skyforge Dawnbreaker"));
            }
            _ => panic!("expected Triggered on first signal"),
        }

        // 2. Immediate second signal is skipped by cooldown.
        let second = director.evaluate_signal(&sig, None, None, false).await.unwrap();
        assert!(matches!(second, EvaluationOutcome::Skipped { ref reason } if reason.contains("cooldown_active")));

        // 3. Forced signal bypasses cooldown.
        let forced = director.evaluate_signal(&sig, None, None, true).await.unwrap();
        assert!(matches!(forced, EvaluationOutcome::Triggered { .. }));
        assert_eq!(director.status().llm_generated, 2);
    }

    #[tokio::test]
    async fn m16_1_skyrim_catalog_fallback_when_llm_unavailable() {
        let kg = Arc::new(MockKnowledgeAdapter {
            snapshot: KnowledgeSnapshot {
                location_id: "riverwood".into(),
                location_name: "Riverwood".into(),
                local_actors: vec![ActorRef {
                    actor_id: "0x00013475".into(),
                    name: "Alvor".into(),
                    role: Some("Blacksmith".into()),
                    factions: vec![],
                    is_dead: false,
                }],
                recent_facts: vec![],
                player_standing: 0.0,
                player_name: Some("James".into()),
                player_quests: vec![],
            },
            committed: Mutex::new(Vec::new()),
        });
        let stream = Arc::new(MockGameStreamAdapter {
            dispatched: Mutex::new(Vec::new()),
        });
        let director = ConsequenceDirector::new(
            skyrim_director_catalog(),
            kg,
            stream,
            Arc::new(NoopDirectorLlm),
            Arc::new(NoopDirectorTelemetry),
            ConsequencePolicy::default(),
        );

        let sig = InboundWorldSignal {
            signal_id: "sig_rw_001".into(),
            game_id: "skyrim".into(),
            event_kind: "legendary_forging".into(),
            category: "craft".into(),
            location_id: "riverwood".into(),
            location_name: "Riverwood".into(),
            summary: "Alvor forged a fine blade.".into(),
            primary_actor_id: None,
            primary_actor_name: None,
            secondary_actor_id: None,
            secondary_actor_name: None,
            significance: 0.85,
            game_time_hours: 12.0,
            metadata: HashMap::new(),
        };

        let out = director.evaluate_signal(&sig, None, None, false).await.unwrap();
        match out {
            EvaluationOutcome::Triggered { plan, .. } => {
                assert!(!plan.generated_by_llm);
                assert_eq!(plan.primary_actor_name.as_deref(), Some("Alvor"));
                assert!(plan.aftermath_summary.contains("Alvor's Frostbite Blade"));
            }
            _ => panic!("expected fallback Triggered"),
        }
    }

    #[tokio::test]
    async fn m17_1_composite_skirmish_and_npc_scenario_skyrim_and_stalker2() {
        // 1. Skyrim composite scenario: Orcs vs. Frost Trolls skirmish + wandering scout NPC + Courier letter
        let kg_sky = Arc::new(MockKnowledgeAdapter {
            snapshot: KnowledgeSnapshot::default(),
            committed: Mutex::new(Vec::new()),
        });
        let stream_sky = Arc::new(MockGameStreamAdapter {
            dispatched: Mutex::new(Vec::new()),
        });
        let telemetry = Arc::new(RecordingTelemetry::new());
        let sky_dir = ConsequenceDirector::new(
            skyrim_director_catalog(),
            kg_sky.clone(),
            stream_sky.clone(),
            Arc::new(NoopDirectorLlm),
            telemetry.clone(),
            ConsequencePolicy::default(),
        );
        let sky_req = ScenarioDirectiveRequest {
            scenario_id: Some("scen_orcs_vs_trolls".into()),
            location_id: "riverwood".into(),
            location_name: Some("Riverwood".into()),
            summary: "Orc hunters clashed with frost trolls near Riverwood bridge.".into(),
            knowledge_writes: vec![],
            directives: vec![
                GameDirective::DeliverContract {
                    quest_id: "q_riverwood_clash".into(),
                    sender: "Gerdur".into(),
                    title: "Urgent: Monsters at Riverwood".into(),
                    body: "Orc hunters are fighting frost trolls outside Riverwood! Come quickly!".into(),
                    target_location_id: "riverwood".into(),
                    reward_currency: 500,
                },
                GameDirective::SpawnSkirmish {
                    encounter_id: "enc_orcs_trolls".into(),
                    location_id: "riverwood".into(),
                    side_a_archetype_id: "orc_warrior".into(),
                    side_a_count: 2,
                    side_a_label: Some("Orc Hunter".into()),
                    side_b_archetype_id: "frost_troll".into(),
                    side_b_count: 2,
                    side_b_label: Some("Raging Frost Troll".into()),
                    summary: "Orc Hunters vs Frost Trolls".into(),
                },
                GameDirective::SpawnActors {
                    encounter_id: "enc_scout".into(),
                    archetype_id: "whiterun_guard".into(),
                    count: 1,
                    custom_name: Some("Whiterun Scout".into()),
                    location_id: "riverwood".into(),
                    hostile_to_player: false,
                    faction_tag: Some("whiterun".into()),
                },
            ],
        };
        let (plan_sky, count_sky) = sky_dir.execute_scenario(&sky_req, 35.0).await.unwrap();
        assert_eq!(plan_sky.consequence_id, "scen_orcs_vs_trolls");
        assert_eq!(count_sky, 3);
        assert_eq!(stream_sky.dispatched.lock().unwrap().len(), 3);

        // 2. S.T.A.L.K.E.R. 2 composite scenario: Duty vs. Bloodsuckers skirmish (0 Skyrim leaks!)
        let kg_z = Arc::new(MockKnowledgeAdapter {
            snapshot: KnowledgeSnapshot::default(),
            committed: Mutex::new(Vec::new()),
        });
        let stream_z = Arc::new(MockGameStreamAdapter {
            dispatched: Mutex::new(Vec::new()),
        });
        let zone_dir = ConsequenceDirector::new(
            stalker2_director_catalog(),
            kg_z,
            stream_z.clone(),
            Arc::new(NoopDirectorLlm),
            telemetry.clone(),
            ConsequencePolicy::default(),
        );
        let zone_req = ScenarioDirectiveRequest {
            scenario_id: Some("scen_zone_skirmish".into()),
            location_id: "slag_heap".into(),
            location_name: Some("Slag Heap".into()),
            summary: "Duty patrol ambushed by mutants near Slag Heap.".into(),
            knowledge_writes: vec![],
            directives: vec![GameDirective::SpawnSkirmish {
                encounter_id: "enc_duty_mutants".into(),
                location_id: "slag_heap".into(),
                side_a_archetype_id: "stalker2_duty_trooper".into(),
                side_a_count: 3,
                side_a_label: Some("Duty Patrol".into()),
                side_b_archetype_id: "stalker2_bloodsucker".into(),
                side_b_count: 2,
                side_b_label: Some("Zone Bloodsucker".into()),
                summary: "Duty vs Bloodsuckers at Slag Heap".into(),
            }],
        };
        let (plan_z, count_z) = zone_dir.execute_scenario(&zone_req, 12.0).await.unwrap();
        assert_eq!(count_z, 1);
        let z_json = serde_json::to_string(&plan_z).unwrap().to_ascii_lowercase();
        for forbidden in ["skyrim", "whiterun", "riverwood", "septim", "jarl", "dragon"] {
            assert!(!z_json.contains(forbidden), "Skyrim leak '{forbidden}' in STALKER 2 scenario: {z_json}");
        }
        let events = telemetry.events.lock().unwrap().clone();
        assert!(events.contains(&"director:consequence_committed".to_string()));
        assert!(events.contains(&"director:directives_dispatched".to_string()));
    }

    #[test]
    fn m19_1_author_quest_blueprint_serde_roundtrip() {
        let bp = QuestBlueprint {
            quest_id: "quest_m19_necromancer_sequel".into(),
            title: "Ashes of the Dark Coven".into(),
            summary: "Investigate a splinter coven spotted near Riverwood.".into(),
            issuer_npc_id: Some("0x00013478".into()),
            issuer_name: "Proventus Avenicci".into(),
            location_id: "riverwood".into(),
            activation: QuestActivationTrigger::OnReadLetter {
                letter_id: "letter_coven_summons".into(),
            },
            opening_directives: vec![GameDirective::DeliverContract {
                quest_id: "letter_coven_summons".into(),
                sender: "Proventus Avenicci".into(),
                title: "A Dark Rumor in Riverwood".into(),
                body: "Open this letter to begin the investigation.".into(),
                target_location_id: "riverwood".into(),
                reward_currency: 500,
            }],
            stages: vec![
                QuestStageSpec {
                    stage_id: "stage_1_travel".into(),
                    summary: "Travel to Riverwood".into(),
                    objective: QuestObjectiveRule::VisitLocation {
                        location_id: "riverwood".into(),
                    },
                    on_enter_spawns: vec![GameDirective::SpawnActors {
                        encounter_id: "enc_coven_leader".into(),
                        archetype_id: "bandit".into(),
                        count: 1,
                        custom_name: Some("Coven Adept".into()),
                        location_id: "riverwood".into(),
                        hostile_to_player: true,
                        faction_tag: Some("necromancer".into()),
                    }],
                },
                QuestStageSpec {
                    stage_id: "stage_2_slay".into(),
                    summary: "Defeat the Coven Adept".into(),
                    objective: QuestObjectiveRule::KillTarget {
                        target_tag: "enc_coven_leader".into(),
                        target_name: "Coven Adept".into(),
                    },
                    on_enter_spawns: vec![],
                },
            ],
            failure_rules: vec![
                QuestFailureRule::NpcDied {
                    npc_tag: "0x00013478".into(),
                    npc_name: "Proventus Avenicci".into(),
                },
                QuestFailureRule::TimeExpired {
                    deadline_hours: 120.0,
                },
                QuestFailureRule::CrimeCommittedIn {
                    location_id: "whiterun".into(),
                },
            ],
            on_success: QuestOutcomeSpec {
                reward_currency: 500,
                reward_item_tag: Some("item_coven_blade".into()),
                reputation_delta: 20.0,
                aftermath_summary: "The splinter coven near Riverwood has been crushed.".into(),
            },
            on_failure: QuestOutcomeSpec {
                reward_currency: 0,
                reward_item_tag: None,
                reputation_delta: -15.0,
                aftermath_summary: "The coven escaped into the hills.".into(),
            },
            source_quest_id: Some("MQ103".into()),
        };

        let directive = GameDirective::AuthorQuest(Box::new(bp.clone()));
        assert_eq!(directive.kind(), "author_quest");

        let json = serde_json::to_string(&directive).expect("serialize AuthorQuest");
        assert!(json.contains("\"kind\":\"author_quest\""));
        let decoded: GameDirective = serde_json::from_str(&json).expect("deserialize AuthorQuest");
        assert_eq!(decoded, directive);
    }
}
