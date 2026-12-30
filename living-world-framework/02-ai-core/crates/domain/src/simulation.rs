use crate::model::{
    AclGrant, AclScope, AftermathSpawnSpec, DynamicQuest, EntityId, NodeKind,
    PendingWorldAftermath, PerceptionChannel, PropagationRadius, QuestDelivery, QuestStatus,
    SubgraphView, WorldEvent,
};
use crate::ports::{SimulatedOutcome, SimulationPolicyPort};
use crate::world_pack::WorldPack;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Structured Skyrim world event template shared by the Zero-LLM Offline Simulation Engine
/// and the Dashboard Interactive Event Launcher (journal#211, journal#216).
#[derive(Debug, Clone, Serialize)]
pub struct SkyrimEventTemplate {
    pub event_kind: &'static str,
    pub category: &'static str,
    pub label: &'static str,
    pub summary_template: &'static str,
    pub default_significance: f32,
    pub default_reputation_delta: f32,
    pub default_propagation: PropagationRadius,
    pub default_witnessless: bool,
    pub involved_factions: &'static [&'static str],
}

/// Complete unified catalog of 26 Skyrim world events (journal#216).
pub const SKYRIM_EVENT_CATALOG: &[SkyrimEventTemplate] = &[
    // --- Dragons & Supernatural ---
    SkyrimEventTemplate {
        event_kind: "dragon_slain",
        category: "dragons_supernatural",
        label: "Dragon Slain",
        summary_template: "A dragon was slain outside {location}!",
        default_significance: 1.0,
        default_reputation_delta: 35.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "dragon_attack",
        category: "dragons_supernatural",
        label: "Dragon Attack",
        summary_template: "A dragon swooped down and scorched the outer towers of {location}!",
        default_significance: 0.95,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "vampire_attack",
        category: "dragons_supernatural",
        label: "Vampire Night Raid",
        summary_template: "Vampires struck {location} after dusk before the guards drove them back.",
        default_significance: 0.8,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["vigilants_of_stendarr"],
    },
    SkyrimEventTemplate {
        event_kind: "daedric_omen",
        category: "dragons_supernatural",
        label: "Daedric Omen",
        summary_template: "Eerie Daedric whispers and strange lights unsettled the citizens of {location}.",
        default_significance: 0.75,
        default_reputation_delta: -5.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["vigilants_of_stendarr", "college_of_winterhold"],
    },
    SkyrimEventTemplate {
        event_kind: "draugr_awakening",
        category: "dragons_supernatural",
        label: "Draugr Awakening",
        summary_template: "Restless draugr spilled from a nearby barrow outside {location}.",
        default_significance: 0.7,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: false,
        involved_factions: &["companions"],
    },
    // --- Civil War & Factions ---
    SkyrimEventTemplate {
        event_kind: "faction_skirmish",
        category: "civil_war_factions",
        label: "Civil War Skirmish",
        summary_template: "Stormcloak and Imperial patrols clashed on the road outside {location}.",
        default_significance: 0.85,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &["stormcloaks", "imperial_legion"],
    },
    SkyrimEventTemplate {
        event_kind: "fort_captured",
        category: "civil_war_factions",
        label: "Fort Captured",
        summary_template: "A strategic fort near {location} changed hands in a fierce siege!",
        default_significance: 0.95,
        default_reputation_delta: 15.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &["stormcloaks", "imperial_legion"],
    },
    SkyrimEventTemplate {
        event_kind: "jarl_decree",
        category: "civil_war_factions",
        label: "Jarl's Decree",
        summary_template: "The Jarl of {location} issued an urgent decree tightening city patrols.",
        default_significance: 0.75,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "thalmor_patrol",
        category: "civil_war_factions",
        label: "Thalmor Justiciar Patrol",
        summary_template: "Thalmor Justiciars marched through {location} questioning locals about Talos.",
        default_significance: 0.7,
        default_reputation_delta: -5.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["thalmor", "stormcloaks"],
    },
    SkyrimEventTemplate {
        event_kind: "companions_hunt",
        category: "civil_war_factions",
        label: "Companions Beast Hunt",
        summary_template: "Warriors of the Companions rode out near {location} to slay a giant threat.",
        default_significance: 0.65,
        default_reputation_delta: 10.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["companions"],
    },
    // --- Crimes & Law ---
    SkyrimEventTemplate {
        event_kind: "silent_theft",
        category: "crimes_law",
        label: "Silent Theft (0w INV-1)",
        summary_template: "An unseen theft occurred in {location} with zero witnesses (INV-1).",
        default_significance: 0.85,
        default_reputation_delta: -35.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: true,
        involved_factions: &["thieves_guild"],
    },
    SkyrimEventTemplate {
        event_kind: "witnessed_theft",
        category: "crimes_law",
        label: "Witnessed Theft",
        summary_template: "A brazen theft was spotted in the market of {location}!",
        default_significance: 0.6,
        default_reputation_delta: -18.0,
        default_propagation: PropagationRadius::MaxHops(0),
        default_witnessless: false,
        involved_factions: &["thieves_guild"],
    },
    SkyrimEventTemplate {
        event_kind: "witnessed_murder",
        category: "crimes_law",
        label: "Witnessed Murder",
        summary_template: "A cold-blooded murder was witnessed in {location}!",
        default_significance: 0.9,
        default_reputation_delta: -40.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: false,
        involved_factions: &["dark_brotherhood"],
    },
    SkyrimEventTemplate {
        event_kind: "public_brawl",
        category: "crimes_law",
        label: "Tavern Brawl",
        summary_template: "A loud tavern brawl erupted in {location}, drawing a crowd.",
        default_significance: 0.45,
        default_reputation_delta: -8.0,
        default_propagation: PropagationRadius::MaxHops(0),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "jailbreak",
        category: "crimes_law",
        label: "Dungeon Jailbreak",
        summary_template: "A prisoner broke out of the {location} barracks in the dead of night!",
        default_significance: 0.75,
        default_reputation_delta: -20.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["thieves_guild"],
    },
    SkyrimEventTemplate {
        event_kind: "bounty_completed",
        category: "crimes_law",
        label: "Bounty Completed",
        summary_template: "A wanted bandit leader near {location} was brought down for the Jarl's bounty.",
        default_significance: 0.7,
        default_reputation_delta: 20.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: false,
        involved_factions: &[],
    },
    // --- Roads, Economy & Settlements ---
    SkyrimEventTemplate {
        event_kind: "bandit_ambush",
        category: "roads_economy",
        label: "Bandit Road Ambush",
        summary_template: "Bandits ambushed travelers on the road near {location}.",
        default_significance: 0.65,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "lost_caravan",
        category: "roads_economy",
        label: "Lost Merchant Caravan",
        summary_template: "A merchant caravan went missing en route to {location}.",
        default_significance: 0.65,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "merchant_shortage",
        category: "roads_economy",
        label: "Trade Supply Shortage",
        summary_template: "Smiths and traders in {location} reported a sharp shortage of iron and grain.",
        default_significance: 0.55,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "monster_raid",
        category: "roads_economy",
        label: "Beast Farm Raid",
        summary_template: "Beasts raided the outer farms of {location} overnight.",
        default_significance: 0.65,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "missing_scout",
        category: "roads_economy",
        label: "Missing Scout",
        summary_template: "A local scout vanished in the wilds outside {location}.",
        default_significance: 0.55,
        default_reputation_delta: 0.0,
        default_propagation: PropagationRadius::MaxHops(1),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "kidnapping",
        category: "roads_economy",
        label: "Citizen Kidnapping",
        summary_template: "A resident of {location} was abducted by unknown assailants.",
        default_significance: 0.75,
        default_reputation_delta: -5.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    // --- Quests & Exploration ---
    SkyrimEventTemplate {
        event_kind: "quest_milestone",
        category: "quests_exploration",
        label: "Major Quest Milestone",
        summary_template: "A historic heroic deed was accomplished in {location}, stirring all of Skyrim!",
        default_significance: 0.9,
        default_reputation_delta: 25.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "artifact_discovery",
        category: "quests_exploration",
        label: "Ancient Artifact Found",
        summary_template: "An ancient relic was unearthed in ruins near {location}.",
        default_significance: 0.7,
        default_reputation_delta: 10.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &["college_of_winterhold"],
    },
    SkyrimEventTemplate {
        event_kind: "heroic_rescue",
        category: "quests_exploration",
        label: "Heroic Rescue",
        summary_template: "Captured travelers were rescued from raiders outside {location}!",
        default_significance: 0.75,
        default_reputation_delta: 22.0,
        default_propagation: PropagationRadius::MaxHops(2),
        default_witnessless: false,
        involved_factions: &[],
    },
    SkyrimEventTemplate {
        event_kind: "bard_song_rumor",
        category: "quests_exploration",
        label: "Bard Ballad & Rumor",
        summary_template: "Bards in {location} began singing a new ballad spreading tales across the holds.",
        default_significance: 0.8,
        default_reputation_delta: 12.0,
        default_propagation: PropagationRadius::Unbounded,
        default_witnessless: false,
        involved_factions: &["bards_college"],
    },
];

/// Builds a `WorldEvent` from `SKYRIM_EVENT_CATALOG` for a target settlement (Zero-LLM).
pub fn build_catalog_world_event(
    world_pack: &WorldPack,
    event_kind: &str,
    location_id: &str,
    game_time: f64,
    witness_mode: Option<&str>,
    custom_summary: Option<&str>,
) -> Option<WorldEvent> {
    let tpl = SKYRIM_EVENT_CATALOG
        .iter()
        .find(|t| t.event_kind == event_kind)?;
    let loc = world_pack
        .locations
        .iter()
        .find(|l| l.id == location_id)
        .or_else(|| world_pack.locations.first())?;

    let force_silent = witness_mode
        .map(|m| m.eq_ignore_ascii_case("silent") || m.eq_ignore_ascii_case("zero"))
        .unwrap_or(tpl.default_witnessless);

    let witnesses: Vec<EntityId> = if force_silent {
        Vec::new()
    } else {
        let mut local: Vec<EntityId> = world_pack
            .npcs
            .iter()
            .filter(|n| n.current_location == loc.id)
            .take(3)
            .map(|n| n.id.clone())
            .collect();
        if local.is_empty() {
            local.push(format!("witness_{}", loc.id));
        }
        local
    };

    let short = &Uuid::new_v4().simple().to_string()[..8];
    let summary = custom_summary
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| tpl.summary_template.replace("{location}", &loc.name));

    Some(WorldEvent {
        id: format!("ev_{}_{short}", tpl.event_kind),
        event_kind: tpl.event_kind.to_string(),
        actor_id: if tpl.category == "crimes_law" || tpl.event_kind == "dragon_slain" {
            "player".to_string()
        } else {
            "world_sim".to_string()
        },
        location_id: loc.id.clone(),
        game_time,
        summary,
        significance: tpl.default_significance,
        perception_radius_meters: 40.0,
        perception_channel: PerceptionChannel::Sight,
        propagation_radius: tpl.default_propagation,
        reputation_delta: tpl.default_reputation_delta,
        witnesses,
        involved_factions: tpl.involved_factions.iter().map(|f| (*f).to_string()).collect(),
    })
}

/// Expanded offline simulation event catalog (journal#42, journal#43, journal#213, journal#216).
pub const OFFLINE_EVENT_ARCHETYPES: &[&str] = &[
    "bandit_ambush",
    "missing_scout",
    "monster_raid",
    "faction_skirmish",
    "lost_caravan",
    "artifact_discovery",
    "kidnapping",
    "witnessed_theft",
    "public_brawl",
    "heroic_rescue",
    "bounty_completed",
    "vampire_attack",
    "fort_captured",
    "jailbreak",
    "dragon_attack",
    "thalmor_patrol",
    "companions_hunt",
    "bard_song_rumor",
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

        // Pick up to 4 surviving witnesses from the target settlement (or fallback to a named survivor scout)
        // so INV-1 is respected and news can propagate from actual witnesses (including off-screen NPCs).
        let mut witnesses: Vec<EntityId> = world_pack
            .npcs
            .iter()
            .filter(|n| n.current_location == loc.id)
            .take(4)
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

        let catalog_tpl = SKYRIM_EVENT_CATALOG
            .iter()
            .find(|t| t.event_kind == archetype);
        let final_summary = catalog_tpl
            .map(|t| t.summary_template.replace("{location}", &loc.name))
            .unwrap_or(summary);
        let final_prop = catalog_tpl
            .map(|t| t.default_propagation)
            .unwrap_or(prop_radius);
        let final_sig = catalog_tpl
            .map(|t| t.default_significance)
            .unwrap_or(if archetype == "faction_skirmish" { 0.85 } else { 0.65 });
        let final_rep_delta = catalog_tpl
            .map(|t| t.default_reputation_delta)
            .unwrap_or(0.0);
        let final_factions: Vec<EntityId> = catalog_tpl
            .map(|t| t.involved_factions.iter().map(|f| (*f).to_string()).collect())
            .unwrap_or_else(|| {
                if archetype == "faction_skirmish" {
                    vec!["stormcloaks".into(), "imperial_legion".into()]
                } else {
                    vec![]
                }
            });

        let event = WorldEvent {
            id: event_id.clone(),
            event_kind: archetype.to_string(),
            actor_id: "world_sim".to_string(),
            location_id: loc.id.clone(),
            game_time: current_game_time,
            summary: final_summary,
            significance: final_sig,
            perception_radius_meters: 40.0,
            perception_channel: PerceptionChannel::Sight,
            propagation_radius: final_prop,
            reputation_delta: final_rep_delta,
            witnesses,
            involved_factions: final_factions,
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
                    provenance: Some(crate::EpistemicProvenance::OverheardBanter {
                        speaker_name: holder_name.to_string(),
                        location_id: relation.to_string(),
                    }),
                });
            }
        }
    }

    new_grants
}
