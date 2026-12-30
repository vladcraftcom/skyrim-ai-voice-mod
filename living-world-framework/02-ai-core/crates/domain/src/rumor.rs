use crate::model::{
    AclGrant, AclScope, EDGE_BLAST_RADIUS, EDGE_WITNESSED_BY, EntityId, GraphEdge, NpcProfile,
    PropagationRadius, ReputationSnapshot, SettlementTier, WorldEvent,
};
use crate::ports::{PropagationPolicyPort, ToolDefinition, ToolKind};
use crate::world_pack::WorldPack;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

/// Number of in-game hours in one Skyrim calendar day (M32-1, journal#625).
pub const GAME_HOURS_PER_DAY: f64 = 24.0;

/// Returns the discrete 0-based in-game day index for `game_time_hours` (`floor(hours / 24.0)`).
pub fn game_day_index(game_time_hours: f64) -> i64 {
    if !game_time_hours.is_finite() {
        return 0;
    }
    (game_time_hours / GAME_HOURS_PER_DAY).floor() as i64
}

/// Neutral universal MCP tool name for spreading everyday gossip, local news, or deliberate bait
/// across settlements via word of mouth (Milestone 58 / journal#1013, journal#1018).
pub const TOOL_SPREAD_WORD: &str = "spread_word";

/// Backward-compatible alias for `TOOL_SPREAD_WORD` (journal#1014).
pub const TOOL_SEED_RUMOR: &str = "seed_rumor";

/// Conscious loyalty & risk discretion directive injected into NPC prompts (journal#1018).
pub const WORD_OF_MOUTH_DISCRETION_DIRECTIVE: &str = "[WORD OF MOUTH & DISCRETION]: You have the `spread_word` tool to pass local talk, street gossip, sightings, or deliberate stories along to townsfolk so they travel across Skyrim. Share harmless everyday gossip and local happenings freely (e.g. a stranger waving a weapon in the market, strange sightings, tavern chatter). However, exercise conscious loyalty and self-preservation: NEVER casually leak sensitive, compromising, or dangerous secrets that would endanger your hold, your Jarl, your allies, or yourself (such as exposing a covert trap) UNLESS spreading that exact cover story is an explicit mission/order or serves your deliberate motive.";

/// Semantic framing of a word-of-mouth rumor (Milestone 58 / journal#1018).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RumorKind {
    /// Everyday street chatter, tavern talk, local observations.
    #[default]
    Gossip,
    /// Public news or warnings worth passing along the roads.
    News,
    /// Deliberate cover story / honeypot planted to draw out a specific party or antagonist.
    Bait,
}

impl RumorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RumorKind::Gossip => "gossip",
            RumorKind::News => "news",
            RumorKind::Bait => "bait",
        }
    }
}

/// Game-agnostic validated request produced by `spread_word` / `seed_rumor` (Milestone 58 / P-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedRumorRequest {
    pub topic: String,
    pub summary: String,
    #[serde(default)]
    pub rumor_kind: RumorKind,
    #[serde(default)]
    pub is_bait: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_archetype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendezvous_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_location: Option<String>,
}

/// Neutral universal MCP tool definition for `spread_word` (journal#1014, journal#1018).
pub fn spread_word_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SPREAD_WORD.to_string(),
        description: "Pass along everyday street gossip, local news, sightings, or a deliberate cover story/bait to people in your hold so word spreads from person to person across settlements. Use freely for ordinary local talk; for sensitive or compromising secrets, only spread them if it is an approved cover story/mission or serves your deliberate goal.".to_string(),
        parameters_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "topic": {
                    "type": "string",
                    "description": "Short 2-6 word subject of the talk (e.g. 'Necromancer Staff in Whiterun', 'Armed stranger in market')."
                },
                "summary": {
                    "type": "string",
                    "description": "1-2 natural in-world sentences describing what people will repeat."
                },
                "rumor_kind": {
                    "type": "string",
                    "enum": ["gossip", "news", "bait"],
                    "description": "Type of word-of-mouth: 'gossip' (everyday talk), 'news' (local event/warning), or 'bait' (deliberate honeypot/lure story). Defaults to 'gossip'."
                },
                "is_bait": {
                    "type": "boolean",
                    "description": "Optional boolean flag; true when this story is intentionally planted to draw out someone interested (automatically true when rumor_kind is 'bait')."
                },
                "target_archetype": {
                    "type": "string",
                    "description": "Optional archetype who might take interest in this story (e.g. 'necromancer', 'bandit', 'assassin', 'merchant')."
                },
                "rendezvous_location": {
                    "type": "string",
                    "description": "Optional settlement or hold where an interested party might seek contact (e.g. 'whiterun', 'riverwood', 'rorikstead')."
                },
                "origin_location": {
                    "type": "string",
                    "description": "Optional settlement where the word starts; defaults to your current location."
                }
            },
            "required": ["topic", "summary"]
        }),
        kind: ToolKind::Action,
    }
}

/// Parses and validates a `spread_word` / `seed_rumor` tool JSON payload.
pub fn parse_seed_rumor_request(args: &serde_json::Value) -> Option<SeedRumorRequest> {
    let topic = args
        .get("topic")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let raw_kind = args
        .get("rumor_kind")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let explicit_bait = args
        .get("is_bait")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let rumor_kind = match raw_kind.as_deref() {
        Some("bait") | Some("honeypot") | Some("lure") => RumorKind::Bait,
        Some("news") | Some("warning") => RumorKind::News,
        Some("gossip") | Some("chatter") => RumorKind::Gossip,
        _ if explicit_bait => RumorKind::Bait,
        _ => RumorKind::Gossip,
    };
    let is_bait = explicit_bait || rumor_kind == RumorKind::Bait;

    let clean_opt = |key: &str| -> Option<String> {
        args.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    Some(SeedRumorRequest {
        topic,
        summary,
        rumor_kind,
        is_bait,
        target_archetype: clean_opt("target_archetype"),
        rendezvous_location: clean_opt("rendezvous_location"),
        origin_location: clean_opt("origin_location"),
    })
}

/// Active rumor propagation strategy (M32-1, journal#625).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RumorPropagationMode {
    /// Daily in-game cron (`1 graph edge = 1 in-game day`, default since M32).
    #[default]
    DailyCron,
    /// Legacy continuous road `travel_hours` weighted by settlement tier & significance.
    RoadHours,
}

/// One settlement reached by a rumor wave at `current_game_time` (journal#210, journal#213).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReachedSettlement {
    pub location_id: EntityId,
    pub location_name: String,
    pub hops: u32,
    pub certainty: f32,
    pub known_since_game_time: f64,
    pub npc_count: usize,
    pub distortion_note: Option<String>,
}

/// Structured Rumor Wave snapshot for a `WorldEvent` across all Skyrim holds & NPCs (Zero-LLM).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RumorWaveSnapshot {
    pub event_id: EntityId,
    pub event_kind: String,
    pub summary: String,
    pub origin_location_id: EntityId,
    pub origin_location_name: String,
    pub event_game_time: f64,
    pub significance: f32,
    pub reputation_delta: f32,
    pub propagation_radius: PropagationRadius,
    pub direct_witness_ids: Vec<EntityId>,
    pub direct_witness_count: usize,
    pub reached_settlements: Vec<ReachedSettlement>,
    pub reached_factions: Vec<EntityId>,
    pub informed_npc_count: usize,
    pub total_npc_count: usize,
    pub informed_npc_ids_sample: Vec<EntityId>,
}

/// Computes live rumor wave propagation snapshots for all `events` at `current_game_time`
/// using the legacy continuous road-hours math (kept for backward compatibility).
pub fn compute_rumor_waves(
    world_pack: &WorldPack,
    events: &[WorldEvent],
    current_game_time: f64,
) -> Vec<RumorWaveSnapshot> {
    compute_rumor_waves_with_mode(
        world_pack,
        events,
        current_game_time,
        RumorPropagationMode::RoadHours,
    )
}

/// Computes live rumor wave propagation snapshots for all `events` at `current_game_time`
/// using the selected [`RumorPropagationMode`] (M32-1, journal#625).
pub fn compute_rumor_waves_with_mode(
    world_pack: &WorldPack,
    events: &[WorldEvent],
    current_game_time: f64,
    mode: RumorPropagationMode,
) -> Vec<RumorWaveSnapshot> {
    let loc_names: HashMap<&str, &str> = world_pack
        .locations
        .iter()
        .map(|l| (l.id.as_str(), l.name.as_str()))
        .collect();
    let factions_by_id: HashMap<&str, f64> = world_pack
        .factions
        .iter()
        .map(|f| (f.id.as_str(), f.internal_spread_hours))
        .collect();
    let mut npcs_by_loc: HashMap<&str, Vec<&str>> = HashMap::new();
    for npc in &world_pack.npcs {
        npcs_by_loc
            .entry(npc.current_location.as_str())
            .or_default()
            .push(npc.id.as_str());
    }
    let total_npc_count = world_pack.npcs.len();

    let mut waves = Vec::with_capacity(events.len());
    for event in events {
        let elapsed = current_game_time - event.game_time;
        let origin_name = loc_names
            .get(event.location_id.as_str())
            .copied()
            .unwrap_or(&event.location_id)
            .to_string();

        if event.witnesses.is_empty() || elapsed < 0.0 {
            waves.push(RumorWaveSnapshot {
                event_id: event.id.clone(),
                event_kind: event.event_kind.clone(),
                summary: event.summary.clone(),
                origin_location_id: event.location_id.clone(),
                origin_location_name: origin_name,
                event_game_time: event.game_time,
                significance: event.significance,
                reputation_delta: event.reputation_delta,
                propagation_radius: event.propagation_radius,
                direct_witness_ids: event.witnesses.clone(),
                direct_witness_count: event.witnesses.len(),
                reached_settlements: vec![],
                reached_factions: vec![],
                informed_npc_count: 0,
                total_npc_count,
                informed_npc_ids_sample: vec![],
            });
            continue;
        }

        let mut informed: HashSet<String> = event.witnesses.iter().cloned().collect();
        let mut reached_settlements = Vec::new();
        let mut reached_factions = Vec::new();

        if event.propagation_radius != PropagationRadius::WitnessesOnly {
            let max_hops = match event.propagation_radius {
                PropagationRadius::MaxHops(h) => Some(h),
                PropagationRadius::Unbounded => None,
                PropagationRadius::WitnessesOnly => unreachable!(),
            };

            match mode {
                RumorPropagationMode::DailyCron => {
                    let event_day = game_day_index(event.game_time);
                    let cur_day = game_day_index(current_game_time);
                    let days_elapsed = (cur_day - event_day).max(0) as u32;
                    let paths = DailyHopPropagator::bfs_hop_paths(world_pack, &event.location_id);
                    for (loc_id, (hops, _prev)) in paths {
                        if let Some(limit) = max_hops
                            && hops > limit
                        {
                            continue;
                        }
                        if days_elapsed >= hops {
                            let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                            let distortion_note = if hops >= 2 {
                                Some(format!(
                                    "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                    origin_name
                                ))
                            } else {
                                None
                            };
                            let loc_npcs = npcs_by_loc
                                .get(loc_id.as_str())
                                .map(|v| v.as_slice())
                                .unwrap_or(&[]);
                            for nid in loc_npcs {
                                informed.insert((*nid).to_string());
                            }
                            let known_since = if hops == 0 {
                                event.game_time
                            } else {
                                ((event_day + hops as i64) as f64) * GAME_HOURS_PER_DAY
                            };
                            reached_settlements.push(ReachedSettlement {
                                location_name: loc_names
                                    .get(loc_id.as_str())
                                    .copied()
                                    .unwrap_or(&loc_id)
                                    .to_string(),
                                location_id: loc_id,
                                hops,
                                certainty,
                                known_since_game_time: known_since,
                                npc_count: loc_npcs.len(),
                                distortion_note,
                            });
                        }
                    }
                }
                RumorPropagationMode::RoadHours => {
                    let paths = GraphDistancePropagator::shortest_paths(
                        world_pack,
                        &event.location_id,
                        event.significance,
                    );
                    for (loc_id, (travel_hours, hops)) in paths {
                        if let Some(limit) = max_hops
                            && hops > limit
                        {
                            continue;
                        }
                        if elapsed >= travel_hours {
                            let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                            let distortion_note = if hops >= 2 {
                                Some(format!(
                                    "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                    origin_name
                                ))
                            } else {
                                None
                            };
                            let loc_npcs = npcs_by_loc
                                .get(loc_id.as_str())
                                .map(|v| v.as_slice())
                                .unwrap_or(&[]);
                            for nid in loc_npcs {
                                informed.insert((*nid).to_string());
                            }
                            reached_settlements.push(ReachedSettlement {
                                location_name: loc_names
                                    .get(loc_id.as_str())
                                    .copied()
                                    .unwrap_or(&loc_id)
                                    .to_string(),
                                location_id: loc_id,
                                hops,
                                certainty,
                                known_since_game_time: event.game_time + travel_hours,
                                npc_count: loc_npcs.len(),
                                distortion_note,
                            });
                        }
                    }
                }
            }
            reached_settlements.sort_by(|a, b| {
                a.hops
                    .cmp(&b.hops)
                    .then_with(|| a.location_id.cmp(&b.location_id))
            });

            for fid in &event.involved_factions {
                let reached = match mode {
                    RumorPropagationMode::DailyCron => {
                        let days_elapsed =
                            (game_day_index(current_game_time) - game_day_index(event.game_time))
                                .max(0) as u32;
                        days_elapsed >= 1
                    }
                    RumorPropagationMode::RoadHours => {
                        let spread_hours = factions_by_id.get(fid.as_str()).copied().unwrap_or(6.0);
                        elapsed >= spread_hours
                    }
                };
                if reached {
                    reached_factions.push(fid.clone());
                    for npc in &world_pack.npcs {
                        if npc.factions.iter().any(|f| f == fid) {
                            informed.insert(npc.id.clone());
                        }
                    }
                }
            }
        }

        let mut sample: Vec<String> = informed.iter().cloned().collect();
        sample.sort();
        let informed_npc_count = sample.len();
        sample.truncate(40);

        waves.push(RumorWaveSnapshot {
            event_id: event.id.clone(),
            event_kind: event.event_kind.clone(),
            summary: event.summary.clone(),
            origin_location_id: event.location_id.clone(),
            origin_location_name: origin_name,
            event_game_time: event.game_time,
            significance: event.significance,
            reputation_delta: event.reputation_delta,
            propagation_radius: event.propagation_radius,
            direct_witness_ids: event.witnesses.clone(),
            direct_witness_count: event.witnesses.len(),
            reached_settlements,
            reached_factions,
            informed_npc_count,
            total_npc_count,
            informed_npc_ids_sample: sample,
        });
    }

    waves.sort_by(|a, b| {
        b.event_game_time
            .total_cmp(&a.event_game_time)
            .then_with(|| a.event_id.cmp(&b.event_id))
    });
    waves
}

/// Propagates news/rumors across locations and factions based on road travel hours
/// and settlement tier (major cities receive news rapidly; remote villages slowly with lower certainty).
#[derive(Debug, Default, Clone)]
pub struct GraphDistancePropagator;

#[derive(Debug, Clone)]
struct QueueEntry {
    hours: f64,
    hops: u32,
    location_id: EntityId,
}

impl PartialEq for QueueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.hours.to_bits() == other.hours.to_bits() && self.hops == other.hops
    }
}

impl Eq for QueueEntry {}

impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .hours
            .total_cmp(&self.hours)
            .then_with(|| other.hops.cmp(&self.hops))
    }
}

impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl GraphDistancePropagator {
    fn tier_multiplier(tier: &SettlementTier) -> f64 {
        match tier {
            SettlementTier::MajorCity => 0.75,
            SettlementTier::Town => 1.0,
            SettlementTier::RemoteVillage => 1.8,
            SettlementTier::Wilderness => 2.5,
        }
    }

    fn shortest_paths(
        world_pack: &WorldPack,
        origin: &str,
        significance: f32,
    ) -> HashMap<EntityId, (f64, u32)> {
        let mut adj: HashMap<&str, Vec<(&str, f64)>> = HashMap::new();
        for road in &world_pack.roads {
            adj.entry(road.from.as_str())
                .or_default()
                .push((road.to.as_str(), road.travel_hours));
            adj.entry(road.to.as_str())
                .or_default()
                .push((road.from.as_str(), road.travel_hours));
        }

        let tiers: HashMap<&str, &SettlementTier> = world_pack
            .locations
            .iter()
            .map(|l| (l.id.as_str(), &l.tier))
            .collect();

        // High-significance events (e.g. dragon attack, 1.0) travel faster than minor gossip (0.2).
        let speed_factor = 1.5 - (significance.clamp(0.1, 1.0) as f64 * 0.8);

        let mut dist: HashMap<EntityId, (f64, u32)> = HashMap::new();
        let mut heap = BinaryHeap::new();

        dist.insert(origin.to_string(), (0.0, 0));
        heap.push(QueueEntry {
            hours: 0.0,
            hops: 0,
            location_id: origin.to_string(),
        });

        while let Some(QueueEntry {
            hours,
            hops,
            location_id,
        }) = heap.pop()
        {
            if let Some(&(best_h, _)) = dist.get(&location_id)
                && hours > best_h + f64::EPSILON
            {
                continue;
            }
            if let Some(neighbors) = adj.get(location_id.as_str()) {
                for &(next, base_hours) in neighbors {
                    let tier_mult = tiers
                        .get(next)
                        .map(|t| Self::tier_multiplier(t))
                        .unwrap_or(1.0);
                    let next_hours = hours + base_hours * tier_mult * speed_factor;
                    let next_hops = hops + 1;

                    let better = match dist.get(next) {
                        None => true,
                        Some(&(prev_h, _)) => next_hours < prev_h,
                    };
                    if better {
                        dist.insert(next.to_string(), (next_hours, next_hops));
                        heap.push(QueueEntry {
                            hours: next_hours,
                            hops: next_hops,
                            location_id: next.to_string(),
                        });
                    }
                }
            }
        }

        dist
    }
}

impl PropagationPolicyPort for GraphDistancePropagator {
    fn compute_new_grants(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        existing_grants: &[AclGrant],
        current_game_time: f64,
    ) -> Vec<AclGrant> {
        let existing_keys: HashSet<(&str, &AclScope)> = existing_grants
            .iter()
            .map(|g| (g.node_id.as_str(), &g.scope))
            .collect();

        let factions_by_id: HashMap<&str, f64> = world_pack
            .factions
            .iter()
            .map(|f| (f.id.as_str(), f.internal_spread_hours))
            .collect();

        let mut new_grants = Vec::new();

        for event in events {
            // INV-1 (Zero-Witness Silence): unwitnessed events NEVER propagate or become known.
            if event.witnesses.is_empty() {
                continue;
            }

            let elapsed = current_game_time - event.game_time;
            if elapsed < 0.0 {
                continue;
            }

            // 1. Direct witnesses know immediately with certainty 1.0.
            for witness in &event.witnesses {
                let scope = AclScope::Npc(witness.clone());
                if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                    let prov = match event.perception_channel {
                        crate::PerceptionChannel::Hearing => crate::EpistemicProvenance::HeardNearby {
                            muffled_by_wall: false,
                        },
                        _ => crate::EpistemicProvenance::SawFirsthand,
                    };
                    new_grants.push(AclGrant {
                        node_id: event.id.clone(),
                        scope,
                        known_since_game_time: event.game_time,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(prov),
                    });
                }
            }

            // P-2: WitnessesOnly events never spread beyond direct witnesses.
            let max_hops = match event.propagation_radius {
                PropagationRadius::WitnessesOnly => continue,
                PropagationRadius::MaxHops(h) => Some(h),
                PropagationRadius::Unbounded => None,
            };

            // 2. Geographic rumor wave across roads & settlement tiers within PropagationRadius.
            let paths = Self::shortest_paths(world_pack, &event.location_id, event.significance);
            for (loc_id, (travel_hours, hops)) in paths {
                if let Some(limit) = max_hops
                    && hops > limit
                {
                    continue;
                }
                if elapsed >= travel_hours {
                    let scope = AclScope::Location(loc_id.clone());
                    if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                        let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                        let distortion_note = if hops >= 2 {
                            Some(format!(
                                "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                event.location_id
                            ))
                        } else {
                            None
                        };
                        new_grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope,
                            known_since_game_time: event.game_time + travel_hours,
                            certainty,
                            distortion_note,
                            provenance: Some(crate::EpistemicProvenance::RumorViaRoad {
                                origin_location: event.location_id.clone(),
                                hops,
                                from_location: None,
                            }),
                        });
                    }
                }
            }

            // 3. Faction channels spread internally to members (when radius allows beyond witnesses).
            for faction_id in &event.involved_factions {
                let spread_hours = factions_by_id
                    .get(faction_id.as_str())
                    .copied()
                    .unwrap_or(6.0);
                if elapsed >= spread_hours {
                    let scope = AclScope::Faction(faction_id.clone());
                    if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                        new_grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope,
                            known_since_game_time: event.game_time + spread_hours,
                            certainty: 0.9,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::RumorViaFaction {
                                faction_id: faction_id.clone(),
                            }),
                        });
                    }
                }
            }
        }

        new_grants
    }

    fn evaluate_for_npc(
        &self,
        world_pack: &WorldPack,
        npc: &NpcProfile,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> (Vec<AclGrant>, ReputationSnapshot) {
        let factions_by_id: HashMap<&str, f64> = world_pack
            .factions
            .iter()
            .map(|f| (f.id.as_str(), f.internal_spread_hours))
            .collect();
        let npc_factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();

        let mut grants = Vec::new();
        let mut personal = npc.player_relationship;
        let mut local = 0.0_f32;
        let mut faction_rep: HashMap<EntityId, f32> =
            npc.factions.iter().map(|f| (f.clone(), 0.0)).collect();
        let mut global = 0.0_f32;

        for event in events {
            // INV-1: Zero-Witness Silence — unwitnessed events grant 0 visibility and 0 reputation.
            if event.witnesses.is_empty() {
                continue;
            }

            let elapsed = current_game_time - event.game_time;
            if elapsed < 0.0 {
                continue;
            }

            let is_witness = event.witnesses.iter().any(|w| w == &npc.id);
            if is_witness {
                let prov = match event.perception_channel {
                    crate::PerceptionChannel::Hearing => crate::EpistemicProvenance::HeardNearby {
                        muffled_by_wall: false,
                    },
                    _ => crate::EpistemicProvenance::SawFirsthand,
                };
                grants.push(AclGrant {
                    node_id: event.id.clone(),
                    scope: AclScope::Npc(npc.id.clone()),
                    known_since_game_time: event.game_time,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(prov),
                });
            }

            let mut location_reached: Option<(f32, u32)> = None;
            let mut reached_factions: Vec<EntityId> = Vec::new();

            if event.propagation_radius != PropagationRadius::WitnessesOnly {
                let max_hops = match event.propagation_radius {
                    PropagationRadius::MaxHops(h) => Some(h),
                    PropagationRadius::Unbounded => None,
                    PropagationRadius::WitnessesOnly => unreachable!(),
                };

                let paths =
                    Self::shortest_paths(world_pack, &event.location_id, event.significance);
                if let Some(&(travel_hours, hops)) = paths.get(&npc.current_location) {
                    let within_hops = max_hops.is_none_or(|limit| hops <= limit);
                    if within_hops && elapsed >= travel_hours {
                        let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                        let distortion_note = if hops >= 2 {
                            Some(format!(
                                "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                event.location_id
                            ))
                        } else {
                            None
                        };
                        grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope: AclScope::Location(npc.current_location.clone()),
                            known_since_game_time: event.game_time + travel_hours,
                            certainty,
                            distortion_note,
                            provenance: Some(crate::EpistemicProvenance::RumorViaRoad {
                                origin_location: event.location_id.clone(),
                                hops,
                                from_location: None,
                            }),
                        });
                        location_reached = Some((certainty, hops));
                    }
                }

                for fid in &event.involved_factions {
                    if !npc_factions.contains(fid.as_str()) {
                        continue;
                    }
                    let spread_hours = factions_by_id.get(fid.as_str()).copied().unwrap_or(6.0);
                    if elapsed >= spread_hours {
                        grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope: AclScope::Faction(fid.clone()),
                            known_since_game_time: event.game_time + spread_hours,
                            certainty: 0.9,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::RumorViaFaction {
                                faction_id: fid.clone(),
                            }),
                        });
                        reached_factions.push(fid.clone());
                    }
                }
            }

            // INV-2: Derive 4-layer reputation ONLY for layers this event actually reached.
            if event.reputation_delta.abs() > f32::EPSILON {
                if is_witness {
                    personal = (personal + event.reputation_delta).clamp(-100.0, 100.0);
                }
                if let Some((certainty, _)) = location_reached {
                    local = (local + event.reputation_delta * certainty).clamp(-100.0, 100.0);
                }
                for fid in &reached_factions {
                    let entry = faction_rep.entry(fid.clone()).or_insert(0.0);
                    *entry = (*entry + event.reputation_delta * 0.9).clamp(-100.0, 100.0);
                }
                if event.propagation_radius == PropagationRadius::Unbounded
                    && (is_witness || location_reached.is_some() || !reached_factions.is_empty())
                {
                    let atten = if is_witness {
                        1.0
                    } else if let Some((c, _)) = location_reached {
                        c
                    } else {
                        0.9
                    };
                    global = (global + event.reputation_delta * atten).clamp(-100.0, 100.0);
                }
            }
        }

        let reputation = ReputationSnapshot {
            personal,
            local,
            factions: faction_rep,
            global,
        };
        (grants, reputation)
    }

    fn compute_blast_radius_edges(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> Vec<GraphEdge> {
        let mut edges = Vec::new();
        for event in events {
            // INV-1: Zero-Witness Silence — unwitnessed events attach to ZERO cities or NPCs.
            if event.witnesses.is_empty() {
                continue;
            }
            let elapsed = current_game_time - event.game_time;
            if elapsed < 0.0 {
                continue;
            }

            for witness in &event.witnesses {
                edges.push(GraphEdge {
                    from: event.id.clone(),
                    to: witness.clone(),
                    relation: EDGE_WITNESSED_BY.to_string(),
                    weight: 1.0,
                });
            }

            let max_hops = match event.propagation_radius {
                PropagationRadius::WitnessesOnly => continue,
                PropagationRadius::MaxHops(h) => Some(h),
                PropagationRadius::Unbounded => None,
            };

            let paths = Self::shortest_paths(world_pack, &event.location_id, event.significance);
            for (loc_id, (travel_hours, hops)) in paths {
                if let Some(limit) = max_hops
                    && hops > limit
                {
                    continue;
                }
                if elapsed >= travel_hours {
                    let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                    edges.push(GraphEdge {
                        from: event.id.clone(),
                        to: loc_id,
                        relation: EDGE_BLAST_RADIUS.to_string(),
                        weight: certainty,
                    });
                }
            }
        }
        edges
    }
}

/// Daily in-game cron rumor propagator (`1 graph edge = 1 in-game day`, M32-1 / journal#625).
///
/// On Day 0 (the day an event occurs), direct witnesses and the origin settlement (`hops = 0`)
/// learn immediately. On each subsequent in-game day boundary (`floor(game_time / 24.0)`),
/// rumors step outward by exactly 1 unweighted road edge in the settlement graph so arrival
/// time across Skyrim & Solstheim equals shortest-path hop distance in days.
#[derive(Debug, Default, Clone)]
pub struct DailyHopPropagator;

impl DailyHopPropagator {
    /// Deterministic unweighted BFS over `world_pack.roads` from `origin`.
    /// Returns `location_id -> (hop_distance, immediate_previous_location)`.
    pub fn bfs_hop_paths(
        world_pack: &WorldPack,
        origin: &str,
    ) -> HashMap<EntityId, (u32, Option<EntityId>)> {
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for road in &world_pack.roads {
            adj.entry(road.from.as_str())
                .or_default()
                .push(road.to.as_str());
            adj.entry(road.to.as_str())
                .or_default()
                .push(road.from.as_str());
        }
        for neighbors in adj.values_mut() {
            neighbors.sort_unstable();
            neighbors.dedup();
        }

        let mut dist: HashMap<EntityId, (u32, Option<EntityId>)> = HashMap::new();
        let mut queue = VecDeque::new();
        dist.insert(origin.to_string(), (0, None));
        queue.push_back(origin.to_string());

        while let Some(curr) = queue.pop_front() {
            let curr_hops = dist[&curr].0;
            if let Some(neighbors) = adj.get(curr.as_str()) {
                for &next in neighbors {
                    if !dist.contains_key(next) {
                        dist.insert(next.to_string(), (curr_hops + 1, Some(curr.clone())));
                        queue.push_back(next.to_string());
                    }
                }
            }
        }
        dist
    }
}

impl PropagationPolicyPort for DailyHopPropagator {
    fn propagation_mode(&self) -> RumorPropagationMode {
        RumorPropagationMode::DailyCron
    }

    fn compute_new_grants(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        existing_grants: &[AclGrant],
        current_game_time: f64,
    ) -> Vec<AclGrant> {
        let existing_keys: HashSet<(&str, &AclScope)> = existing_grants
            .iter()
            .map(|g| (g.node_id.as_str(), &g.scope))
            .collect();

        let cur_day = game_day_index(current_game_time);
        let mut new_grants = Vec::new();

        for event in events {
            // INV-1 (Zero-Witness Silence): unwitnessed events NEVER propagate or become known.
            if event.witnesses.is_empty() {
                continue;
            }
            if current_game_time < event.game_time {
                continue;
            }

            // 1. Direct witnesses know immediately with certainty 1.0.
            for witness in &event.witnesses {
                let scope = AclScope::Npc(witness.clone());
                if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                    let prov = match event.perception_channel {
                        crate::PerceptionChannel::Hearing => {
                            crate::EpistemicProvenance::HeardNearby {
                                muffled_by_wall: false,
                            }
                        }
                        _ => crate::EpistemicProvenance::SawFirsthand,
                    };
                    new_grants.push(AclGrant {
                        node_id: event.id.clone(),
                        scope,
                        known_since_game_time: event.game_time,
                        certainty: 1.0,
                        distortion_note: None,
                        provenance: Some(prov),
                    });
                }
            }

            // P-2: WitnessesOnly events never spread beyond direct witnesses.
            let max_hops = match event.propagation_radius {
                PropagationRadius::WitnessesOnly => continue,
                PropagationRadius::MaxHops(h) => Some(h),
                PropagationRadius::Unbounded => None,
            };

            let event_day = game_day_index(event.game_time);
            let days_elapsed = (cur_day - event_day).max(0) as u32;

            // 2. Daily cron hop-stepping across settlement road edges (1 edge = 1 in-game day).
            let mut paths: Vec<(EntityId, (u32, Option<EntityId>))> =
                Self::bfs_hop_paths(world_pack, &event.location_id)
                    .into_iter()
                    .collect();
            paths.sort_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| a.0.cmp(&b.0)));

            for (loc_id, (hops, from_location)) in paths {
                if let Some(limit) = max_hops
                    && hops > limit
                {
                    continue;
                }
                if days_elapsed >= hops {
                    let scope = AclScope::Location(loc_id.clone());
                    if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                        let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                        let distortion_note = if hops >= 2 {
                            Some(format!(
                                "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                event.location_id
                            ))
                        } else {
                            None
                        };
                        let known_since = if hops == 0 {
                            event.game_time
                        } else {
                            ((event_day + hops as i64) as f64) * GAME_HOURS_PER_DAY
                        };
                        new_grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope,
                            known_since_game_time: known_since,
                            certainty,
                            distortion_note,
                            provenance: Some(crate::EpistemicProvenance::RumorViaRoad {
                                origin_location: event.location_id.clone(),
                                hops,
                                from_location,
                            }),
                        });
                    }
                }
            }

            // 3. Faction channels propagate on the first daily cron tick (Day +1).
            if days_elapsed >= 1 {
                for faction_id in &event.involved_factions {
                    let scope = AclScope::Faction(faction_id.clone());
                    if !existing_keys.contains(&(event.id.as_str(), &scope)) {
                        new_grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope,
                            known_since_game_time: ((event_day + 1) as f64) * GAME_HOURS_PER_DAY,
                            certainty: 0.9,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::RumorViaFaction {
                                faction_id: faction_id.clone(),
                            }),
                        });
                    }
                }
            }
        }

        new_grants
    }

    fn evaluate_for_npc(
        &self,
        world_pack: &WorldPack,
        npc: &NpcProfile,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> (Vec<AclGrant>, ReputationSnapshot) {
        let npc_factions: HashSet<&str> = npc.factions.iter().map(|s| s.as_str()).collect();
        let cur_day = game_day_index(current_game_time);

        let mut grants = Vec::new();
        let mut personal = npc.player_relationship;
        let mut local = 0.0_f32;
        let mut faction_rep: HashMap<EntityId, f32> =
            npc.factions.iter().map(|f| (f.clone(), 0.0)).collect();
        let mut global = 0.0_f32;

        for event in events {
            if event.witnesses.is_empty() || current_game_time < event.game_time {
                continue;
            }

            let is_witness = event.witnesses.iter().any(|w| w == &npc.id);
            if is_witness {
                let prov = match event.perception_channel {
                    crate::PerceptionChannel::Hearing => {
                        crate::EpistemicProvenance::HeardNearby {
                            muffled_by_wall: false,
                        }
                    }
                    _ => crate::EpistemicProvenance::SawFirsthand,
                };
                grants.push(AclGrant {
                    node_id: event.id.clone(),
                    scope: AclScope::Npc(npc.id.clone()),
                    known_since_game_time: event.game_time,
                    certainty: 1.0,
                    distortion_note: None,
                    provenance: Some(prov),
                });
            }

            let mut location_reached: Option<(f32, u32)> = None;
            let mut reached_factions: Vec<EntityId> = Vec::new();

            if event.propagation_radius != PropagationRadius::WitnessesOnly {
                let max_hops = match event.propagation_radius {
                    PropagationRadius::MaxHops(h) => Some(h),
                    PropagationRadius::Unbounded => None,
                    PropagationRadius::WitnessesOnly => unreachable!(),
                };
                let event_day = game_day_index(event.game_time);
                let days_elapsed = (cur_day - event_day).max(0) as u32;

                let paths = Self::bfs_hop_paths(world_pack, &event.location_id);
                if let Some((hops, from_location)) = paths.get(&npc.current_location) {
                    let hops = *hops;
                    let within_hops = max_hops.is_none_or(|limit| hops <= limit);
                    if within_hops && days_elapsed >= hops {
                        let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                        let distortion_note = if hops >= 2 {
                            Some(format!(
                                "Heard secondhand ({hops} hops from {}): details may be embellished.",
                                event.location_id
                            ))
                        } else {
                            None
                        };
                        let known_since = if hops == 0 {
                            event.game_time
                        } else {
                            ((event_day + hops as i64) as f64) * GAME_HOURS_PER_DAY
                        };
                        grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope: AclScope::Location(npc.current_location.clone()),
                            known_since_game_time: known_since,
                            certainty,
                            distortion_note,
                            provenance: Some(crate::EpistemicProvenance::RumorViaRoad {
                                origin_location: event.location_id.clone(),
                                hops,
                                from_location: from_location.clone(),
                            }),
                        });
                        location_reached = Some((certainty, hops));
                    }
                }

                if days_elapsed >= 1 {
                    for fid in &event.involved_factions {
                        if !npc_factions.contains(fid.as_str()) {
                            continue;
                        }
                        grants.push(AclGrant {
                            node_id: event.id.clone(),
                            scope: AclScope::Faction(fid.clone()),
                            known_since_game_time: ((event_day + 1) as f64) * GAME_HOURS_PER_DAY,
                            certainty: 0.9,
                            distortion_note: None,
                            provenance: Some(crate::EpistemicProvenance::RumorViaFaction {
                                faction_id: fid.clone(),
                            }),
                        });
                        reached_factions.push(fid.clone());
                    }
                }
            }

            if event.reputation_delta.abs() > f32::EPSILON {
                if is_witness {
                    personal = (personal + event.reputation_delta).clamp(-100.0, 100.0);
                }
                if let Some((certainty, _)) = location_reached {
                    local = (local + event.reputation_delta * certainty).clamp(-100.0, 100.0);
                }
                for fid in &reached_factions {
                    let entry = faction_rep.entry(fid.clone()).or_insert(0.0);
                    *entry = (*entry + event.reputation_delta * 0.9).clamp(-100.0, 100.0);
                }
                if event.propagation_radius == PropagationRadius::Unbounded
                    && (is_witness || location_reached.is_some() || !reached_factions.is_empty())
                {
                    let atten = if is_witness {
                        1.0
                    } else if let Some((c, _)) = location_reached {
                        c
                    } else {
                        0.9
                    };
                    global = (global + event.reputation_delta * atten).clamp(-100.0, 100.0);
                }
            }
        }

        (
            grants,
            ReputationSnapshot {
                personal,
                local,
                factions: faction_rep,
                global,
            },
        )
    }

    fn compute_blast_radius_edges(
        &self,
        world_pack: &WorldPack,
        events: &[WorldEvent],
        current_game_time: f64,
    ) -> Vec<GraphEdge> {
        let cur_day = game_day_index(current_game_time);
        let mut edges = Vec::new();
        for event in events {
            if event.witnesses.is_empty() || current_game_time < event.game_time {
                continue;
            }
            for witness in &event.witnesses {
                edges.push(GraphEdge {
                    from: event.id.clone(),
                    to: witness.clone(),
                    relation: EDGE_WITNESSED_BY.to_string(),
                    weight: 1.0,
                });
            }
            let max_hops = match event.propagation_radius {
                PropagationRadius::WitnessesOnly => continue,
                PropagationRadius::MaxHops(h) => Some(h),
                PropagationRadius::Unbounded => None,
            };
            let days_elapsed = (cur_day - game_day_index(event.game_time)).max(0) as u32;
            let paths = Self::bfs_hop_paths(world_pack, &event.location_id);
            for (loc_id, (hops, _)) in paths {
                if let Some(limit) = max_hops
                    && hops > limit
                {
                    continue;
                }
                if days_elapsed >= hops {
                    let certainty = (1.0 - (hops as f32 * 0.12)).clamp(0.35, 1.0);
                    edges.push(GraphEdge {
                        from: event.id.clone(),
                        to: loc_id,
                        relation: EDGE_BLAST_RADIUS.to_string(),
                        weight: certainty,
                    });
                }
            }
        }
        edges
    }
}

#[cfg(test)]
mod m32_tests {
    use super::*;
    use crate::{
        CommitId, CommitRecord, DomainResult, EpistemicProvenance, EscalationKey, GraphDelta,
        KgActivityEvent, KgActivityOp, KgActivitySink, KnowledgeGraphPort, ObservingKnowledgeGraph,
        PendingWorldAftermath, PerceptionChannel, RelationshipEdge, SubgraphView,
    };
    use async_trait::async_trait;
    use std::sync::{Arc, Mutex};

    fn load_skyrim_world_pack() -> WorldPack {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let path = manifest_dir
            .join("..")
            .join("..")
            .join("..")
            .join("worlds")
            .join("skyrim")
            .join("world_pack.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        serde_json::from_str(&raw).expect("valid skyrim world_pack.json")
    }

    fn sample_murder(location_id: &str, game_time: f64, witnesses: Vec<String>) -> WorldEvent {
        WorldEvent {
            id: "ev_m32_whiterun_murder".into(),
            event_kind: "murder".into(),
            summary: "A witnessed murder occurred in Whiterun.".into(),
            location_id: location_id.into(),
            actor_id: "player".into(),
            witnesses,
            involved_factions: vec!["companions".into()],
            game_time,
            significance: 0.95,
            propagation_radius: PropagationRadius::Unbounded,
            perception_channel: PerceptionChannel::Sight,
            perception_radius_meters: 40.0,
            reputation_delta: -40.0,
        }
    }

    #[test]
    fn m32_1_daily_hop_propagator_steps_one_edge_per_ingame_day() {
        let wp = load_skyrim_world_pack();
        let prop = DailyHopPropagator;
        let ev = sample_murder("whiterun", 10.0, vec!["0x0001A677".into()]);

        // Day 0 (t = 10.0h and t = 23.5h): only direct witness + Whiterun (hop 0). Riverwood NOT reached.
        let g_day0 = prop.compute_new_grants(&wp, &[ev.clone()], &[], 10.0);
        let locs_day0: HashSet<String> = g_day0
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(locs_day0, HashSet::from(["whiterun".to_string()]));

        let g_day0_late = prop.compute_new_grants(&wp, &[ev.clone()], &g_day0, 23.9);
        assert!(
            g_day0_late.is_empty(),
            "no new hops should fire before Day +1 boundary (24.0h)"
        );

        // Day +1 (t = 24.0h): exact 7 Hop-1 neighbors of Whiterun (including Riverwood) + faction.
        let g_day1 = prop.compute_new_grants(&wp, &[ev.clone()], &g_day0, 24.0);
        let locs_day1: HashSet<String> = g_day1
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.clone()),
                _ => None,
            })
            .collect();
        let expected_hop1: HashSet<String> = [
            "dawnstar",
            "ivarstead",
            "morthal",
            "riften",
            "riverwood",
            "rorikstead",
            "windhelm",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(locs_day1, expected_hop1);
        let rw_grant = g_day1
            .iter()
            .find(|g| g.scope == AclScope::Location("riverwood".into()))
            .expect("riverwood grant on Day +1");
        assert_eq!(
            rw_grant.provenance,
            Some(EpistemicProvenance::RumorViaRoad {
                origin_location: "whiterun".into(),
                hops: 1,
                from_location: Some("whiterun".into()),
            })
        );
        assert!(
            g_day1
                .iter()
                .any(|g| g.scope == AclScope::Faction("companions".into())),
            "involved faction should be notified on Day +1"
        );

        let mut all = g_day0;
        all.extend(g_day1);

        // Day +2 (t = 48.0h): Hop-2 settlements (Solitude, Markarth, Raven Rock, Helgen, etc.).
        let g_day2 = prop.compute_new_grants(&wp, &[ev.clone()], &all, 48.0);
        let locs_day2: HashSet<String> = g_day2
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.clone()),
                _ => None,
            })
            .collect();
        assert!(locs_day2.contains("solitude"));
        assert!(locs_day2.contains("markarth"));
        assert!(locs_day2.contains("raven_rock"));
        assert!(!locs_day2.contains("falkreath"), "Falkreath is 3 hops from Whiterun");
        all.extend(g_day2);

        // Day +3 (t = 72.0h): Hop-3 settlements (Falkreath, Tel Mithryn, etc.).
        let g_day3 = prop.compute_new_grants(&wp, &[ev.clone()], &all, 72.0);
        let locs_day3: HashSet<String> = g_day3
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.clone()),
                _ => None,
            })
            .collect();
        assert!(locs_day3.contains("falkreath"));
        assert!(locs_day3.contains("tel_mithryn"));
        assert!(!locs_day3.contains("thirsk_mead_hall"), "Thirsk is 4 hops away");
        all.extend(g_day3);

        // Day +4 (t = 96.0h): Hop-4 settlement (Thirsk Mead Hall on Solstheim).
        let g_day4 = prop.compute_new_grants(&wp, &[ev.clone()], &all, 96.0);
        let locs_day4: HashSet<String> = g_day4
            .iter()
            .filter_map(|g| match &g.scope {
                AclScope::Location(l) => Some(l.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(locs_day4, HashSet::from(["thirsk_mead_hall".to_string()]));

        // Verify compute_rumor_waves_with_mode(DailyCron) agrees with DailyHopPropagator.
        let waves_day1 =
            compute_rumor_waves_with_mode(&wp, &[ev], 24.0, RumorPropagationMode::DailyCron);
        let reached_ids: HashSet<&str> = waves_day1[0]
            .reached_settlements
            .iter()
            .map(|r| r.location_id.as_str())
            .collect();
        assert!(reached_ids.contains("whiterun"));
        assert!(reached_ids.contains("riverwood"));
        assert!(!reached_ids.contains("solitude"));
    }

    #[test]
    fn m32_1_daily_hop_propagator_enforces_inv1_and_p2() {
        let wp = load_skyrim_world_pack();
        let prop = DailyHopPropagator;

        // INV-1: 0 witnesses -> never spreads even after 10 days.
        let silent = sample_murder("whiterun", 10.0, vec![]);
        assert!(
            prop.compute_new_grants(&wp, &[silent], &[], 240.0).is_empty(),
            "INV-1 violated: unwitnessed event produced grants"
        );

        // P-2: WitnessesOnly -> only witness, never location.
        let mut w_only = sample_murder("whiterun", 10.0, vec!["0x0001A677".into()]);
        w_only.propagation_radius = PropagationRadius::WitnessesOnly;
        let gw = prop.compute_new_grants(&wp, &[w_only], &[], 240.0);
        assert_eq!(gw.len(), 1);
        assert_eq!(gw[0].scope, AclScope::Npc("0x0001A677".into()));

        // P-2: MaxHops(1) -> reaches Whiterun + 7 Hop-1 neighbors, never Hop-2 Solitude.
        let mut mh1 = sample_murder("whiterun", 10.0, vec!["0x0001A677".into()]);
        mh1.propagation_radius = PropagationRadius::MaxHops(1);
        let gm = prop.compute_new_grants(&wp, &[mh1], &[], 240.0);
        assert!(gm.iter().any(|g| g.scope == AclScope::Location("riverwood".into())));
        assert!(!gm.iter().any(|g| g.scope == AclScope::Location("solitude".into())));
    }

    struct StubKg;
    #[async_trait]
    impl KnowledgeGraphPort for StubKg {
        async fn init_from_world_pack(&self, _: &WorldPack, _: f64) -> DomainResult<CommitId> {
            Ok("c0".into())
        }
        async fn append_commit(
            &self,
            _: &CommitId,
            _: f64,
            _: String,
            _: Option<String>,
            _: Vec<GraphDelta>,
        ) -> DomainResult<CommitId> {
            Ok("c1".into())
        }
        async fn head(&self) -> DomainResult<Option<CommitId>> {
            Ok(Some("c1".into()))
        }
        async fn checkout(&self, _: &CommitId) -> DomainResult<CommitRecord> {
            unreachable!()
        }
        async fn list_commits(&self) -> DomainResult<Vec<CommitRecord>> {
            Ok(vec![])
        }
        async fn query_for_npc(&self, _: &CommitId, _: &EntityId, _: f64) -> DomainResult<SubgraphView> {
            unreachable!()
        }
        async fn query_full(&self, _: &CommitId) -> DomainResult<SubgraphView> {
            unreachable!()
        }
        async fn list_world_events(&self, _: &CommitId) -> DomainResult<Vec<WorldEvent>> {
            Ok(vec![])
        }
        async fn list_quests(&self, _: &CommitId) -> DomainResult<Vec<crate::DynamicQuest>> {
            Ok(vec![])
        }
        async fn list_pending_aftermath(
            &self,
            _: &CommitId,
        ) -> DomainResult<Vec<PendingWorldAftermath>> {
            Ok(vec![])
        }
        async fn list_triggered_escalations(
            &self,
            _: &CommitId,
        ) -> DomainResult<HashSet<EscalationKey>> {
            Ok(HashSet::new())
        }
        async fn get_npc(
            &self,
            _: &CommitId,
            _: &EntityId,
        ) -> DomainResult<Option<NpcProfile>> {
            Ok(None)
        }
        async fn is_player_dead(&self, _: &CommitId) -> DomainResult<bool> {
            Ok(false)
        }
        async fn get_relationship(
            &self,
            _: &CommitId,
            _: &EntityId,
            _: &str,
        ) -> DomainResult<RelationshipEdge> {
            unreachable!()
        }
        async fn list_relationships_for_npc(
            &self,
            _: &CommitId,
            _: &EntityId,
        ) -> DomainResult<Vec<RelationshipEdge>> {
            Ok(vec![])
        }
    }

    struct VecSink(Mutex<Vec<KgActivityEvent>>);
    impl KgActivitySink for VecSink {
        fn on_activity(&self, event: KgActivityEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    #[tokio::test]
    async fn m32_1_observing_kg_emits_road_edge_write_pulse_on_daily_hop() {
        let sink = Arc::new(VecSink(Mutex::new(Vec::new())));
        let kg = ObservingKnowledgeGraph::new(Arc::new(StubKg), sink.clone());
        let grant = AclGrant {
            node_id: "ev_m32_whiterun_murder".into(),
            scope: AclScope::Location("riverwood".into()),
            known_since_game_time: 24.0,
            certainty: 0.88,
            distortion_note: None,
            provenance: Some(EpistemicProvenance::RumorViaRoad {
                origin_location: "whiterun".into(),
                hops: 1,
                from_location: Some("whiterun".into()),
            }),
        };
        let _ = kg
            .append_commit(
                &"c0".into(),
                24.0,
                "Daily Rumor Cron Day 1".into(),
                None,
                vec![GraphDelta::GrantAcl(grant)],
            )
            .await
            .unwrap();

        let captured = sink.0.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].op, KgActivityOp::Write);
        assert!(captured[0].node_ids.contains(&"whiterun".to_string()));
        assert!(captured[0].node_ids.contains(&"riverwood".to_string()));
        assert!(
            captured[0]
                .edge_pairs
                .contains(&("whiterun".to_string(), "riverwood".to_string())),
            "expected city-to-city road edge (whiterun, riverwood) in write_edges: {:?}",
            captured[0].edge_pairs
        );
    }

    #[test]
    fn m58_1_parse_seed_rumor_request_handles_gossip_news_and_bait() {
        let def = spread_word_tool_definition();
        assert_eq!(def.name, TOOL_SPREAD_WORD);
        assert_eq!(def.kind, ToolKind::Action);

        // Everyday gossip defaults cleanly
        let gossip = parse_seed_rumor_request(&serde_json::json!({
            "topic": "Armed stranger in Whiterun market",
            "summary": "A traveler kept drawing his sword in the market square and startling the stalls."
        }))
        .expect("valid everyday gossip");
        assert_eq!(gossip.rumor_kind, RumorKind::Gossip);
        assert!(!gossip.is_bait);
        assert!(gossip.target_archetype.is_none());

        // Deliberate honeypot bait sets is_bait=true automatically from rumor_kind="bait"
        let bait = parse_seed_rumor_request(&serde_json::json!({
            "topic": "Necromancer Staff in Whiterun",
            "summary": "Word has it a rogue in Whiterun stumbled onto a powerful Necromancer Staff and wants to sell it.",
            "rumor_kind": "bait",
            "target_archetype": "necromancer",
            "rendezvous_location": "riverwood"
        }))
        .expect("valid bait rumor");
        assert_eq!(bait.rumor_kind, RumorKind::Bait);
        assert!(bait.is_bait);
        assert_eq!(bait.target_archetype.as_deref(), Some("necromancer"));
        assert_eq!(bait.rendezvous_location.as_deref(), Some("riverwood"));

        // Rejects empty topic or summary
        assert!(parse_seed_rumor_request(&serde_json::json!({
            "topic": "   ",
            "summary": "Something happened"
        }))
        .is_none());
        assert!(parse_seed_rumor_request(&serde_json::json!({
            "topic": "Something",
            "summary": ""
        }))
        .is_none());
    }

    #[test]
    fn m58_1_epistemic_provenance_seeded_rumor_round_trips() {
        let prov = EpistemicProvenance::SeededRumor {
            seeder_name: "Jarl Balgruuf".into(),
            rumor_kind: "bait".into(),
            is_bait: true,
        };
        let json = serde_json::to_string(&prov).unwrap();
        let back: EpistemicProvenance = serde_json::from_str(&json).unwrap();
        assert_eq!(back, prov);
        assert_eq!(back.epistemic_tag(), Some("RUMOR/BAIT"));
        let desc = back.describe_for_prompt(0.85);
        assert!(desc.contains("Jarl Balgruuf"));
        assert!(desc.contains("bait"));
    }
}
