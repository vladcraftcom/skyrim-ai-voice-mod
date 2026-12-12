use crate::model::{
    AclGrant, AclScope, AftermathSpawnSpec, DynamicQuest, EntityId, NodeKind,
    PendingWorldAftermath, PerceptionChannel, PropagationRadius, QuestDelivery, QuestStatus,
    SubgraphView, WorldEvent,
};
use crate::ports::{SimulatedOutcome, SimulationPolicyPort};
use crate::world_pack::WorldPack;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Expanded offline simulation event catalog (journal#42, journal#43).
pub const OFFLINE_EVENT_ARCHETYPES: &[&str] = &[
    "bandit_ambush",
    "missing_scout",
    "monster_raid",
    "faction_skirmish",
    "lost_caravan",
    "artifact_discovery",
    "kidnapping",
];

/// Default game-agnostic offline world simulation engine ("Offline Life Simulation" in Skyrim,
/// "A-Life 3.0" in S.T.A.L.K.E.R.). Runs strictly on offline settlements (`loc.id != player_location`).
#[derive(Debug, Default, Clone)]
pub struct DefaultWorldSimulationEngine;

impl SimulationPolicyPort for DefaultWorldSimulationEngine {
    fn simulate_tick(
        &self,
        world_pack: &WorldPack,
        player_location: &str,
        current_game_time: f64,
        seed: u64,
    ) -> Option<SimulatedOutcome> {
        let offline_locs: Vec<_> = world_pack
            .locations
            .iter()
            .filter(|l| l.id != player_location)
            .collect();
        if offline_locs.is_empty() {
            return None;
        }

        let loc = offline_locs[(seed as usize) % offline_locs.len()];
        let archetype = OFFLINE_EVENT_ARCHETYPES
            [((seed / 7).wrapping_add(seed) as usize) % OFFLINE_EVENT_ARCHETYPES.len()];

        let short_id = Uuid::new_v4().simple().to_string();
        let short = &short_id[..8];
        let event_id = format!("sim_{archetype}_{short}");
        let aftermath_id = format!("aft_{archetype}_{short}");
        let quest_id = format!("quest_{archetype}_{short}");

        // Pick surviving witnesses from the target settlement (or fallback to a named survivor scout)
        // so INV-1 is respected and news can propagate from actual witnesses.
        let mut witnesses: Vec<EntityId> = world_pack
            .npcs
            .iter()
            .filter(|n| n.current_location == loc.id)
            .map(|n| n.id.clone())
            .collect();
        if witnesses.is_empty() {
            witnesses.push(format!("survivor_{}_{short}", loc.id));
        }

        let delivery = if seed % 2 == 1 {
            QuestDelivery::CourierNote
        } else {
            QuestDelivery::AnyNpc
        };

        let (summary, aftermath_desc, spawn_specs, prop_radius, title, micro_story, lore_hook, objective, reward_gold) =
            match archetype {
                "bandit_ambush" => (
                    format!("Bandits ambushed travelers on the road near {}.", loc.name),
                    format!("Overturned supply cart and fallen travelers near {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "traveler_corpse".into(), count: 2, state: "dead".into() },
                        AftermathSpawnSpec { archetype: "looted_cart".into(), count: 1, state: "looted".into() },
                    ],
                    PropagationRadius::MaxHops(2),
                    format!("Ambush on the {} Road", loc.name),
                    format!("A bandit crew struck a small trade party just outside {}, leaving wreckage behind.", loc.name),
                    format!("Survivors near {} whisper that the raiders wore scarred iron helms.", loc.name),
                    format!("Investigate the ambush site near {} and recover the stolen ledger.", loc.name),
                    200,
                ),
                "missing_scout" => (
                    format!("A local scout vanished in the wilds outside {}.", loc.name),
                    format!("Abandoned campsite and torn cloak outside {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "abandoned_camp".into(), count: 1, state: "looted".into() },
                        AftermathSpawnSpec { archetype: "wounded_scout".into(), count: 1, state: "wounded".into() },
                    ],
                    PropagationRadius::MaxHops(1),
                    format!("The Missing Scout of {}", loc.name),
                    format!("A ranger sent to patrol the outskirts of {} never returned at dusk.", loc.name),
                    format!("Tracks lead from {} toward a rocky ridge.", loc.name),
                    format!("Locate the missing scout near {} and bring back their report.", loc.name),
                    175,
                ),
                "monster_raid" => (
                    format!("Beasts raided the outer farms of {} overnight.", loc.name),
                    format!("Claw-marked fences and slain livestock on the edge of {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "slain_livestock".into(), count: 3, state: "dead".into() },
                        AftermathSpawnSpec { archetype: "prowling_predator".into(), count: 2, state: "hostile".into() },
                    ],
                    PropagationRadius::MaxHops(2),
                    format!("Beasts at {}'s Gates", loc.name),
                    format!("Hungry creatures descended on the outer homesteads of {} under cover of night.", loc.name),
                    format!("Locals in {} blame the unrest in the mountains.", loc.name),
                    format!("Clear the remaining predators prowling around {}.", loc.name),
                    250,
                ),
                "faction_skirmish" => (
                    format!("Rival patrols clashed outside {}, leaving battlefield debris.", loc.name),
                    format!("Fallen soldiers and shattered shields outside {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "fallen_soldier".into(), count: 4, state: "dead".into() },
                        AftermathSpawnSpec { archetype: "battle_banner".into(), count: 1, state: "damaged".into() },
                    ],
                    PropagationRadius::Unbounded,
                    format!("Skirmish Outside {}", loc.name),
                    format!("Stormcloak and Imperial scouts collided near {}, scattering dispatches across the field.", loc.name),
                    format!("Both factions want the sealed orders recovered before the other side finds them."),
                    format!("Search the skirmish grounds near {} for the lost dispatch.", loc.name),
                    300,
                ),
                "lost_caravan" => (
                    format!("A merchant caravan went missing en route to {}.", loc.name),
                    format!("Smashed crates and scattered trade goods near {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "merchant_corpse".into(), count: 2, state: "dead".into() },
                        AftermathSpawnSpec { archetype: "trade_crate".into(), count: 3, state: "looted".into() },
                    ],
                    PropagationRadius::MaxHops(2),
                    format!("The Lost {} Caravan", loc.name),
                    format!("A supply caravan bound for {} never arrived, causing local shortages.", loc.name),
                    format!("Merchants in {} are offering coin for proof of what happened.", loc.name),
                    format!("Inspect the ruined caravan near {} and retrieve the manifest.", loc.name),
                    225,
                ),
                "artifact_discovery" => (
                    format!("An ancient relic was unearthed in ruins near {}.", loc.name),
                    format!("Freshly excavated stone seal and scholar's satchel near {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "excavation_pit".into(), count: 1, state: "open".into() },
                        AftermathSpawnSpec { archetype: "ruin_guardian".into(), count: 1, state: "hostile".into() },
                    ],
                    PropagationRadius::MaxHops(2),
                    format!("Relic of the {} Ruins", loc.name),
                    format!("Travelers reported strange lights and an unsealed barrow close to {}.", loc.name),
                    format!("Old Nord tales speak of a forgotten seal buried near {}.", loc.name),
                    format!("Examine the newly uncovered site near {}.", loc.name),
                    350,
                ),
                _ => (
                    // "kidnapping"
                    format!("A resident of {} was abducted by unknown assailants.", loc.name),
                    format!("Signs of a struggle and a dropped lantern near {}.", loc.name),
                    vec![
                        AftermathSpawnSpec { archetype: "dropped_lantern".into(), count: 1, state: "intact".into() },
                        AftermathSpawnSpec { archetype: "ransom_note".into(), count: 1, state: "intact".into() },
                    ],
                    PropagationRadius::MaxHops(2),
                    format!("Taken from {}", loc.name),
                    format!("Someone was dragged away from the outskirts of {} before dawn.", loc.name),
                    format!("Witnesses in {} spotted hooded figures heading toward the hills.", loc.name),
                    format!("Follow the trail from {} and rescue the captive.", loc.name),
                    275,
                ),
            };

        let event = WorldEvent {
            id: event_id.clone(),
            event_kind: archetype.to_string(),
            actor_id: "world_sim".to_string(),
            location_id: loc.id.clone(),
            game_time: current_game_time,
            summary,
            significance: if archetype == "faction_skirmish" { 0.85 } else { 0.65 },
            perception_radius_meters: 40.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: prop_radius,
            reputation_delta: 0.0,
            witnesses,
            involved_factions: if archetype == "faction_skirmish" {
                vec!["stormcloaks".into(), "imperial_legion".into()]
            } else {
                vec![]
            },
        };

        let aftermath = PendingWorldAftermath {
            id: aftermath_id,
            origin_event_id: event_id.clone(),
            location_id: loc.id.clone(),
            template: archetype.to_string(),
            description: aftermath_desc,
            spawn_specs,
            created_at_game_time: current_game_time,
            expires_at_game_time: current_game_time + 72.0,
            materialized: false,
        };

        let quest = DynamicQuest {
            id: quest_id,
            title,
            micro_story,
            lore_hook,
            origin_event_id: event_id,
            target_location_id: loc.id.clone(),
            objective,
            reward_gold,
            giver_npc_id: None,
            delivery,
            status: QuestStatus::Offered,
            created_at_game_time: current_game_time,
        };

        Some(SimulatedOutcome {
            event,
            aftermath,
            quest: Some(quest),
        })
    }
}

/// Deterministic zero-LLM offline Social Gossip Tick (journal#66):
/// Iterates `social_links` (family, friends, faction comrades) and transfers eligible
/// `NodeKind::Gossip` nodes (`willing_to_share == true`) between linked NPCs with
/// certainty decay (`* 0.85`) and a `distortion_note`. Strictly idempotent per `(node_id, target_npc)`.
pub fn run_gossip_tick(
    world_pack: &WorldPack,
    full_view: &SubgraphView,
    current_game_time: f64,
) -> Vec<AclGrant> {
    let gossip_nodes: Vec<_> = full_view
        .nodes
        .iter()
        .filter(|n| {
            n.kind == NodeKind::Gossip
                && n.metadata.get("willing_to_share") == Some(&serde_json::json!(true))
        })
        .collect();
    if gossip_nodes.is_empty() {
        return Vec::new();
    }

    // Track existing (node_id, npc_id) -> best certainty.
    let mut existing: HashMap<(&str, &str), f32> = HashMap::new();
    for g in &full_view.grants {
        if let AclScope::Npc(npc_id) = &g.scope {
            let key = (g.node_id.as_str(), npc_id.as_str());
            let entry = existing.entry(key).or_insert(0.0);
            if g.certainty > *entry {
                *entry = g.certainty;
            }
        }
    }

    // INV-4: Dead NPCs never spread or receive gossip.
    let dead_npcs: HashSet<&str> = full_view
        .nodes
        .iter()
        .filter(|n| {
            n.kind == NodeKind::Npc
                && n.metadata.get("is_dead") == Some(&serde_json::json!(true))
        })
        .map(|n| n.id.as_str())
        .collect();

    // Build bidirectional social adjacency: npc_id -> Vec<(peer_id, relation_label)>.
    let mut social_adj: HashMap<&str, Vec<(&str, String)>> = HashMap::new();
    let npc_names: HashMap<&str, &str> = world_pack
        .npcs
        .iter()
        .map(|n| (n.id.as_str(), n.name.as_str()))
        .collect();

    for npc in &world_pack.npcs {
        for (peer_id, rel) in &npc.social_links {
            social_adj
                .entry(npc.id.as_str())
                .or_default()
                .push((peer_id.as_str(), rel.clone()));
            social_adj
                .entry(peer_id.as_str())
                .or_default()
                .push((npc.id.as_str(), rel.clone()));
        }
    }

    let mut new_grants = Vec::new();
    let mut planned: HashSet<(String, String)> = HashSet::new();

    for node in gossip_nodes {
        // Find all NPCs currently holding this gossip with sufficient certainty (> 0.35).
        let mut holders: Vec<(&str, f32)> = existing
            .iter()
            .filter(|((nid, _), cert)| *nid == node.id.as_str() && **cert > 0.35)
            .map(|((_, npc_id), cert)| (*npc_id, *cert))
            .collect();
        holders.sort_by(|a, b| a.0.cmp(b.0));

        for (holder_id, cert) in holders {
            if dead_npcs.contains(holder_id) {
                continue;
            }
            let Some(peers) = social_adj.get(holder_id) else {
                continue;
            };
            let holder_name = npc_names.get(holder_id).copied().unwrap_or(holder_id);
            for (peer_id, relation) in peers {
                if *peer_id == holder_id || dead_npcs.contains(*peer_id) {
                    continue;
                }
                if existing.contains_key(&(node.id.as_str(), *peer_id)) {
                    continue;
                }
                if !planned.insert((node.id.clone(), (*peer_id).to_string())) {
                    continue;
                }
                new_grants.push(AclGrant {
                    node_id: node.id.clone(),
                    scope: AclScope::Npc((*peer_id).to_string()),
                    known_since_game_time: current_game_time,
                    certainty: (cert * 0.85).clamp(0.1, 1.0),
                    distortion_note: Some(format!(
                        "Heard via social gossip from {holder_name} ({relation})"
                    )),
                });
            }
        }
    }

    new_grants
}
