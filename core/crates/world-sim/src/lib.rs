//! Standalone, game-agnostic autonomous world simulation crate (`world-sim`).
//!
//! Designed for cross-game reuse (Skyrim, S.T.A.L.K.E.R. 2, and any game that
//! provides a `domain::world_pack::WorldPack` and `domain::ports::KnowledgeGraphPort`).
//! The core engine (`WorldSimEngine`) contains ZERO game-specific strings or logic;
//! all game flavor lives in pluggable `WorldSimCatalog` definitions (`catalogs.rs`).

pub mod catalogs;
pub mod consequence;

pub use consequence::{
    skyrim_consequence_catalog, stalker2_consequence_catalog, CourierContractSpec,
    CustomItemSpawnSpec, WorldConsequenceCatalog, WorldConsequenceOrchestrator,
    WorldConsequencePlan, WorldConsequenceTemplate,
};

/// Returns the default `WorldConsequenceCatalog` matching `game_id` (`"skyrim"` or `"stalker2"`).
pub fn consequence_catalog_for_game(game_id: &str) -> WorldConsequenceCatalog {
    if game_id.eq_ignore_ascii_case("stalker2") {
        stalker2_consequence_catalog()
    } else {
        skyrim_consequence_catalog()
    }
}

use domain::error::DomainResult;
use domain::model::{
    AclGrant, AclScope, CommitId, EntityId, GraphDelta, NpcProfile, PerceptionChannel,
    PropagationRadius, WorldEvent,
};
use domain::ports::KnowledgeGraphPort;
use domain::world_pack::WorldPack;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// How many named NPCs a `WorldSimEventTemplate` involves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimActorRole {
    /// Involves a single named NPC (`{npc_a}`) in `{location}`.
    SingleNpc,
    /// Involves two distinct named NPCs (`{npc_a}`, `{npc_b}`) in `{location}`.
    NpcPair,
    /// Settlement-level event (`{location}`), witnessed by local residents.
    SettlementOnly,
}

/// Optional directed relationship mutation applied between `{npc_a}` and `{npc_b}`
/// when a `SimActorRole::NpcPair` event fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelationshipImpact {
    pub delta_a_to_b: f32,
    pub delta_b_to_a: f32,
    pub reason_template: String,
}

/// A single reusable world event template inside a `WorldSimCatalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSimEventTemplate {
    pub event_kind: String,
    pub category: String,
    pub role: SimActorRole,
    pub summary_template: String,
    pub hud_template: String,
    pub significance: f32,
    pub propagation_radius: PropagationRadius,
    #[serde(default)]
    pub relationship_impact: Option<RelationshipImpact>,
}

/// Game-specific collection of world simulation templates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSimCatalog {
    pub game_id: String,
    pub templates: Vec<WorldSimEventTemplate>,
}

/// A directed relationship adjustment produced by a simulation step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectedRelationshipAdjustment {
    pub source_npc_id: EntityId,
    pub target_id: EntityId,
    pub delta: f32,
    pub reason: String,
}

/// Output of a single `WorldSimEngine::step_mock` execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSimOutput {
    pub event: WorldEvent,
    pub category: String,
    pub location_name: String,
    pub hud_summary: String,
    pub primary_npc_id: Option<EntityId>,
    pub primary_npc_name: Option<String>,
    pub secondary_npc_id: Option<EntityId>,
    pub secondary_npc_name: Option<String>,
    #[serde(default)]
    pub relationship_adjustments: Vec<DirectedRelationshipAdjustment>,
}

/// Standalone, game-agnostic autonomous world simulation engine.
///
/// Uses a deterministic xorshift64* PRNG so tests are 100% reproducible while
/// live runs can seed from the system wall clock via `with_wall_clock_seed`.
#[derive(Debug, Clone)]
pub struct WorldSimEngine {
    catalog: WorldSimCatalog,
    rng_state: u64,
    ticks_emitted: u64,
}

impl WorldSimEngine {
    /// Creates a deterministic engine with an explicit non-zero PRNG seed.
    pub fn new(catalog: WorldSimCatalog, seed: u64) -> Self {
        let safe_seed = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self {
            catalog,
            rng_state: safe_seed,
            ticks_emitted: 0,
        }
    }

    /// Creates an engine seeded from wall-clock nanoseconds for live gameplay variety.
    pub fn with_wall_clock_seed(catalog: WorldSimCatalog) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0xCAFE_BABE_DEAD_BEEF);
        Self::new(catalog, nanos ^ 0xA076_1D64_78BD_642F)
    }

    pub fn catalog(&self) -> &WorldSimCatalog {
        &self.catalog
    }

    pub fn ticks_emitted(&self) -> u64 {
        self.ticks_emitted
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pick_index(&mut self, len: usize) -> usize {
        if len <= 1 {
            0
        } else {
            (self.next_u64() as usize) % len
        }
    }

    /// Generates one rich, named-NPC offline world event from `world_pack` using the
    /// configured `WorldSimCatalog` (zero LLM calls).
    ///
    /// Returns `None` only if the catalog has no templates or `world_pack.locations` is empty.
    pub fn step_mock(
        &mut self,
        world_pack: &WorldPack,
        game_time_hours: f64,
    ) -> Option<WorldSimOutput> {
        if self.catalog.templates.is_empty() || world_pack.locations.is_empty() {
            return None;
        }

        // Collect all living named NPCs.
        let living_npcs: Vec<&NpcProfile> = world_pack
            .npcs
            .iter()
            .filter(|n| !n.is_dead && !n.name.trim().is_empty())
            .collect();

        // Pick a template.
        let tmpl_idx = self.pick_index(self.catalog.templates.len());
        let tmpl = self.catalog.templates[tmpl_idx].clone();

        // Pick a settlement, preferring settlements that have enough living NPCs for the role.
        let needed_npcs = match tmpl.role {
            SimActorRole::NpcPair => 2,
            SimActorRole::SingleNpc => 1,
            SimActorRole::SettlementOnly => 0,
        };

        let candidate_locations: Vec<usize> = world_pack
            .locations
            .iter()
            .enumerate()
            .filter(|(_, loc)| {
                let count = living_npcs
                    .iter()
                    .filter(|n| n.current_location == loc.id)
                    .count();
                count >= needed_npcs
            })
            .map(|(idx, _)| idx)
            .collect();

        let loc_idx = if !candidate_locations.is_empty() {
            candidate_locations[self.pick_index(candidate_locations.len())]
        } else {
            self.pick_index(world_pack.locations.len())
        };
        let location = &world_pack.locations[loc_idx];

        let local_npcs: Vec<&NpcProfile> = living_npcs
            .iter()
            .copied()
            .filter(|n| n.current_location == location.id)
            .collect();

        // Select NPC_A and (if needed) distinct NPC_B, preferring local residents with
        // fallback to any living NPC in the world pack.
        let (npc_a, npc_b) = match tmpl.role {
            SimActorRole::SettlementOnly => (None, None),
            SimActorRole::SingleNpc => {
                let pool = if !local_npcs.is_empty() {
                    &local_npcs
                } else {
                    &living_npcs
                };
                if pool.is_empty() {
                    (None, None)
                } else {
                    let a = pool[self.pick_index(pool.len())];
                    (Some(a), None)
                }
            }
            SimActorRole::NpcPair => {
                let pool = if local_npcs.len() >= 2 {
                    &local_npcs
                } else {
                    &living_npcs
                };
                if pool.len() >= 2 {
                    let idx_a = self.pick_index(pool.len());
                    let mut idx_b = self.pick_index(pool.len() - 1);
                    if idx_b >= idx_a {
                        idx_b += 1;
                    }
                    (Some(pool[idx_a]), Some(pool[idx_b]))
                } else if pool.len() == 1 {
                    (Some(pool[0]), None)
                } else {
                    (None, None)
                }
            }
        };

        let npc_a_name = npc_a
            .map(|n| n.name.as_str())
            .unwrap_or("a local resident");
        let npc_b_name = npc_b
            .map(|n| n.name.as_str())
            .unwrap_or("a local rival");

        let summary = tmpl
            .summary_template
            .replace("{npc_a}", npc_a_name)
            .replace("{npc_b}", npc_b_name)
            .replace("{location}", &location.name);

        let hud_summary = tmpl
            .hud_template
            .replace("{npc_a}", npc_a_name)
            .replace("{npc_b}", npc_b_name)
            .replace("{location}", &location.name);

        // Populate witnesses (INV-1 requires >= 1 witness for rumor propagation).
        let mut witnesses: Vec<EntityId> = Vec::new();
        if let Some(a) = npc_a {
            witnesses.push(a.id.clone());
        }
        if let Some(b) = npc_b {
            if !witnesses.contains(&b.id) {
                witnesses.push(b.id.clone());
            }
        }
        for local in local_npcs.iter().take(4) {
            if !witnesses.contains(&local.id) {
                witnesses.push(local.id.clone());
            }
        }
        if witnesses.is_empty() {
            if let Some(first) = living_npcs.first() {
                witnesses.push(first.id.clone());
            } else {
                witnesses.push(format!("witness_{}", location.id));
            }
        }

        // Gather involved factions from participating NPCs.
        let mut involved_factions: Vec<EntityId> = Vec::new();
        for npc in [npc_a, npc_b].into_iter().flatten() {
            for f in &npc.factions {
                if !involved_factions.contains(f) {
                    involved_factions.push(f.clone());
                }
            }
        }

        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let event_id = format!("wsim_{}_{}", tmpl.event_kind, short_id);
        let actor_id = npc_a
            .map(|n| n.id.clone())
            .unwrap_or_else(|| "world_sim".to_string());

        let event = WorldEvent {
            id: event_id,
            event_kind: tmpl.event_kind.clone(),
            actor_id,
            location_id: location.id.clone(),
            game_time: game_time_hours,
            summary,
            significance: tmpl.significance,
            perception_radius_meters: 50.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: tmpl.propagation_radius,
            reputation_delta: 0.0,
            witnesses,
            involved_factions,
        };

        // Compute optional directed relationship adjustments for NpcPair events.
        let mut relationship_adjustments = Vec::new();
        if let (Some(impact), Some(a), Some(b)) = (&tmpl.relationship_impact, npc_a, npc_b) {
            let reason = impact
                .reason_template
                .replace("{npc_a}", &a.name)
                .replace("{npc_b}", &b.name)
                .replace("{location}", &location.name);
            if impact.delta_a_to_b.abs() > f32::EPSILON {
                relationship_adjustments.push(DirectedRelationshipAdjustment {
                    source_npc_id: a.id.clone(),
                    target_id: b.id.clone(),
                    delta: impact.delta_a_to_b,
                    reason: reason.clone(),
                });
            }
            if impact.delta_b_to_a.abs() > f32::EPSILON {
                relationship_adjustments.push(DirectedRelationshipAdjustment {
                    source_npc_id: b.id.clone(),
                    target_id: a.id.clone(),
                    delta: impact.delta_b_to_a,
                    reason,
                });
            }
        }

        self.ticks_emitted += 1;

        Some(WorldSimOutput {
            event,
            category: tmpl.category,
            location_name: location.name.clone(),
            hud_summary,
            primary_npc_id: npc_a.map(|n| n.id.clone()),
            primary_npc_name: npc_a.map(|n| n.name.clone()),
            secondary_npc_id: npc_b.map(|n| n.id.clone()),
            secondary_npc_name: npc_b.map(|n| n.name.clone()),
            relationship_adjustments,
        })
    }

    /// Commits a `WorldSimOutput` (`WorldEvent`, location & faction `AclGrant`s,
    /// and any directed `RelationshipEdge` updates) into any `KnowledgeGraphPort`.
    pub async fn apply_to_kg(
        &self,
        kg: &dyn KnowledgeGraphPort,
        parent_commit: &CommitId,
        output: &WorldSimOutput,
    ) -> DomainResult<CommitId> {
        let mut deltas: Vec<GraphDelta> = Vec::new();

        deltas.push(GraphDelta::RecordWorldEvent(output.event.clone()));

        deltas.push(GraphDelta::GrantAcl(AclGrant {
            node_id: output.event.id.clone(),
            scope: AclScope::Location(output.event.location_id.clone()),
            known_since_game_time: output.event.game_time,
            certainty: 1.0,
            distortion_note: None,
            provenance: Some(domain::EpistemicProvenance::SawFirsthand),
        }));

        for faction_id in &output.event.involved_factions {
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: output.event.id.clone(),
                scope: AclScope::Faction(faction_id.clone()),
                known_since_game_time: output.event.game_time,
                certainty: 0.9,
                distortion_note: None,
                provenance: Some(domain::EpistemicProvenance::RumorViaFaction {
                    faction_id: faction_id.clone(),
                }),
            }));
        }

        for adj in &output.relationship_adjustments {
            deltas.push(GraphDelta::AdjustDirectedRelationship {
                source_npc_id: adj.source_npc_id.clone(),
                target_id: adj.target_id.clone(),
                delta: adj.delta,
                reason: adj.reason.clone(),
                game_time: output.event.game_time,
            });
        }

        let commit_summary = format!(
            "WorldSim: {} @ {}",
            output.event.event_kind, output.event.location_id
        );

        kg.append_commit(
            parent_commit,
            output.event.game_time,
            commit_summary,
            None,
            deltas,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::{catalog_for_game, skyrim_living_world_catalog, stalker2_sample_catalog};
    use adapter_kg_sqlite::SqliteKnowledgeGraph;
    use domain::model::{Faction, Location, RoadEdge, SettlementTier};
    use std::path::PathBuf;

    fn load_skyrim_world_pack() -> WorldPack {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let pack_path = manifest_dir.join("../../../worlds/skyrim/world_pack.json");
        let raw = std::fs::read_to_string(&pack_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", pack_path.display()));
        serde_json::from_str(&raw).expect("valid skyrim world_pack.json")
    }

    fn sample_stalker2_world_pack() -> WorldPack {
        WorldPack {
            game_id: "stalker2".into(),
            name: "The Zone — Lesser Zone & Garbage".into(),
            version: "0.1.0".into(),
            locations: vec![
                Location {
                    id: "zalissya".into(),
                    name: "Zalissya".into(),
                    tier: SettlementTier::Town,
                },
                Location {
                    id: "slag_heap".into(),
                    name: "Slag Heap".into(),
                    tier: SettlementTier::Town,
                },
            ],
            roads: vec![RoadEdge {
                from: "zalissya".into(),
                to: "slag_heap".into(),
                travel_hours: 2.0,
            }],
            factions: vec![
                Faction {
                    id: "loners".into(),
                    name: "Loners".into(),
                    internal_spread_hours: 1.5,
                },
                Faction {
                    id: "ward".into(),
                    name: "Ward".into(),
                    internal_spread_hours: 1.0,
                },
            ],
            npcs: vec![
                NpcProfile {
                    id: "stalker_gaffer".into(),
                    name: "Gaffer".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "zalissya".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["veteran".into()],
                    base_lore: "Old stalker leading the Zalissya camp.".into(),
                    player_relationship: 10.0,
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
                },
                NpcProfile {
                    id: "stalker_lens".into(),
                    name: "Lens".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "zalissya".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["technician".into()],
                    base_lore: "Zalissya technician repairing stalker gear.".into(),
                    player_relationship: 5.0,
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
                },
                NpcProfile {
                    id: "stalker_diode".into(),
                    name: "Diode".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "slag_heap".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["engineer".into()],
                    base_lore: "Slag Heap technician.".into(),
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
                },
                NpcProfile {
                    id: "stalker_huron".into(),
                    name: "Huron".into(),
                    race: "Human".into(),
                    gender: "Male".into(),
                    current_location: "slag_heap".into(),
                    factions: vec!["loners".into()],
                    traits: vec!["trader".into()],
                    base_lore: "Slag Heap trader.".into(),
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
                },
            ],
            global_lore: vec![],
            supported_tools: vec![],
            quest_mappings: vec![],
        }
    }

    #[tokio::test]
    async fn skyrim_catalog_generates_named_npc_events_and_updates_kg_relationships() {
        let pack = load_skyrim_world_pack();
        let catalog = skyrim_living_world_catalog();
        assert_eq!(catalog.templates.len(), 16);

        let kg = SqliteKnowledgeGraph::in_memory().expect("in-memory sqlite kg");
        let mut head = kg
            .init_from_world_pack(&pack, 0.0)
            .await
            .expect("init skyrim kg");

        let mut engine = WorldSimEngine::new(catalog, 0x51A0_2026_1337);
        let mut saw_relationship_update = false;
        let mut distinct_locations = std::collections::HashSet::new();

        for step in 0..25 {
            let gt = 10.0 + step as f64;
            let out = engine
                .step_mock(&pack, gt)
                .expect("step_mock must produce output");

            assert!(!out.hud_summary.is_empty());
            assert!(!out.event.witnesses.is_empty(), "INV-1 requires witnesses");
            assert!(
                !out.hud_summary.contains("{npc_a}")
                    && !out.hud_summary.contains("{npc_b}")
                    && !out.hud_summary.contains("{location}"),
                "unresolved placeholder in hud_summary: {}",
                out.hud_summary
            );

            distinct_locations.insert(out.event.location_id.clone());

            let before_rel = if let Some(adj) = out.relationship_adjustments.first() {
                Some(
                    kg.get_relationship(&head, &adj.source_npc_id, &adj.target_id)
                        .await
                        .expect("read relationship before")
                        .score,
                )
            } else {
                None
            };

            head = engine
                .apply_to_kg(&kg, &head, &out)
                .await
                .expect("apply_to_kg succeeds");

            if let (Some(adj), Some(before_score)) =
                (out.relationship_adjustments.first(), before_rel)
            {
                let after = kg
                    .get_relationship(&head, &adj.source_npc_id, &adj.target_id)
                    .await
                    .expect("read relationship after");
                assert!(
                    (after.score - before_score).abs() > 0.1,
                    "directed relationship must change after apply_to_kg: before={before_score}, after={}, delta={}",
                    after.score,
                    adj.delta
                );
                saw_relationship_update = true;
            }
        }

        assert!(
            distinct_locations.len() >= 3,
            "events should span multiple Skyrim settlements, got: {distinct_locations:?}"
        );
        assert!(
            saw_relationship_update,
            "at least one NpcPair event should have updated a directed RelationshipEdge in SQLite KG"
        );

        let all_events = kg.list_world_events(&head).await.expect("list events");
        assert_eq!(all_events.len(), 25);
    }

    #[tokio::test]
    async fn stalker2_catalog_runs_standalone_with_zero_skyrim_leaks() {
        let zone_pack = sample_stalker2_world_pack();
        zone_pack.validate().expect("valid stalker2 world pack");

        let catalog = catalog_for_game(&zone_pack.game_id);
        assert_eq!(catalog.game_id, "stalker2");
        assert_eq!(catalog.templates.len(), stalker2_sample_catalog().templates.len());

        let kg = SqliteKnowledgeGraph::in_memory().expect("in-memory sqlite kg");
        let mut head = kg
            .init_from_world_pack(&zone_pack, 0.0)
            .await
            .expect("init stalker2 kg");

        let mut engine = WorldSimEngine::new(catalog, 0x2026_057A_1CE2);
        let forbidden_skyrim_words = ["skyrim", "whiterun", "riverwood", "dragon", "jarl", "mead"];

        for step in 0..15 {
            let out = engine
                .step_mock(&zone_pack, 5.0 + step as f64)
                .expect("step_mock produces Zone output");

            let lower_hud = out.hud_summary.to_ascii_lowercase();
            let lower_sum = out.event.summary.to_ascii_lowercase();
            for word in forbidden_skyrim_words {
                assert!(
                    !lower_hud.contains(word) && !lower_sum.contains(word),
                    "Skyrim word '{word}' leaked into STALKER 2 output: {out:?}"
                );
            }

            assert!(
                out.event.location_id == "zalissya" || out.event.location_id == "slag_heap",
                "unexpected location_id: {}",
                out.event.location_id
            );

            head = engine
                .apply_to_kg(&kg, &head, &out)
                .await
                .expect("apply_to_kg on Zone KG");
        }

        let events = kg.list_world_events(&head).await.expect("list Zone events");
        assert_eq!(events.len(), 15);
    }

    #[test]
    fn m15_2_skyrim_consequence_orchestrator_produces_courier_and_custom_blade() {
        let pack = load_skyrim_world_pack();
        let orch = WorldConsequenceOrchestrator::new(skyrim_consequence_catalog());
        let plan = orch
            .evaluate_by_template_id(Some("legendary_blade_forged"), &pack, 14.5)
            .expect("legendary blade plan");
        assert_eq!(plan.game_id, "skyrim");
        assert_eq!(plan.template_id, "legendary_blade_forged");
        let courier = plan.courier_contract.as_ref().expect("courier contract");
        assert!(courier.title.contains("Frostbite Blade"));
        assert!(courier.reward_gold >= 600);
        let item = plan.custom_item.as_ref().expect("custom legendary item");
        assert_eq!(item.base_form_id, "0x0009F25D");
        assert!(item.custom_name.contains("Frostbite Blade"));
        assert!(item.temper_health_mult > 1.5);
        let deltas = orch.to_kg_deltas(&plan);
        assert!(deltas.len() >= 2, "must emit aftermath node + location ACL grant");
    }

    #[test]
    fn m15_2_stalker2_consequence_orchestrator_zero_skyrim_leaks() {
        let zone_pack = sample_stalker2_world_pack();
        let orch = WorldConsequenceOrchestrator::new(consequence_catalog_for_game(&zone_pack.game_id));
        let plan = orch
            .evaluate_by_template_id(Some("zone_artifact_surfaced"), &zone_pack, 9.0)
            .expect("stalker2 zone artifact plan");
        assert_eq!(plan.game_id, "stalker2");
        let serialized = serde_json::to_string(&plan).unwrap().to_ascii_lowercase();
        for forbidden in ["skyrim", "whiterun", "riverwood", "septim", "jarl", "dragon"] {
            assert!(
                !serialized.contains(forbidden),
                "Skyrim word '{forbidden}' leaked into STALKER 2 consequence plan: {serialized}"
            );
        }
        assert!(plan.courier_contract.as_ref().unwrap().sender.contains("PDA"));
        assert!(plan.custom_item.as_ref().unwrap().custom_name.contains("Soul-Shard"));
    }
}
