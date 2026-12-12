use crate::model::{
    AclGrant, AclScope, EDGE_BLAST_RADIUS, EDGE_WITNESSED_BY, EntityId, GraphEdge, NpcProfile,
    PropagationRadius, ReputationSnapshot, SettlementTier, WorldEvent,
};
use crate::ports::PropagationPolicyPort;
use crate::world_pack::WorldPack;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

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
                    new_grants.push(AclGrant {
                        node_id: event.id.clone(),
                        scope,
                        known_since_game_time: event.game_time,
                        certainty: 1.0,
                        distortion_note: None,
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
                grants.push(AclGrant {
                    node_id: event.id.clone(),
                    scope: AclScope::Npc(npc.id.clone()),
                    known_since_game_time: event.game_time,
                    certainty: 1.0,
                    distortion_note: None,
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
