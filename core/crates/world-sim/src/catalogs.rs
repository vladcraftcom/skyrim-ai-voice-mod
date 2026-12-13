use crate::{
    RelationshipImpact, SimActorRole, WorldSimCatalog, WorldSimEventTemplate,
};
use domain::model::PropagationRadius;

/// Returns the default `WorldSimCatalog` for a given `WorldPack::game_id`.
///
/// Matches known game packs (`"skyrim"`, `"stalker2"`) and falls back to a
/// completely game-agnostic generic catalog for any unknown `game_id`.
pub fn catalog_for_game(game_id: &str) -> WorldSimCatalog {
    let lower = game_id.to_ascii_lowercase();
    if lower.contains("skyrim") {
        skyrim_living_world_catalog()
    } else if lower.contains("stalker") || lower.contains("zone") {
        stalker2_sample_catalog()
    } else {
        generic_fallback_catalog(game_id)
    }
}

/// 16 rich, named-NPC living-world mock templates for Skyrim (Milestone 13, journal#273).
pub fn skyrim_living_world_catalog() -> WorldSimCatalog {
    WorldSimCatalog {
        game_id: "skyrim".to_string(),
        templates: vec![
            // 1. Quarrel / Falling out
            WorldSimEventTemplate {
                event_kind: "npc_quarrel".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} in {location} had a bitter quarrel with {npc_b} — their relationship soured.".into(),
                hud_template: "{npc_a} in {location} quarreled with {npc_b} (relations soured)".into(),
                significance: 0.45,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -25.0,
                    delta_b_to_a: -25.0,
                    reason_template: "Bitter quarrel in {location}".into(),
                }),
            },
            // 2. Alliance / Friendship
            WorldSimEventTemplate {
                event_kind: "npc_alliance".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} in {location} struck a close alliance over evening mead.".into(),
                hud_template: "{npc_a} and {npc_b} formed an alliance in {location}".into(),
                significance: 0.40,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: 20.0,
                    delta_b_to_a: 20.0,
                    reason_template: "Struck a close alliance in {location}".into(),
                }),
            },
            // 3. Robbery
            WorldSimEventTemplate {
                event_kind: "robbery".into(),
                category: "crime".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} was robbed in broad daylight in {location}; {npc_b} swears they saw the culprit flee.".into(),
                hud_template: "{npc_a} was robbed in {location} ({npc_b} witnessed the escape)".into(),
                significance: 0.60,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: None,
            },
            // 4. Heist
            WorldSimEventTemplate {
                event_kind: "treasury_heist".into(),
                category: "crime".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Shadowy thieves broke into {npc_a}'s strongbox in {location} and vanished before the watch arrived.".into(),
                hud_template: "Thieves raided {npc_a}'s strongbox in {location}".into(),
                significance: 0.65,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            // 5. Murder mystery
            WorldSimEventTemplate {
                event_kind: "mysterious_murder".into(),
                category: "crime".into(),
                role: SimActorRole::NpcPair,
                summary_template: "Dark whispers in {location}: {npc_a} accuses {npc_b} of involvement in a midnight murder near the gates.".into(),
                hud_template: "Murder rumor in {location}: {npc_a} suspects {npc_b}".into(),
                significance: 0.80,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -35.0,
                    delta_b_to_a: -20.0,
                    reason_template: "Accused of involvement in a murder in {location}".into(),
                }),
            },
            // 6. Resurrection rumor
            WorldSimEventTemplate {
                event_kind: "dark_resurrection".into(),
                category: "arcane".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Travelers from {location} whisper that {npc_a} witnessed a forbidden resurrection ritual outside the walls.".into(),
                hud_template: "{npc_a} reported a dark resurrection ritual near {location}".into(),
                significance: 0.85,
                propagation_radius: PropagationRadius::Unbounded,
                relationship_impact: None,
            },
            // 7. Forbidden necromancy
            WorldSimEventTemplate {
                event_kind: "forbidden_necromancy".into(),
                category: "arcane".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Word spreads from {location}: {npc_a} was caught studying a forbidden tome of necromancy.".into(),
                hud_template: "{npc_a} in {location} was caught studying forbidden necromancy".into(),
                significance: 0.75,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            // 8. Arcane breakthrough
            WorldSimEventTemplate {
                event_kind: "arcane_breakthrough".into(),
                category: "arcane".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} in {location} mastered a rare destruction spell, lighting up the night sky.".into(),
                hud_template: "{npc_a} mastered a rare spell in {location}".into(),
                significance: 0.65,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            // 9. Legendary forging
            WorldSimEventTemplate {
                event_kind: "legendary_forging".into(),
                category: "craft".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} forged a masterwork blade of legendary steel in {location}, drawing bids from across the hold.".into(),
                hud_template: "{npc_a} forged a legendary blade in {location}".into(),
                significance: 0.70,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            // 10. Alchemy mastery
            WorldSimEventTemplate {
                event_kind: "alchemy_mastery".into(),
                category: "craft".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} in {location} brewed a miraculous restorative elixir coveted by local nobles.".into(),
                hud_template: "{npc_a} brewed a rare elixir in {location}".into(),
                significance: 0.55,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: None,
            },
            // 11. Local uprising
            WorldSimEventTemplate {
                event_kind: "local_uprising".into(),
                category: "politics".into(),
                role: SimActorRole::SettlementOnly,
                summary_template: "Unrest boiled over in {location}: angry townsfolk rallied in the square demanding lower taxes.".into(),
                hud_template: "A popular uprising erupted in {location}!".into(),
                significance: 0.85,
                propagation_radius: PropagationRadius::Unbounded,
                relationship_impact: None,
            },
            // 12. Tavern brawl
            WorldSimEventTemplate {
                event_kind: "tavern_brawl".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} came to blows in the {location} tavern over a rigged dice game.".into(),
                hud_template: "{npc_a} and {npc_b} started a tavern brawl in {location}".into(),
                significance: 0.45,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -18.0,
                    delta_b_to_a: -18.0,
                    reason_template: "Tavern brawl in {location}".into(),
                }),
            },
            // 13. Honor duel
            WorldSimEventTemplate {
                event_kind: "honor_duel".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} challenged {npc_b} to a duel of honor outside {location} at dawn.".into(),
                hud_template: "{npc_a} challenged {npc_b} to an honor duel in {location}".into(),
                significance: 0.65,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -22.0,
                    delta_b_to_a: -22.0,
                    reason_template: "Challenged to an honor duel in {location}".into(),
                }),
            },
            // 14. Dragon sighting
            WorldSimEventTemplate {
                event_kind: "dragon_sighting".into(),
                category: "threat".into(),
                role: SimActorRole::SettlementOnly,
                summary_template: "Lookouts in {location} sounded the horn as a dragon circled high above the rooftops.".into(),
                hud_template: "A dragon was sighted circling over {location}!".into(),
                significance: 0.90,
                propagation_radius: PropagationRadius::Unbounded,
                relationship_impact: None,
            },
            // 15. Caravan ambush
            WorldSimEventTemplate {
                event_kind: "caravan_ambush".into(),
                category: "threat".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Bandits ambushed a trade caravan bound for {location}; {npc_a} barely escaped with the ledger.".into(),
                hud_template: "Bandits ambushed a caravan near {location} ({npc_a} escaped)".into(),
                significance: 0.70,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            // 16. Midnight pact
            WorldSimEventTemplate {
                event_kind: "midnight_pact".into(),
                category: "intrigue".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} were spotted sealing a secretive midnight pact behind the {location} stables.".into(),
                hud_template: "{npc_a} and {npc_b} sealed a secret midnight pact in {location}".into(),
                significance: 0.60,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: 15.0,
                    delta_b_to_a: 15.0,
                    reason_template: "Sealed a midnight pact in {location}".into(),
                }),
            },
        ],
    }
}

/// Sample Zone living-world catalog for S.T.A.L.K.E.R. 2 (Milestone 13, journal#275).
/// Proves `WorldSimEngine` has zero Skyrim hardcoding and works directly on any Zone `WorldPack`.
pub fn stalker2_sample_catalog() -> WorldSimCatalog {
    WorldSimCatalog {
        game_id: "stalker2".to_string(),
        templates: vec![
            WorldSimEventTemplate {
                event_kind: "stalker_feud".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} fell out at {location} over a disputed artifact split.".into(),
                hud_template: "{npc_a} and {npc_b} clashed at {location} over an artifact split".into(),
                significance: 0.55,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -30.0,
                    delta_b_to_a: -30.0,
                    reason_template: "Disputed artifact split at {location}".into(),
                }),
            },
            WorldSimEventTemplate {
                event_kind: "artifact_discovery".into(),
                category: "zone".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} pulled a rare anomalous artifact from a field near {location}.".into(),
                hud_template: "{npc_a} recovered a rare artifact near {location}".into(),
                significance: 0.70,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            WorldSimEventTemplate {
                event_kind: "mutant_ambush".into(),
                category: "threat".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "A pack of bloodsuckers ambushed {npc_a}'s patrol outside {location}.".into(),
                hud_template: "Mutants ambushed {npc_a}'s squad near {location}".into(),
                significance: 0.75,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
            },
            WorldSimEventTemplate {
                event_kind: "monolith_raid".into(),
                category: "faction".into(),
                role: SimActorRole::SettlementOnly,
                summary_template: "Monolith fighters probed the perimeter checkpoints around {location}.".into(),
                hud_template: "Monolith raid reported on {location}'s perimeter!".into(),
                significance: 0.85,
                propagation_radius: PropagationRadius::Unbounded,
                relationship_impact: None,
            },
            WorldSimEventTemplate {
                event_kind: "emission_anomaly".into(),
                category: "zone".into(),
                role: SimActorRole::SettlementOnly,
                summary_template: "A sudden psi-emission rattled {location}, shifting nearby anomaly fields.".into(),
                hud_template: "A psi-emission shifted anomaly fields around {location}".into(),
                significance: 0.90,
                propagation_radius: PropagationRadius::Unbounded,
                relationship_impact: None,
            },
        ],
    }
}

/// Minimal game-agnostic fallback catalog for any custom `WorldPack`.
pub fn generic_fallback_catalog(game_id: &str) -> WorldSimCatalog {
    WorldSimCatalog {
        game_id: game_id.to_string(),
        templates: vec![
            WorldSimEventTemplate {
                event_kind: "local_dispute".into(),
                category: "social".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} had a heated dispute in {location}.".into(),
                hud_template: "{npc_a} and {npc_b} disputed in {location}".into(),
                significance: 0.45,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -20.0,
                    delta_b_to_a: -20.0,
                    reason_template: "Heated dispute in {location}".into(),
                }),
            },
            WorldSimEventTemplate {
                event_kind: "notable_deed".into(),
                category: "world".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} accomplished a notable deed in {location}.".into(),
                hud_template: "{npc_a} made headlines in {location}".into(),
                significance: 0.55,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: None,
            },
        ],
    }
}
