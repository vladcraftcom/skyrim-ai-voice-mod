//! Pluggable game-specific consequence catalogs (`skyrim`, `stalker2`).
//!
//! All game flavor lives strictly in data catalogs; the core `ConsequenceDirector` engine
//! contains zero game-specific strings or assumptions.

use serde::{Deserialize, Serialize};

/// Reusable consequence template inside a game's `ConsequenceCatalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsequenceTemplate {
    pub id: String,
    #[serde(default)]
    pub trigger_event_kinds: Vec<String>,
    #[serde(default)]
    pub trigger_categories: Vec<String>,
    pub aftermath_summary_template: String,
    pub local_memory_template: String,
    pub contract_sender_template: String,
    pub contract_title_template: String,
    pub contract_body_template: String,
    pub reward_currency: i32,
    pub item_base_archetype_id: String,
    pub item_custom_name_template: String,
    pub item_lore_template: String,
    pub item_power_multiplier: f32,
    pub item_value_bonus: i32,
    pub agent_reaction_template: String,
}

/// Game-specific collection of consequence templates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsequenceCatalog {
    pub game_id: String,
    pub templates: Vec<ConsequenceTemplate>,
}

/// Returns the default `ConsequenceCatalog` for `game_id` (`"stalker2"` or `"skyrim"`).
pub fn catalog_for_game(game_id: &str) -> ConsequenceCatalog {
    if game_id.eq_ignore_ascii_case("stalker2") {
        stalker2_director_catalog()
    } else {
        skyrim_director_catalog()
    }
}

/// Skyrim consequence catalog (pluggable data — never hardcoded in `engine.rs`).
pub fn skyrim_director_catalog() -> ConsequenceCatalog {
    ConsequenceCatalog {
        game_id: "skyrim".into(),
        templates: vec![
            ConsequenceTemplate {
                id: "legendary_blade_forged".into(),
                trigger_event_kinds: vec![
                    "legendary_forging".into(),
                    "masterwork_forged".into(),
                    "guild_trade".into(),
                    "market_boom".into(),
                ],
                trigger_categories: vec!["craft".into(), "economy".into()],
                aftermath_summary_template: "{actor} forged a legendary masterwork blade '{item}' in {location}; word of its razor edge already has collectors bidding in secret.".into(),
                local_memory_template: "{actor} is fiercely proud of forging '{item}' in {location} and guards it closely.".into(),
                contract_sender_template: "Anonymous Collector".into(),
                contract_title_template: "Contract: Acquire {item}".into(),
                contract_body_template: "{player}, word reached me that {actor} in {location} just forged a one-of-a-kind blade called '{item}'. Bring it to me by any means — stealth or coin — and {reward} septims are yours.".into(),
                reward_currency: 650,
                // Verified Skyrim.esm Skyforge Steel Sword base FormID
                item_base_archetype_id: "0x0009F25D".into(),
                item_custom_name_template: "{actor}'s Frostbite Blade".into(),
                item_lore_template: "A masterwork blade quenched in {location} by {actor}, humming with battle-ready balance.".into(),
                item_power_multiplier: 1.65,
                item_value_bonus: 450,
                agent_reaction_template: "Discuss the masterwork blade '{item}' forged in {location} and guard against collectors.".into(),
            },
            ConsequenceTemplate {
                id: "stolen_heirloom_bounty".into(),
                trigger_event_kinds: vec![
                    "treasury_heist".into(),
                    "theft_scandal".into(),
                    "mysterious_murder".into(),
                    "tavern_brawl".into(),
                    "honor_duel".into(),
                ],
                trigger_categories: vec!["crime".into(), "social".into()],
                aftermath_summary_template: "Following trouble in {location}, {actor}'s prized '{item}' went missing and a discreet recovery bounty was dispatched by courier.".into(),
                local_memory_template: "{actor} is furious about the trouble in {location} and wants '{item}' recovered.".into(),
                contract_sender_template: "{actor} of {location}".into(),
                contract_title_template: "Urgent: Recover {item}".into(),
                contract_body_template: "{player}, I need a capable hand in {location}. My heirloom '{item}' is at risk after recent trouble. Retrieve it and I will pay {reward} septims.".into(),
                reward_currency: 400,
                // Verified Skyrim.esm Steel Dagger base FormID
                item_base_archetype_id: "0x0001397E".into(),
                item_custom_name_template: "{actor}'s Silver-Etched Dirk".into(),
                item_lore_template: "A finely balanced family dirk tied to {actor} of {location}.".into(),
                item_power_multiplier: 1.45,
                item_value_bonus: 280,
                agent_reaction_template: "React to the stolen heirloom '{item}' in {location} with suspicion and urgency.".into(),
            },
            ConsequenceTemplate {
                id: "ancient_relic_unearthed".into(),
                trigger_event_kinds: vec![
                    "arcane_breakthrough".into(),
                    "dark_resurrection".into(),
                    "dragon_sighting".into(),
                    "caravan_ambush".into(),
                    "local_uprising".into(),
                ],
                trigger_categories: vec!["arcane".into(), "threat".into(), "politics".into()],
                aftermath_summary_template: "An ancient relic '{item}' surfaced near {location}, drawing the attention of {actor} and rival treasure hunters.".into(),
                local_memory_template: "{actor} witnessed the discovery of '{item}' near {location}.".into(),
                contract_sender_template: "Arcane Researcher".into(),
                contract_title_template: "Expedition Notice: {item}".into(),
                contract_body_template: "{player}, reports from {location} say {actor} uncovered '{item}'. Inspect it before rival hunters claim it — {reward} septims await.".into(),
                reward_currency: 800,
                // Verified Skyrim.esm Dwarven Sword base FormID
                item_base_archetype_id: "0x00013991".into(),
                item_custom_name_template: "Relic of {location}".into(),
                item_lore_template: "An ancient gilded blade unearthed near {location} during {actor}'s watch.".into(),
                item_power_multiplier: 1.75,
                item_value_bonus: 600,
                agent_reaction_template: "Speak cautiously about the ancient relic '{item}' unearthed near {location}.".into(),
            },
        ],
    }
}

/// S.T.A.L.K.E.R. 2 Zone consequence catalog — zero Skyrim terms.
pub fn stalker2_director_catalog() -> ConsequenceCatalog {
    ConsequenceCatalog {
        game_id: "stalker2".into(),
        templates: vec![ConsequenceTemplate {
            id: "zone_artifact_surfaced".into(),
            trigger_event_kinds: vec![
                "anomaly_surge".into(),
                "emission_aftermath".into(),
                "artifact_discovery".into(),
            ],
            trigger_categories: vec!["anomaly".into(), "zone".into(), "faction".into()],
            aftermath_summary_template: "After a fresh emission near {location}, {actor} tracked a rare anomalous artifact '{item}'.".into(),
            local_memory_template: "{actor} picked up strong detector readings for '{item}' near {location}.".into(),
            contract_sender_template: "Sidorovich (PDA Broadcast)".into(),
            contract_title_template: "PDA Contract: Retrieve {item}".into(),
            contract_body_template: "{player}, {actor} near {location} logged readings of '{item}'. Haul it back before rival squads reach the anomaly field — {reward} coupons.".into(),
            reward_currency: 12000,
            item_base_archetype_id: "stalker2_artifact_compass_base".into(),
            item_custom_name_template: "{location} Soul-Shard".into(),
            item_lore_template: "A humming gravitational artifact condensed by a Zone emission near {location}.".into(),
            item_power_multiplier: 1.55,
            item_value_bonus: 8000,
            agent_reaction_template: "Warn nearby stalkers about the anomalous surge around '{item}' near {location}.".into(),
        }],
    }
}
