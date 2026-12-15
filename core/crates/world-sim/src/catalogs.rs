use crate::{
    EventVisibility, RelationshipImpact, SimActorRole, VisibleStagingHint, WorldSimCatalog,
    WorldSimEventTemplate,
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
    let templates = vec![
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 17. Rural / Agriculture — Lost Livestock (M24-3 #463)
            WorldSimEventTemplate {
                event_kind: "lost_livestock".into(),
                category: "rural".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "{npc_a} outside {location} lost a prized goat and two sheep after wolves spooked the pasture at dawn.".into(),
                hud_template: "{npc_a} near {location} lost livestock to prowling wolves".into(),
                significance: 0.72,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: None,
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 18. Rural / Agriculture — Bumper Harvest
            WorldSimEventTemplate {
                event_kind: "harvest_surplus".into(),
                category: "rural".into(),
                role: SimActorRole::NpcPair,
                summary_template: "{npc_a} and {npc_b} brought in a bumper wheat and cabbage harvest at {location}, easing winter food worries.".into(),
                hud_template: "{npc_a} and {npc_b} brought in a bumper harvest in {location}".into(),
                significance: 0.50,
                propagation_radius: PropagationRadius::MaxHops(1),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: 12.0,
                    delta_b_to_a: 12.0,
                    reason_template: "Shared a prosperous harvest in {location}".into(),
                }),
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 19. Trade / Khajiit Caravan Arrival
            WorldSimEventTemplate {
                event_kind: "khajiit_caravan_arrival".into(),
                category: "trade".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "A Khajiit trade caravan pitched camp outside {location}, bargaining spiced moon-sugar wares and Elsweyr silks with {npc_a}.".into(),
                hud_template: "Khajiit caravan trading outside {location} with {npc_a}".into(),
                significance: 0.65,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 20. Politics / Civil War Patrol Friction
            WorldSimEventTemplate {
                event_kind: "civil_war_skirmish".into(),
                category: "politics".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Imperial and Stormcloak scouts exchanged arrows along the road to {location}; {npc_a} warns travelers to keep their heads down.".into(),
                hud_template: "Imperial-Stormcloak skirmish reported near {location} by {npc_a}".into(),
                significance: 0.80,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 21. Culture — Orc Stronghold / Dunmer / Argonian Labor Dispute
            WorldSimEventTemplate {
                event_kind: "guild_wage_dispute".into(),
                category: "culture".into(),
                role: SimActorRole::NpcPair,
                summary_template: "Tempers flared in {location} as {npc_a} clashed with {npc_b} over fair wages for Dunmer and Argonian laborers.".into(),
                hud_template: "Labor dispute in {location} between {npc_a} and {npc_b}".into(),
                significance: 0.75,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: -18.0,
                    delta_b_to_a: -18.0,
                    reason_template: "Clashed over workers' wages in {location}".into(),
                }),
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 22. Dwemer Ruin Tremor
            WorldSimEventTemplate {
                event_kind: "dwemer_tremor".into(),
                category: "dwemer".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Steam vents hissed beneath old Dwemer stonework near {location}; {npc_a} heard metallic clanking echoing from the ruins.".into(),
                hud_template: "{npc_a} reported Dwemer machinery stirring near {location}".into(),
                significance: 0.82,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 23. Wildlife / Beast Sighting (Werewolf / Vampire / Sabre Cat)
            WorldSimEventTemplate {
                event_kind: "night_beast_sighting".into(),
                category: "wildlife".into(),
                role: SimActorRole::SingleNpc,
                summary_template: "Hunters near {location} found torn elk carcasses; {npc_a} fears a pack of werewolves or nocturnal predators prowls the ridge.".into(),
                hud_template: "{npc_a} warned of nocturnal beasts prowling near {location}".into(),
                significance: 0.78,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: None,
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
            // 24. Unrest / Tax Protest (Causal escalation when prosperity drops)
            WorldSimEventTemplate {
                event_kind: "settlement_unrest".into(),
                category: "unrest".into(),
                role: SimActorRole::NpcPair,
                summary_template: "Frustrated by lean trade and road raids, {npc_a} and {npc_b} rallied citizens in {location} demanding better guard patrols.".into(),
                hud_template: "Unrest rising in {location}: {npc_a} and {npc_b} demand guard patrols".into(),
                significance: 0.84,
                propagation_radius: PropagationRadius::MaxHops(2),
                relationship_impact: Some(RelationshipImpact {
                    delta_a_to_b: 10.0,
                    delta_b_to_a: 10.0,
                    reason_template: "Stood together demanding safer roads in {location}".into(),
                }),
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
    ];
    // M27-1 (#510, #520): Append 34 Living Skyrim 2.0 Visible + Invisible patterns
    // covering Civic, Economy, Culture, Infrastructure, Crime, Hold/Faction & Wilderness/Arcane
    // across all 15 Skyrim holds & settlements (docs/plans/m27_living_skyrim_scenarios.md).
    let mut catalog = WorldSimCatalog {
        game_id: "skyrim".to_string(),
        templates: templates,
    };
    catalog.templates.extend(m27_living_skyrim_patterns());
    catalog
}

fn vis_actors(
    event_kind: &str,
    category: &str,
    affinity: &[&str],
    summary: &str,
    hud: &str,
    significance: f32,
    archetype_id: &str,
    count: u32,
    hostile: bool,
) -> WorldSimEventTemplate {
    WorldSimEventTemplate {
        event_kind: event_kind.into(),
        category: category.into(),
        role: SimActorRole::NpcPair,
        summary_template: summary.into(),
        hud_template: hud.into(),
        significance,
        propagation_radius: PropagationRadius::MaxHops(2),
        relationship_impact: None,
        visibility: EventVisibility::Visible,
        settlement_affinity: affinity.iter().map(|s| (*s).to_string()).collect(),
        visible_staging: Some(VisibleStagingHint::SpawnActors {
            archetype_id: archetype_id.into(),
            count,
            hostile_to_player: hostile,
        }),
    }
}

fn vis_skirmish(
    event_kind: &str,
    category: &str,
    affinity: &[&str],
    summary: &str,
    hud: &str,
    significance: f32,
    side_a: &str,
    count_a: u32,
    side_b: &str,
    count_b: u32,
) -> WorldSimEventTemplate {
    WorldSimEventTemplate {
        event_kind: event_kind.into(),
        category: category.into(),
        role: SimActorRole::NpcPair,
        summary_template: summary.into(),
        hud_template: hud.into(),
        significance,
        propagation_radius: PropagationRadius::MaxHops(2),
        relationship_impact: None,
        visibility: EventVisibility::Visible,
        settlement_affinity: affinity.iter().map(|s| (*s).to_string()).collect(),
        visible_staging: Some(VisibleStagingHint::SpawnSkirmish {
            side_a_archetype: side_a.into(),
            side_a_count: count_a,
            side_b_archetype: side_b.into(),
            side_b_count: count_b,
        }),
    }
}

fn invis_pattern(
    event_kind: &str,
    category: &str,
    affinity: &[&str],
    summary: &str,
    hud: &str,
    significance: f32,
) -> WorldSimEventTemplate {
    WorldSimEventTemplate {
        event_kind: event_kind.into(),
        category: category.into(),
        role: SimActorRole::NpcPair,
        summary_template: summary.into(),
        hud_template: hud.into(),
        significance,
        propagation_radius: PropagationRadius::MaxHops(2),
        relationship_impact: None,
        visibility: EventVisibility::Invisible,
        settlement_affinity: affinity.iter().map(|s| (*s).to_string()).collect(),
        visible_staging: None,
    }
}

/// 34 Living Skyrim 2.0 scenario patterns (M27-1, docs/plans/m27_living_skyrim_scenarios.md).
pub fn m27_living_skyrim_patterns() -> Vec<WorldSimEventTemplate> {
    vec![
        // --- 1. Civic, Economic, Cultural & Infrastructure (10 patterns, 15/15 settlements) ---
        vis_actors("lumber_tariff_deadlock", "economy", &["riverwood", "falkreath", "dragon_bridge", "ivarstead"],
            "Word around {location} is that {npc_a} halted the timber wagons after {npc_b} hiked the hold's haulage toll without warning.",
            "Timber tariff dispute stalled wagons in {location}", 0.55, "whiterun_guard", 2, false),
        vis_actors("bridge_masonry_repair", "infrastructure", &["dragon_bridge", "whiterun", "windhelm", "markarth"],
            "{npc_a} hired masons in {location} to shore up cracked span buttresses before frost-heave brings down {npc_b}'s supply carts.",
            "Bridge masonry repairs underway in {location}", 0.45, "whiterun_guard", 2, false),
        vis_skirmish("dockside_customs_brawl", "civic", &["solitude", "windhelm", "riften", "dawnstar"],
            "Tempers boiled over on the {location} piers when {npc_a} accused {npc_b} of slipping unmarked crates past the harbormaster's ledger.",
            "Dockside customs brawl erupted in {location}", 0.60, "bandit", 2, "whiterun_guard", 2),
        vis_actors("bardic_skald_flyting", "culture", &["solitude", "whiterun", "riften", "winterhold"],
            "Half the hearth in {location} gathered to hear {npc_a} and {npc_b} trade biting verses over old Nord heroes and Jarls' promises.",
            "Skald flyting contest drew crowds in {location}", 0.40, "whiterun_guard", 1, false),
        vis_actors("ore_vein_strike_rush", "economy", &["markarth", "dawnstar", "shors_stone", "karthwasten"],
            "Word leaked out of {location} that {npc_a} struck a rich seam deep in the shaft, leaving {npc_b} scrambling to hire extra picks and guards.",
            "Rich ore vein strike sparked a rush in {location}", 0.65, "whiterun_guard", 2, false),
        invis_pattern("jarls_grain_requisition", "civic", &["whiterun", "rorikstead", "riverwood", "ivarstead"],
            "Stewards from {location} quieted the market after {npc_a} handed {npc_b} a sealed writ requisitioning winter wheat for garrison stores.",
            "Jarl's grain requisition writ issued in {location}", 0.55),
        invis_pattern("marsh_causeway_drainage", "infrastructure", &["morthal", "dawnstar", "winterhold", "falkreath"],
            "{npc_a} petitioned the {location} court for ditch-diggers after meltwater and mire washed out {npc_b}'s stretch of the high road.",
            "Causeway drainage works approved near {location}", 0.45),
        invis_pattern("chapel_ancestral_vigil", "culture", &["falkreath", "windhelm", "winterhold", "morthal"],
            "At dusk in {location}, {npc_a} lit tallow braziers with {npc_b} to keep the old vigil for kin lost to frost, battle, and time.",
            "Ancestral vigil softened feuds in {location}", 0.40),
        invis_pattern("smuggled_skooma_crackdown", "economy", &["riften", "markarth", "solitude", "karthwasten"],
            "Whispers in {location} say {npc_a} tipped off the watch about {npc_b}'s false-bottomed mead casks bound for back-alley buyers.",
            "Watch cracked down on smuggled casks in {location}", 0.60),
        vis_actors("pilgrim_wayshrine_escort", "civic", &["ivarstead", "rorikstead", "shors_stone", "winterhold"],
            "Before setting up the trail from {location}, {npc_a} hired {npc_b} and two stout blades to clear ice-wolves from the pilgrim path.",
            "Armed pilgrim escort mustered at {location}", 0.50, "whiterun_guard", 2, false),

        // --- 2. Crime, Underworld & Law-Enforcement (8 patterns) ---
        invis_pattern("skooma_smuggling_drop", "underworld", &["riften", "windhelm", "dawnstar", "whiterun"],
            "{npc_a} slipped behind the {location} warehouses after dusk to stash a crate of moon-sugar and skooma, unaware {npc_b} spotted the exchange.",
            "Suspected skooma drop spotted in {location}", 0.60),
        invis_pattern("pickpocket_ring", "crime", &["riften", "whiterun", "solitude", "markarth"],
            "Coin purses have been vanishing around the {location} market stalls; {npc_a} suspects {npc_b} is covering for a nimble-fingered crew.",
            "Pickpocket ring targeting stalls in {location}", 0.55),
        vis_skirmish("mine_labor_revolt", "unrest", &["markarth", "karthwasten", "shors_stone"],
            "Pickaxes went down in {location} as {npc_a} led bruised miners in a heated walkout against {npc_b}'s quota demands.",
            "Mine labor revolt broke out in {location}", 0.78, "orc_warrior", 3, "whiterun_guard", 2),
        vis_skirmish("rowdy_tavern_brawl", "unrest", &[],
            "Mead flagons flew across the {location} tavern after {npc_a} accused {npc_b} of crooked dice, drawing brawlers and watchmen alike.",
            "Rowdy tavern brawl erupted in {location}", 0.50, "bandit", 2, "whiterun_guard", 2),
        vis_actors("corrupt_guard_shakedown", "crime", &["riften", "markarth", "windhelm", "falkreath"],
            "{npc_a} watched a hold watchman corner {npc_b} in a {location} alley, demanding an unlisted gate tax in septims to stay out of the cells.",
            "Corrupt watch shakedown reported in {location}", 0.65, "whiterun_guard", 2, false),
        vis_actors("jailbreak_fugitive_sighting", "crime", &["markarth", "whiterun", "falkreath", "solitude", "dragon_bridge"],
            "Horns sounded around {location} after an iron-shackled fugitive slipped the barracks; {npc_a} and {npc_b} spotted them darting toward the treeline.",
            "Escaped fugitive sighted outside {location}", 0.72, "bandit", 2, true),
        invis_pattern("thieves_guild_heist_rumor", "underworld", &["solitude", "whiterun", "riften", "windhelm", "markarth"],
            "Whispered talk in {location} says a Shadowmark appeared beside {npc_a}'s vault, and {npc_b} overheard strangers casing the manor's back lock.",
            "Shadowmark heist rumor unsettled {location}", 0.65),
        invis_pattern("dark_brotherhood_whisper", "underworld", &["windhelm", "falkreath", "solitude", "dawnstar", "morthal"],
            "Chilled whispers drift through {location}: someone burned nightshade in secret, and {npc_a} fears {npc_b}'s name was spoken over a Black Sacrament.",
            "Black Sacrament whispers gripped {location}", 0.80),

        // --- 3. Hold & Faction Conflicts (8 patterns) ---
        vis_skirmish("legion_stormcloak_skirmish", "military", &["dragon_bridge", "rorikstead", "whiterun", "falkreath"],
            "Imperial and Stormcloak patrols clashed along the road outside {location}; {npc_a} spotted scouts rallying as {npc_b} barred the gatehouses.",
            "Imperial vs Stormcloak skirmish outside {location}", 0.85, "imperial_soldier", 3, "stormcloak_soldier", 3),
        vis_actors("war_tax_requisition_dispute", "politics", &["whiterun", "riverwood", "ivarstead", "solitude", "windhelm", "shors_stone"],
            "Armed tax collectors halted wagons at {location} to levy war grain; {npc_a} confronted {npc_b} over exemptions before swords were half-drawn.",
            "War-tax checkpoint sparked dispute in {location}", 0.70, "imperial_soldier", 3, false),
        vis_skirmish("companions_silver_hand_ambush", "faction", &["whiterun", "riverwood", "rorikstead", "falkreath"],
            "Silver Hand hunters ambushed Companion shields near {location}; {npc_a} saw silver-hilted blades flashing while {npc_b} tended the wounded.",
            "Silver Hand ambushed Companions near {location}", 0.75, "whiterun_guard", 2, "bandit", 3),
        vis_actors("thalmor_talos_inquisition", "politics", &["solitude", "dragon_bridge", "falkreath", "markarth", "whiterun"],
            "Thalmor Justiciars swept {location} under the White-Gold Concordat; {npc_a} was questioned at blade-point while {npc_b} hid contraband amulets.",
            "Thalmor Justiciar sweep underway in {location}", 0.80, "thalmor_agent", 3, false),
        vis_skirmish("forsworn_reach_raid", "military", &["markarth", "karthwasten"],
            "Forsworn briarhearts and raiders struck the mines near {location}; {npc_a} sounded the watch-horn as {npc_b} drove pack mules behind stone walls.",
            "Forsworn warband raided outskirts of {location}", 0.85, "bandit", 3, "whiterun_guard", 3),
        invis_pattern("clan_feud_escalation", "politics", &["whiterun", "rorikstead", "riverwood"],
            "Old blood boiled over in {location} as {npc_a} accused {npc_b}'s kin of treasonous collusion, splitting taverns and market stalls down clan lines.",
            "Clan feud divided taverns in {location}", 0.65),
        invis_pattern("cartel_trade_embargo", "faction", &["riften", "markarth", "shors_stone", "karthwasten"],
            "Black-Briar factors and Silver-Blood agents locked horns over {location} trade routes; {npc_a} froze {npc_b}'s shipments at the customs ledger.",
            "Rival trade cartels froze shipments in {location}", 0.70),
        vis_actors("dawnguard_vampire_scare", "faction", &["morthal", "dawnstar", "riften", "falkreath"],
            "Fear of Volkihar infiltrators gripped {location} at dusk; {npc_a} demanded blood-tests at the lantern post while {npc_b} whispered of pale riders in the mist.",
            "Vampire scare triggered dusk watch in {location}", 0.72, "whiterun_guard", 2, false),

        // --- 4. Wilderness, Arcane & Supernatural (8 patterns) ---
        invis_pattern("college_ward_surge", "arcane", &["winterhold", "dawnstar"],
            "An unstable ward surge from the arcane spires above {location} rattled shutters and scorched frost-salt stores; {npc_a} blames reckless conjuration while {npc_b} demands the mages seal the breach.",
            "College ward surge rattled {location}", 0.70),
        vis_actors("barrow_necromancer_ritual", "supernatural", &["falkreath", "whiterun", "morthal", "rorikstead"],
            "Green soul-fire rose over an ancient burial mound outside {location}; {npc_a} spotted black-robed necromancers chanting by the cairns while {npc_b} rallied the watch.",
            "Necromancer ritual sighted outside {location}", 0.78, "necromancer", 2, true),
        vis_skirmish("road_predator_encroachment", "wilderness", &["ivarstead", "winterhold", "dawnstar", "dragon_bridge"],
            "A pack of timber wolves driven down from the ridges by a prowling frost troll cut the supply road to {location}; {npc_a} abandoned an overturned cart while {npc_b} warned travelers.",
            "Wolves and frost troll cut the road to {location}", 0.74, "wolf", 3, "whiterun_guard", 2),
        vis_actors("dwemer_centurion_tremor", "arcane", &["markarth", "karthwasten"],
            "Scalding steam hissed through cracked flagstones near {location} as ancient Dwemer gears ground awake; {npc_a} fled the shafts while {npc_b} heard a heavy stride from the ruins.",
            "Dwemer ruin tremors rattled shafts near {location}", 0.76, "skeleton", 2, true),
        vis_skirmish("spriggan_grove_retaliation", "wilderness", &["riverwood", "falkreath"],
            "Verdant motes and snarling beasts erupted from the timberline above {location} after fellers cut into a sacred grove; {npc_a} dropped their axe while {npc_b} barred the doors.",
            "Forest spirits attacked lumberyard near {location}", 0.72, "wolf", 2, "whiterun_guard", 2),
        invis_pattern("dragon_pass_sighting", "supernatural", &["ivarstead", "whiterun", "shors_stone"],
            "A winged silhouette banked through the clouds over the pass above {location}, rattling stone towers with a distant Thu'um; {npc_a} sounded the watch-horn while {npc_b} sent riders to the Jarl.",
            "Dragon sighted soaring above {location}", 0.88),
        invis_pattern("daedric_nightmare_wave", "supernatural", &["dawnstar", "morthal", "windhelm"],
            "Sleepless terror gripped {location} as waking nightmares of dark spires haunted the longhouses; {npc_a} swore whispers bled from the sea fog while {npc_b} begged priests of Mara to bless the hearths.",
            "Waking nightmares haunted {location}", 0.75),
        vis_actors("marsh_wisp_haunting", "supernatural", &["morthal", "dragon_bridge", "solitude"],
            "Pale blue marsh-lights drifted off the boardwalks into {location} just before frostbitten silence fell; {npc_a} barely dragged {npc_b} back from following a cold lantern into the mire.",
            "Marsh-wisp haunting unsettled {location}", 0.68, "draugr", 2, true),
    ]
}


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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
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
                visibility: EventVisibility::Invisible,
                settlement_affinity: Vec::new(),
                visible_staging: None,
            },
        ],
    }
}
