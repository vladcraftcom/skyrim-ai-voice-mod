use crate::model::{AclGrant, AclScope, EntityId, SettlementTier, WorldEvent};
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

            // Low-significance private events (< 0.25) do not spread as public rumors.
            if event.significance < 0.25 {
                continue;
            }

            // 2. Geographic rumor wave across roads & settlement tiers.
            let paths = Self::shortest_paths(world_pack, &event.location_id, event.significance);
            for (loc_id, (travel_hours, hops)) in paths {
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

            // 3. Faction channels spread internally to members.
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
}
