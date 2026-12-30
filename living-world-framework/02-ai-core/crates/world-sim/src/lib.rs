//! Standalone, game-agnostic autonomous world simulation crate (`world-sim`).
//!
//! Designed for cross-game reuse (Skyrim, S.T.A.L.K.E.R. 2, and any game that
//! provides a `domain::world_pack::WorldPack` and `domain::ports::KnowledgeGraphPort`).
//! The core engine (`WorldSimEngine`) contains ZERO game-specific strings or logic;
//! all game flavor lives in pluggable `WorldSimCatalog` definitions (`catalogs.rs`).

pub mod catalogs;
pub mod consequence;
pub mod geopolitics;

pub use consequence::{
    skyrim_consequence_catalog, stalker2_consequence_catalog, CourierContractSpec,
    CustomItemSpawnSpec, WorldConsequenceCatalog, WorldConsequenceOrchestrator,
    WorldConsequencePlan, WorldConsequenceTemplate,
};
pub use geopolitics::{
    commit_geopolitical_output, default_tamriel_geopolitics_catalog, MacroGeopoliticalOutput,
    MacroGeopoliticalPattern, ProvinceRelationState, TamrielGeopoliticsEngine, TAMRIEL_PROVINCES,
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
use std::collections::{HashMap, VecDeque};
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

/// Dual-layer living-world event visibility (M27-1, journal#520).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventVisibility {
    /// Physically embodied in-Skyrim encounter staged for arrival-aware cueing.
    Visible,
    /// Off-stage narrative / shadow arc (no direct 3D spawn required).
    #[default]
    Invisible,
}

/// Optional physical SKSE staging hint attached to `EventVisibility::Visible` templates (M27-1/M27-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VisibleStagingHint {
    SpawnActors {
        archetype_id: String,
        count: u32,
        hostile_to_player: bool,
    },
    SpawnSkirmish {
        side_a_archetype: String,
        side_a_count: u32,
        side_b_archetype: String,
        side_b_count: u32,
    },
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
    /// M27-1 (#520): Dual-layer visibility (`Visible` embodied vs `Invisible` shadow/narrative).
    #[serde(default)]
    pub visibility: EventVisibility,
    /// M27-1 (#510): Optional preferred settlement IDs (empty = any settlement).
    #[serde(default)]
    pub settlement_affinity: Vec<String>,
    /// M27-1/M27-4 (#507, #520): Optional physical staging hint for `Visible` events.
    #[serde(default)]
    pub visible_staging: Option<VisibleStagingHint>,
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

/// Per-settlement causal simulation state tracked across all 32 Skyrim settlements (M24-3, #455).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettlementSimState {
    pub location_id: String,
    pub prosperity: f32,
    pub security: f32,
    pub unrest: f32,
    pub food_supply: f32,
    pub arcane_anomaly: f32,
    pub recent_raids: u32,
    pub last_event_tick: u64,
    #[serde(default)]
    pub faction_influence: HashMap<String, f32>,
}

impl SettlementSimState {
    pub fn default_for(location_id: &str) -> Self {
        let mut factions = HashMap::new();
        factions.insert("imperial_legion".into(), 0.50);
        factions.insert("stormcloaks".into(), 0.50);
        Self {
            location_id: location_id.to_string(),
            prosperity: 0.65,
            security: 0.65,
            unrest: 0.20,
            food_supply: 0.70,
            arcane_anomaly: 0.15,
            recent_raids: 0,
            last_event_tick: 0,
            faction_influence: factions,
        }
    }
}

/// Captures a causal state transition produced by a `WorldSimEngine::step` tick (M24-3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettlementStateTransition {
    pub location_id: String,
    pub trigger_reason: String,
    pub prosperity_before: f32,
    pub prosperity_after: f32,
    pub security_before: f32,
    pub security_after: f32,
    pub unrest_before: f32,
    pub unrest_after: f32,
    pub food_before: f32,
    pub food_after: f32,
}

/// Output of a single `WorldSimEngine::step` execution.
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
    #[serde(default)]
    pub state_transition: Option<SettlementStateTransition>,
    /// M27-1 (#520): Dual-layer visibility of this simulated event.
    #[serde(default)]
    pub visibility: EventVisibility,
    /// M27-1/M27-4 (#507, #520): Physical staging hint if `visibility == EventVisibility::Visible`.
    #[serde(default)]
    pub visible_staging: Option<VisibleStagingHint>,
}

/// Standalone, game-agnostic stateful autonomous world simulation engine (M24-3, #455).
///
/// Tracks per-settlement prosperity, security, unrest, food supply, arcane anomaly, and
/// theme anti-repetition so events form causal chains rather than disconnected random rolls.
#[derive(Debug, Clone)]
pub struct WorldSimEngine {
    catalog: WorldSimCatalog,
    rng_state: u64,
    ticks_emitted: u64,
    settlement_states: HashMap<String, SettlementSimState>,
    recent_categories: VecDeque<String>,
    recent_event_kinds: VecDeque<String>,
}

/// Returns true if an NPC profile is a genuine living adult named resident suitable for
/// WorldSim stories (filters out test dummies, furniture markers, Daedric voices, Sovngarde
/// spirits, generic unnamed placeholders, and children, M24-1 #443/#456).
pub fn is_valid_world_sim_npc(npc: &NpcProfile) -> bool {
    if npc.is_dead {
        return false;
    }
    let name = npc.name.trim();
    if name.is_empty() || name.len() < 2 {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    const BLOCKED_SUBSTRINGS: &[&str] = &[
        "test",
        "do not delete",
        "fish hatchery",
        "hatchery",
        "planter",
        "marker",
        "trigger",
        "dummy",
        "activator",
        "voice of ",
        "ghost of ",
        "affable gent",
        "desperate gambler",
        "unemployed laborer",
        "sickly farmer",
        "enthralled wizard",
        "headsman",
    ];
    if BLOCKED_SUBSTRINGS.iter().any(|b| lower.contains(b)) {
        return false;
    }
    const BLOCKED_EXACT: &[&str] = &[
        "urchin",
        "haming",
        "dorthe",
        "braith",
        "frodnar",
        "mephala",
        "nocturnal",
        "tsun",
        "farmer",
        "thief",
        "bandit",
        "courier",
        "guard",
    ];
    if BLOCKED_EXACT.iter().any(|b| lower == *b) {
        return false;
    }
    true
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
            settlement_states: HashMap::new(),
            recent_categories: VecDeque::new(),
            recent_event_kinds: VecDeque::new(),
        }
    }

    /// Returns a snapshot of the tracked state for `location_id` (if initialized).
    pub fn settlement_state(&self, location_id: &str) -> Option<&SettlementSimState> {
        self.settlement_states.get(location_id)
    }

    /// Returns all tracked settlement states (for dashboard/debug inspection).
    pub fn all_settlement_states(&self) -> Vec<SettlementSimState> {
        let mut out: Vec<SettlementSimState> = self.settlement_states.values().cloned().collect();
        out.sort_by(|a, b| a.location_id.cmp(&b.location_id));
        out
    }

    /// Applies an external world/player event impact directly to a settlement's live simulation state.
    pub fn record_external_impact(&mut self, location_id: &str, event_kind: &str) {
        let st = self
            .settlement_states
            .entry(location_id.to_string())
            .or_insert_with(|| SettlementSimState::default_for(location_id));
        let lower = event_kind.to_ascii_lowercase();
        if lower.contains("raid") || lower.contains("ambush") || lower.contains("murder") || lower.contains("assault") {
            st.security = (st.security - 0.14).clamp(0.0, 1.0);
            st.prosperity = (st.prosperity - 0.10).clamp(0.0, 1.0);
            st.unrest = (st.unrest + 0.12).clamp(0.0, 1.0);
            st.recent_raids = st.recent_raids.saturating_add(1);
        } else if lower.contains("theft") || lower.contains("robbery") || lower.contains("heist") {
            st.security = (st.security - 0.08).clamp(0.0, 1.0);
            st.prosperity = (st.prosperity - 0.07).clamp(0.0, 1.0);
            st.unrest = (st.unrest + 0.06).clamp(0.0, 1.0);
        } else if lower.contains("harvest") || lower.contains("caravan") || lower.contains("trade") {
            st.prosperity = (st.prosperity + 0.10).clamp(0.0, 1.0);
            st.food_supply = (st.food_supply + 0.10).clamp(0.0, 1.0);
            st.unrest = (st.unrest - 0.08).clamp(0.0, 1.0);
        } else if lower.contains("livestock") || lower.contains("wolf") || lower.contains("beast") {
            st.food_supply = (st.food_supply - 0.12).clamp(0.0, 1.0);
            st.security = (st.security - 0.06).clamp(0.0, 1.0);
        } else if lower.contains("unrest") || lower.contains("dispute") || lower.contains("skirmish") {
            st.unrest = (st.unrest + 0.10).clamp(0.0, 1.0);
            st.security = (st.security - 0.05).clamp(0.0, 1.0);
        } else if lower.contains("arcane") || lower.contains("dwemer") || lower.contains("resurrection") {
            st.arcane_anomaly = (st.arcane_anomaly + 0.12).clamp(0.0, 1.0);
        } else if lower.contains("quest_completed") || lower.contains("bounty") {
            st.security = (st.security + 0.12).clamp(0.0, 1.0);
            st.unrest = (st.unrest - 0.12).clamp(0.0, 1.0);
            st.prosperity = (st.prosperity + 0.06).clamp(0.0, 1.0);
        }
        // Causal cross-metric coupling: severe economic decline fuels unrest.
        if st.prosperity < 0.35 {
            st.unrest = (st.unrest + 0.08).clamp(0.0, 1.0);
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

    /// Backward-compatible alias for [`WorldSimEngine::step`].
    pub fn step_mock(
        &mut self,
        world_pack: &WorldPack,
        game_time_hours: f64,
    ) -> Option<WorldSimOutput> {
        self.step(world_pack, game_time_hours)
    }

    /// Advances the stateful full-world offline simulation by one causal tick (M24-3, #455):
    /// - Lazily initializes state for every settlement in `world_pack.locations`.
    /// - Picks a settlement prioritizing acute causal pressure (low security / low prosperity / high unrest)
    ///   or least-recently-simulated settlements.
    /// - Selects a lore-diverse template matching the settlement's causal state while enforcing
    ///   theme/category anti-repetition (`#463`).
    /// - Mutates settlement prosperity/security/unrest/food_supply and records `SettlementStateTransition`.
    pub fn step(
        &mut self,
        world_pack: &WorldPack,
        game_time_hours: f64,
    ) -> Option<WorldSimOutput> {
        if self.catalog.templates.is_empty() || world_pack.locations.is_empty() {
            return None;
        }

        // Ensure all settlements in world_pack have initialized state.
        for loc in &world_pack.locations {
            self.settlement_states
                .entry(loc.id.clone())
                .or_insert_with(|| SettlementSimState::default_for(&loc.id));
        }

        // M24-1 (#443, #456): Collect only valid living adult named NPCs.
        let living_npcs: Vec<&NpcProfile> = world_pack
            .npcs
            .iter()
            .filter(|n| is_valid_world_sim_npc(n))
            .collect();

        // 1. Choose settlement with STARVATION-FREE oldest-tick-first coverage (M27-1, #510):
        //    Always select from the least-recently-simulated settlements (minimum `last_event_tick`)
        //    so all 15+ Skyrim holds & towns visibly evolve without 3-city bias. Tie-break by
        //    acute causal crisis pressure first, then deterministic PRNG.
        let populated: Vec<usize> = world_pack
            .locations
            .iter()
            .enumerate()
            .filter(|(_, loc)| living_npcs.iter().any(|n| n.current_location == loc.id))
            .map(|(i, _)| i)
            .collect();
        let eligible_pool: Vec<usize> = if !populated.is_empty() {
            populated
        } else {
            (0..world_pack.locations.len()).collect()
        };

        let min_tick = eligible_pool
            .iter()
            .map(|&i| {
                self.settlement_states
                    .get(&world_pack.locations[i].id)
                    .map(|s| s.last_event_tick)
                    .unwrap_or(0)
            })
            .min()
            .unwrap_or(0);

        let least_recent: Vec<usize> = eligible_pool
            .iter()
            .copied()
            .filter(|&i| {
                self.settlement_states
                    .get(&world_pack.locations[i].id)
                    .map(|s| s.last_event_tick)
                    .unwrap_or(0)
                    == min_tick
            })
            .collect();

        let crisis_in_tier: Vec<usize> = least_recent
            .iter()
            .copied()
            .filter(|&i| {
                self.settlement_states
                    .get(&world_pack.locations[i].id)
                    .map(|s| {
                        s.unrest >= 0.65
                            || s.prosperity <= 0.35
                            || s.security <= 0.35
                            || s.food_supply <= 0.35
                    })
                    .unwrap_or(false)
            })
            .collect();

        let loc_idx = if !crisis_in_tier.is_empty() {
            crisis_in_tier[self.pick_index(crisis_in_tier.len())]
        } else {
            least_recent[self.pick_index(least_recent.len())]
        };
        let location = &world_pack.locations[loc_idx];
        let loc_state_before = self
            .settlement_states
            .get(&location.id)
            .cloned()
            .unwrap_or_else(|| SettlementSimState::default_for(&location.id));

        // 2. Choose causal theme & template with anti-repetition (#463).
        let (preferred_categories, trigger_reason): (Vec<&str>, String) =
            if loc_state_before.unrest >= 0.65 || loc_state_before.prosperity <= 0.35 {
                (
                    vec!["unrest", "politics", "culture", "crime"],
                    "low_prosperity_unrest_escalation".to_string(),
                )
            } else if loc_state_before.security <= 0.35 {
                (
                    vec!["threat", "crime", "wildlife", "politics"],
                    "low_security_bandit_pressure".to_string(),
                )
            } else if loc_state_before.food_supply <= 0.40 {
                (
                    vec!["rural", "trade", "wildlife"],
                    "food_and_livestock_strain".to_string(),
                )
            } else {
                (vec![], "autonomous_living_world_pulse".to_string())
            };

        let mut candidate_tmpls: Vec<usize> = self
            .catalog
            .templates
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                let not_recent_kind = !self.recent_event_kinds.contains(&t.event_kind);
                let not_recent_cat = !self.recent_categories.contains(&t.category);
                let matches_causal = preferred_categories.is_empty()
                    || preferred_categories.iter().any(|c| t.category == *c);
                let matches_affinity = t.settlement_affinity.is_empty()
                    || t.settlement_affinity
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(&location.id));
                not_recent_kind && not_recent_cat && matches_causal && matches_affinity
            })
            .map(|(i, _)| i)
            .collect();

        if candidate_tmpls.is_empty() {
            // Relax category anti-repetition while still avoiding exact same event_kind.
            candidate_tmpls = self
                .catalog
                .templates
                .iter()
                .enumerate()
                .filter(|(_, t)| !self.recent_event_kinds.contains(&t.event_kind))
                .map(|(i, _)| i)
                .collect();
        }
        if candidate_tmpls.is_empty() {
            candidate_tmpls = (0..self.catalog.templates.len()).collect();
        }

        let tmpl_idx = candidate_tmpls[self.pick_index(candidate_tmpls.len())];
        let tmpl = self.catalog.templates[tmpl_idx].clone();

        // Update anti-repetition ring buffers.
        self.recent_categories.push_back(tmpl.category.clone());
        while self.recent_categories.len() > 4 {
            self.recent_categories.pop_front();
        }
        self.recent_event_kinds.push_back(tmpl.event_kind.clone());
        while self.recent_event_kinds.len() > 5 {
            self.recent_event_kinds.pop_front();
        }

        // Apply causal state transition to the chosen settlement.
        self.record_external_impact(&location.id, &tmpl.event_kind);
        if let Some(st) = self.settlement_states.get_mut(&location.id) {
            st.last_event_tick = self.ticks_emitted + 1;
        }
        let loc_state_after = self
            .settlement_states
            .get(&location.id)
            .cloned()
            .unwrap_or_else(|| loc_state_before.clone());

        let state_transition = Some(SettlementStateTransition {
            location_id: location.id.clone(),
            trigger_reason,
            prosperity_before: loc_state_before.prosperity,
            prosperity_after: loc_state_after.prosperity,
            security_before: loc_state_before.security,
            security_after: loc_state_after.security,
            unrest_before: loc_state_before.unrest,
            unrest_after: loc_state_after.unrest,
            food_before: loc_state_before.food_supply,
            food_after: loc_state_after.food_supply,
        });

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
            state_transition,
            visibility: tmpl.visibility,
            visible_staging: tmpl.visible_staging,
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
                    mood_score: 50,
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
                    mood_score: 50,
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
                    mood_score: 50,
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
                    mood_score: 50,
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
        assert!(catalog.templates.len() >= 24);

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

    #[test]
    fn m24_1_world_sim_npc_filter_blocks_test_child_and_furniture_actors() {
        let base = load_skyrim_world_pack().npcs[0].clone();
        let make = |name: &str, dead: bool| {
            let mut n = base.clone();
            n.id = format!("id_{name}");
            n.name = name.into();
            n.is_dead = dead;
            n
        };
        assert!(!is_valid_world_sim_npc(&make("Fish Hatchery", false)));
        assert!(!is_valid_world_sim_npc(&make("TestCarryFirewood", false)));
        assert!(!is_valid_world_sim_npc(&make("Do Not Delete Me - needed for export", false)));
        assert!(!is_valid_world_sim_npc(&make("Haming", false)));
        assert!(!is_valid_world_sim_npc(&make("Urchin", false)));
        assert!(!is_valid_world_sim_npc(&make("Nocturnal", false)));
        assert!(!is_valid_world_sim_npc(&make("Alvor", true)));
        assert!(is_valid_world_sim_npc(&make("Alvor", false)));
        assert!(is_valid_world_sim_npc(&make("Belethor", false)));
    }

    #[test]
    fn m24_3_stateful_world_sim_causal_transitions_and_diversity() {
        let pack = load_skyrim_world_pack();
        let mut engine = WorldSimEngine::new(catalogs::skyrim_living_world_catalog(), 42);

        // 1. Causal pressure: repeated caravan raids lower prosperity & security and raise unrest.
        engine.record_external_impact("whiterun", "caravan_ambush");
        engine.record_external_impact("whiterun", "caravan_ambush");
        engine.record_external_impact("whiterun", "caravan_ambush");
        let st = engine.settlement_state("whiterun").expect("whiterun state");
        assert!(st.prosperity < 0.40, "raids must lower prosperity: {}", st.prosperity);
        assert!(st.security < 0.30, "raids must lower security: {}", st.security);
        assert!(st.unrest > 0.50, "raids must raise unrest: {}", st.unrest);

        // 2. Theme anti-repetition & Tamriel diversity across 50 ticks.
        let mut categories = std::collections::HashSet::new();
        let mut last_kind = String::new();
        let mut saw_transition = false;
        for i in 0..50 {
            let out = engine.step(&pack, 10.0 + i as f64 * 0.5).expect("step output");
            assert_ne!(out.event.event_kind, last_kind, "consecutive event_kinds must not repeat");
            last_kind = out.event.event_kind.clone();
            categories.insert(out.category.clone());
            if out.state_transition.is_some() {
                saw_transition = true;
            }
        }
        assert!(saw_transition, "expected causal SettlementStateTransition");
        assert!(
            categories.len() >= 6,
            "expected >= 6 diverse Tamriel categories over 50 ticks, got: {categories:?}"
        );
    }

    #[test]
    fn m27_1_starvation_free_15_settlement_coverage_and_dual_layer_visibility() {
        let pack = load_skyrim_world_pack();
        let catalog = skyrim_living_world_catalog();
        assert!(
            catalog.templates.len() >= 50,
            "expected expanded M27-1 catalog (>= 50 templates), got {}",
            catalog.templates.len()
        );
        let mut engine = WorldSimEngine::new(catalog, 27_001);

        let mut visited_settlements = std::collections::HashSet::new();
        let mut saw_visible = false;
        let mut saw_invisible = false;
        let mut saw_civic_or_econ = false;
        for i in 0..15 {
            let out = engine
                .step(&pack, 10.0 + i as f64 * 0.5)
                .expect("step output");
            visited_settlements.insert(out.event.location_id.clone());
            match out.visibility {
                EventVisibility::Visible => {
                    saw_visible = true;
                    assert!(
                        out.visible_staging.is_some(),
                        "Visible event {} must carry VisibleStagingHint",
                        out.event.event_kind
                    );
                }
                EventVisibility::Invisible => saw_invisible = true,
            }
            if matches!(
                out.category.as_str(),
                "civic" | "economy" | "culture" | "infrastructure" | "trade" | "craft"
            ) {
                saw_civic_or_econ = true;
            }
        }
        assert_eq!(
            visited_settlements.len(),
            15,
            "15 consecutive ticks must cover 15 distinct Skyrim settlements without starvation, got: {visited_settlements:?}"
        );
        assert!(saw_visible, "expected at least one Visible embodied event");
        assert!(saw_invisible, "expected at least one Invisible narrative event");
        assert!(
            saw_civic_or_econ,
            "expected civic/economic/cultural/infrastructure events alongside conflict"
        );
    }

    #[tokio::test]
    async fn m27_1_tamriel_geopolitics_relations_and_border_hold_zero_hivemind() {
        let pack = load_skyrim_world_pack();
        let kg = SqliteKnowledgeGraph::in_memory().unwrap();
        let root = kg.init_from_world_pack(&pack, 0.0).await.unwrap();

        let mut geo = TamrielGeopoliticsEngine::new(0);
        let before = geo.relation("morrowind", "skyrim");
        let out = geo.step(14.0).expect("geopolitics step");
        assert_eq!(out.event.event_kind, "ebony_ash_yam_trade_scandal");
        let after = geo.relation("morrowind", "skyrim");
        assert!(
            after.trade < before.trade && after.tension > before.tension,
            "trade scandal must lower trade and raise tension: before={before:?} after={after:?}"
        );

        let new_commit = commit_geopolitical_output(&kg, &root, &out).await.unwrap();

        // Border hold (Windhelm) receives [RUMOR] knowledge immediately; inland Whiterun does NOT (INV-1).
        let windhelm_npc = pack
            .npcs
            .iter()
            .find(|n| n.current_location == "windhelm")
            .expect("windhelm npc");
        let whiterun_npc = pack
            .npcs
            .iter()
            .find(|n| n.current_location == "whiterun")
            .expect("whiterun npc");

        let windhelm_view = kg
            .query_for_npc(&new_commit, &windhelm_npc.id, 14.0)
            .await
            .unwrap();
        let whiterun_view = kg
            .query_for_npc(&new_commit, &whiterun_npc.id, 14.0)
            .await
            .unwrap();

        assert!(
            windhelm_view.nodes.iter().any(|n| n.id == out.event.id),
            "border hold Windhelm must receive Morrowind geopolitical rumor"
        );
        assert!(
            !whiterun_view.nodes.iter().any(|n| n.id == out.event.id),
            "inland hold Whiterun must NOT know Morrowind border news before rumor propagation (INV-1)"
        );
    }
}
