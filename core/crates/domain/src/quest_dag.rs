//! Witcher-Style 3–4+ Stage Non-Linear DAG Quest Pattern Framework & 2-Phase PASM JIT Quest
//! Authoring Pipeline (M24-4, journal#460, journal#462, journal#463, journal#464).

use crate::contract::{ContractSpec, execute_with_contract};
use crate::error::DomainResult;
use crate::model::{NpcProfile, SceneContext, SubgraphView};
use crate::ports::{DebugCallbackPort, LLMPort, LlmRequest};
use consequence_engine::{
    GameDirective, QuestActivationTrigger, QuestBlueprint, QuestBranchEdge, QuestFailureRule,
    QuestObjectiveRule, QuestOutcomeSpec, QuestStageSpec,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Five reusable Witcher-style non-linear branching DAG quest patterns spanning broad Tamriel
/// themes (empathetic human drama, rural agriculture/herding, Hold politics, ancient/racial lore,
/// and trade/caravan crises — zero necromancer bias, #463, #464).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestDagPatternKind {
    /// Non-combat Witcher-style human drama: meet troubled NPC -> investigate backstory/kin ->
    /// counsel/empathize vs neglect -> meaningful epilogue.
    EmpatheticCrossroads,
    /// Rural/agriculture: farmer's lost goat/sheep/dog -> locate in wild -> activate-to-follow
    /// herding back to farm -> reward.
    LostLivestockHerding,
    /// Civil War / Thalmor / Hold politics: letter -> gather clues/interview witnesses ->
    /// confront & choose side -> political aftermath.
    HoldIntrigueInvestigation,
    /// Dwemer / Dunmer / Orc / Dragon / Vampire / Werewolf lore: mentor briefing -> locate site ->
    /// resolve guardian/moral dilemma -> return & learn vanilla spell/shout.
    DwemerOrRelicExpedition,
    /// Trade/threat: track ambushed caravan -> uncover motive -> negotiate or fight -> recovery.
    CaravanOrBountyCrisis,
}

impl QuestDagPatternKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EmpatheticCrossroads => "empathetic_crossroads",
            Self::LostLivestockHerding => "lost_livestock_herding",
            Self::HoldIntrigueInvestigation => "hold_intrigue_investigation",
            Self::DwemerOrRelicExpedition => "dwemer_or_relic_expedition",
            Self::CaravanOrBountyCrisis => "caravan_or_bounty_crisis",
        }
    }

    pub fn jit_authoring_guidance(&self) -> &'static str {
        match self {
            Self::EmpatheticCrossroads => {
                "PATTERN empathetic_crossroads (NON-COMBAT HUMAN DRAMA): Write a 4-stage branching arc \
                 about a troubled/lonely/estranged resident. Stage 1: Meet & listen. Stage 2: Speak with kin/friend \
                 to learn the hidden truth. Stage 3: Branching moral crossroads (branches: empathetic counsel vs harsh dismissal). \
                 Stage 4: Heartfelt epilogue rewarding Speech XP or Calm/Courage spell. NO forced combat."
            }
            Self::LostLivestockHerding => {
                "PATTERN lost_livestock_herding (RURAL / AGRICULTURE): Write a 3-stage herding arc. \
                 Stage 1: Meet worried farmer. Stage 2: Locate lost goat/dog/sheep (spawn with livestock_goat/stray_dog \
                 + SetFollowPlayer activate_to_follow=true) and herd back via EscortToLocation. \
                 Stage 3: Farmer's gratitude rewarding gold + LightArmor/Archery XP or Kyne's Peace shout."
            }
            Self::HoldIntrigueInvestigation => {
                "PATTERN hold_intrigue_investigation (HOLD / CIVIL WAR POLITICS): Write a 4-stage political arc. \
                 Stage 1: Read summons & meet patron. Stage 2: Interview local witness for clues. \
                 Stage 3: Confront suspect with branching choice (expose publicly vs broker quiet compromise). \
                 Stage 4: Political aftermath rewarding Speech XP or perk point."
            }
            Self::DwemerOrRelicExpedition => {
                "PATTERN dwemer_or_relic_expedition (DWEMER / RACIAL / ANCIENT LORE): Write a 4-stage expedition. \
                 Stage 1: Scholar/Orc/Dunmer mentor briefing. Stage 2: Travel to site & inspect relic. \
                 Stage 3: Moral dilemma branch (preserve knowledge vs destroy/claim). \
                 Stage 4: Return to mentor to learn an existing vanilla Skyrim spell (e.g. candlelight, oakflesh, muffle, firebolt) or shout."
            }
            Self::CaravanOrBountyCrisis => {
                "PATTERN caravan_or_bounty_crisis (TRADE / ROAD CRISIS): Write a 4-stage caravan arc. \
                 Stage 1: Meet distressed merchant/Khajiit factor. Stage 2: Investigate ambush site & uncover motive. \
                 Stage 3: Branching resolution (negotiate safe passage vs defeat raiders). \
                 Stage 4: Trade route restored, rewarding gold + vanilla skill XP."
            }
        }
    }
}

/// Validates that a `QuestBlueprint` is a well-formed non-linear DAG with `>= 3` stages,
/// unique stage IDs, valid branch targets, and zero cycles (M24-4, #464).
pub fn validate_quest_dag(bp: &QuestBlueprint) -> Result<(), String> {
    if bp.quest_id.trim().is_empty() {
        return Err("quest_id must not be empty".into());
    }
    if bp.title.trim().is_empty() {
        return Err("title must not be empty".into());
    }
    if bp.stages.len() < 3 {
        return Err(format!(
            "Witcher-style DAG quest must have at least 3 stages, got {}",
            bp.stages.len()
        ));
    }

    let mut id_to_idx: HashMap<&str, usize> = HashMap::new();
    for (idx, st) in bp.stages.iter().enumerate() {
        let sid = st.stage_id.trim();
        if sid.is_empty() {
            return Err(format!("stage at index {idx} has empty stage_id"));
        }
        if id_to_idx.insert(sid, idx).is_some() {
            return Err(format!("duplicate stage_id '{sid}'"));
        }
    }

    // Build adjacency list from explicit branches + linear fallthrough for non-terminal stages.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); bp.stages.len()];
    let mut total_branches = 0usize;
    for (idx, st) in bp.stages.iter().enumerate() {
        for br in &st.branches {
            total_branches += 1;
            let Some(&target_idx) = id_to_idx.get(br.next_stage_id.trim()) else {
                return Err(format!(
                    "stage '{}' branch '{}' targets unknown stage_id '{}'",
                    st.stage_id, br.choice_label, br.next_stage_id
                ));
            };
            if target_idx == idx {
                return Err(format!("stage '{}' has self-loop branch", st.stage_id));
            }
            adj[idx].push(target_idx);
        }
        if st.branches.is_empty() && !st.is_terminal && idx + 1 < bp.stages.len() {
            adj[idx].push(idx + 1);
        }
    }

    // Cycle detection via 3-color DFS (0 = unvisited, 1 = visiting, 2 = visited).
    let mut color = vec![0u8; bp.stages.len()];
    fn dfs(node: usize, adj: &[Vec<usize>], color: &mut [u8]) -> Result<(), usize> {
        color[node] = 1;
        for &next in &adj[node] {
            if color[next] == 1 {
                return Err(next);
            }
            if color[next] == 0 {
                dfs(next, adj, color)?;
            }
        }
        color[node] = 2;
        Ok(())
    }
    for i in 0..bp.stages.len() {
        if color[i] == 0
            && let Err(cyc) = dfs(i, &adj, &mut color)
        {
            return Err(format!(
                "quest DAG contains a cycle involving stage '{}'",
                bp.stages[cyc].stage_id
            ));
        }
    }

    // Ensure at least one terminal stage exists (last stage or explicitly marked is_terminal).
    let has_terminal = bp.stages.iter().any(|s| s.is_terminal)
        || bp.stages.last().map(|s| s.branches.is_empty()).unwrap_or(false);
    if !has_terminal {
        return Err("quest DAG has no terminal completion stage".into());
    }

    // Validate all referenced branch target IDs are reachable from stage 0.
    let mut reachable = HashSet::new();
    let mut stack = vec![0usize];
    while let Some(u) = stack.pop() {
        if reachable.insert(u) {
            for &v in &adj[u] {
                stack.push(v);
            }
        }
    }
    if total_branches > 0 && reachable.len() < 3 {
        return Err("quest DAG must have at least 3 reachable stages from stage 0".into());
    }

    Ok(())
}

/// Instantiates a ready-to-play 3–4+ stage Witcher-style branching `QuestBlueprint` from one of
/// the 5 pre-defined DAG patterns (works offline, in tests, and as a fallback for LLM authoring).
pub fn instantiate_dag_pattern(
    pattern: QuestDagPatternKind,
    quest_id: &str,
    location_id: &str,
    location_name: &str,
    issuer_name: &str,
    player_name: &str,
    game_time_hours: f64,
) -> QuestBlueprint {
    let letter_id = format!("letter_{quest_id}");
    let recipient = if player_name.trim().is_empty() {
        "Traveler"
    } else {
        player_name.trim()
    };

    match pattern {
        QuestDagPatternKind::EmpatheticCrossroads => QuestBlueprint {
            quest_id: quest_id.into(),
            title: format!("A Quiet Word in {location_name}"),
            summary: format!(
                "{issuer_name} in {location_name} wrote seeking a compassionate ear for a troubled neighbor."
            ),
            issuer_npc_id: None,
            issuer_name: issuer_name.into(),
            location_id: location_id.into(),
            activation: QuestActivationTrigger::OnReadLetter {
                letter_id: letter_id.clone(),
            },
            opening_directives: vec![GameDirective::DeliverContract {
                quest_id: letter_id,
                sender: issuer_name.into(),
                title: format!("A Quiet Favor in {location_name}"),
                body: format!(
                    "{recipient}, a dear friend in {location_name} has lost heart. Please come speak with me — no blade needed, only kindness."
                ),
                target_location_id: location_id.into(),
                reward_currency: 250,

                arc_id: None,

                part_number: 1,
            }],
            stages: vec![
                QuestStageSpec {
                    stage_id: "s1_meet_issuer".into(),
                    summary: format!("Speak with {issuer_name} in {location_name} about their troubled friend."),
                    objective: QuestObjectiveRule::TalkToNpc {
                        npc_id: issuer_name.into(),
                        npc_name: issuer_name.into(),
                        location_id: Some(location_id.into()),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: false,
                },
                QuestStageSpec {
                    stage_id: "s2_uncover_past".into(),
                    summary: format!("Visit {location_name}'s square to understand what weighed on them."),
                    objective: QuestObjectiveRule::VisitLocation {
                        location_id: location_id.into(),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![
                        QuestBranchEdge {
                            choice_label: "Offer empathetic counsel".into(),
                            trigger_keyword: "empathy".into(),
                            next_stage_id: "s3_reconcile".into(),
                        },
                        QuestBranchEdge {
                            choice_label: "Urge stern self-reliance".into(),
                            trigger_keyword: "stern".into(),
                            next_stage_id: "s3_resolve_stern".into(),
                        },
                    ],
                    is_terminal: false,
                },
                QuestStageSpec {
                    stage_id: "s3_reconcile".into(),
                    summary: format!("Help reconcile the estranged kin with {issuer_name} in {location_name}."),
                    objective: QuestObjectiveRule::TalkToNpc {
                        npc_id: issuer_name.into(),
                        npc_name: issuer_name.into(),
                        location_id: Some(location_id.into()),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: true,
                },
                QuestStageSpec {
                    stage_id: "s3_resolve_stern".into(),
                    summary: format!("Report your blunt advice back to {issuer_name} in {location_name}."),
                    objective: QuestObjectiveRule::TalkToNpc {
                        npc_id: issuer_name.into(),
                        npc_name: issuer_name.into(),
                        location_id: Some(location_id.into()),
                    },
                    on_enter_spawns: vec![],
                    branches: vec![],
                    is_terminal: true,
                },
            ],
            failure_rules: vec![QuestFailureRule::TimeExpired {
                deadline_hours: game_time_hours + 72.0,
            }],
            on_success: QuestOutcomeSpec {
                reward_currency: 250,
                reward_item_tag: None,
                reputation_delta: 15.0,
                aftermath_summary: format!(
                    "Word of {recipient}'s kindness in {location_name} warmed local hearts."
                ),
                reward_directives: vec![
                    GameDirective::GrantSpell {
                        spell_key: "calm".into(),
                        reason: "Learned soothing words of peace".into(),
                    },
                    GameDirective::GrantSkillXp {
                        skill_name: "Speech".into(),
                        xp_amount: 120.0,
                        reason: "Empathetic diplomacy".into(),
                    },
                ],
            },
            on_failure: QuestOutcomeSpec {
                reward_currency: 0,
                reward_item_tag: None,
                reputation_delta: -5.0,
                aftermath_summary: format!(
                    "Left unanswered, the quiet sorrow in {location_name} lingered on."
                ),
                reward_directives: vec![],
            },
            source_quest_id: None,
        },
        QuestDagPatternKind::LostLivestockHerding => {
            let goat_tag = format!("goat_{quest_id}");
            QuestBlueprint {
                quest_id: quest_id.into(),
                title: format!("Stray Flock of {location_name}"),
                summary: format!(
                    "{issuer_name}'s prized goat wandered off outside {location_name}. Find it and lead it home."
                ),
                issuer_npc_id: None,
                issuer_name: issuer_name.into(),
                location_id: location_id.into(),
                activation: QuestActivationTrigger::OnReadLetter {
                    letter_id: letter_id.clone(),
                },
                opening_directives: vec![GameDirective::DeliverContract {
                    quest_id: letter_id,
                    sender: issuer_name.into(),
                    title: format!("Lost Goat Near {location_name}"),
                    body: format!(
                        "{recipient}, my best goat bolted past the {location_name} pastures! Click to lead her back home — 300 septims and my thanks."
                    ),
                    target_location_id: location_id.into(),
                    reward_currency: 300,

                    arc_id: None,

                    part_number: 1,
                }],
                stages: vec![
                    QuestStageSpec {
                        stage_id: "s1_track_pasture".into(),
                        summary: format!("Head outside {location_name} to locate the stray goat."),
                        objective: QuestObjectiveRule::VisitLocation {
                            location_id: location_id.into(),
                        },
                        on_enter_spawns: vec![
                            GameDirective::SpawnActors {
                                encounter_id: goat_tag.clone(),
                                archetype_id: "livestock_goat".into(),
                                count: 1,
                                custom_name: Some(format!("{issuer_name}'s Lost Goat")),
                                location_id: location_id.into(),
                                hostile_to_player: false,
                                faction_tag: Some("livestock".into()),
                            },
                            GameDirective::SetFollowPlayer {
                                actor_tag: goat_tag.clone(),
                                actor_name: format!("{issuer_name}'s Lost Goat"),
                                enable: true,
                                destination_location_id: Some(location_id.into()),
                                activate_to_follow: true,
                            },
                        ],
                        branches: vec![],
                        is_terminal: false,
                    },
                    QuestStageSpec {
                        stage_id: "s2_herd_home".into(),
                        summary: format!("Activate the stray goat and guide it safely back to {location_name}."),
                        objective: QuestObjectiveRule::EscortToLocation {
                            actor_tag: goat_tag,
                            actor_name: format!("{issuer_name}'s Lost Goat"),
                            destination_location_id: location_id.into(),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![],
                        is_terminal: false,
                    },
                    QuestStageSpec {
                        stage_id: "s3_return_farmer".into(),
                        summary: format!("Speak with {issuer_name} in {location_name} to claim your reward."),
                        objective: QuestObjectiveRule::TalkToNpc {
                            npc_id: issuer_name.into(),
                            npc_name: issuer_name.into(),
                            location_id: Some(location_id.into()),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![],
                        is_terminal: true,
                    },
                ],
                failure_rules: vec![QuestFailureRule::TimeExpired {
                    deadline_hours: game_time_hours + 48.0,
                }],
                on_success: QuestOutcomeSpec {
                    reward_currency: 300,
                    reward_item_tag: None,
                    reputation_delta: 12.0,
                    aftermath_summary: format!(
                        "{issuer_name}'s pasture in {location_name} is whole again thanks to {recipient}."
                    ),
                    reward_directives: vec![
                        GameDirective::GrantSkillXp {
                            skill_name: "LightArmor".into(),
                            xp_amount: 100.0,
                            reason: "Swift rural herding".into(),
                        },
                        GameDirective::GrantShout {
                            shout_key: "kyne_peace".into(),
                            unlock_words: 1,
                            reason: "Kinship with Skyrim's beasts".into(),
                        },
                    ],
                },
                on_failure: QuestOutcomeSpec {
                    reward_currency: 0,
                    reward_item_tag: None,
                    reputation_delta: -4.0,
                    aftermath_summary: format!("The stray goat vanished into the hills outside {location_name}."),
                    reward_directives: vec![],
                },
                source_quest_id: None,
            }
        }
        QuestDagPatternKind::HoldIntrigueInvestigation
        | QuestDagPatternKind::DwemerOrRelicExpedition
        | QuestDagPatternKind::CaravanOrBountyCrisis => {
            let (title, body, spell_key, skill_name) = match pattern {
                QuestDagPatternKind::HoldIntrigueInvestigation => (
                    format!("Whispers of {location_name}"),
                    format!(
                        "{recipient}, rival factions are maneuvering behind {location_name}'s court. Meet me quietly to weigh the evidence."
                    ),
                    "clairvoyance",
                    "Speech",
                ),
                QuestDagPatternKind::DwemerOrRelicExpedition => (
                    format!("Echoes Below {location_name}"),
                    format!(
                        "{recipient}, ancient Dwemer resonance stirred near {location_name}. Help me inspect the site and I will teach you an arcane art."
                    ),
                    "oakflesh",
                    "Alteration",
                ),
                _ => (
                    format!("Broken Road to {location_name}"),
                    format!(
                        "{recipient}, raiders halted a trade caravan near {location_name}. Uncover their motive — negotiate or drive them off."
                    ),
                    "courage",
                    "OneHanded",
                ),
            };
            QuestBlueprint {
                quest_id: quest_id.into(),
                title: title.clone(),
                summary: format!("{issuer_name} requested {recipient}'s aid in {location_name}."),
                issuer_npc_id: None,
                issuer_name: issuer_name.into(),
                location_id: location_id.into(),
                activation: QuestActivationTrigger::OnReadLetter {
                    letter_id: letter_id.clone(),
                },
                opening_directives: vec![GameDirective::DeliverContract {
                    quest_id: letter_id,
                    sender: issuer_name.into(),
                    title,
                    body,
                    target_location_id: location_id.into(),
                    reward_currency: 450,

                    arc_id: None,

                    part_number: 1,
                }],
                stages: vec![
                    QuestStageSpec {
                        stage_id: "s1_briefing".into(),
                        summary: format!("Meet {issuer_name} in {location_name} for the full story."),
                        objective: QuestObjectiveRule::TalkToNpc {
                            npc_id: issuer_name.into(),
                            npc_name: issuer_name.into(),
                            location_id: Some(location_id.into()),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![],
                        is_terminal: false,
                    },
                    QuestStageSpec {
                        stage_id: "s2_investigate".into(),
                        summary: format!("Investigate the site around {location_name} and decide how to resolve it."),
                        objective: QuestObjectiveRule::VisitLocation {
                            location_id: location_id.into(),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![
                            QuestBranchEdge {
                                choice_label: "Negotiate peaceful resolution".into(),
                                trigger_keyword: "negotiate".into(),
                                next_stage_id: "s3_peaceful_epilogue".into(),
                            },
                            QuestBranchEdge {
                                choice_label: "Enforce decisive justice".into(),
                                trigger_keyword: "confront".into(),
                                next_stage_id: "s3_decisive_epilogue".into(),
                            },
                        ],
                        is_terminal: false,
                    },
                    QuestStageSpec {
                        stage_id: "s3_peaceful_epilogue".into(),
                        summary: format!("Share the peaceful settlement with {issuer_name} in {location_name}."),
                        objective: QuestObjectiveRule::TalkToNpc {
                            npc_id: issuer_name.into(),
                            npc_name: issuer_name.into(),
                            location_id: Some(location_id.into()),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![],
                        is_terminal: true,
                    },
                    QuestStageSpec {
                        stage_id: "s3_decisive_epilogue".into(),
                        summary: format!("Report the decisive outcome to {issuer_name} in {location_name}."),
                        objective: QuestObjectiveRule::TalkToNpc {
                            npc_id: issuer_name.into(),
                            npc_name: issuer_name.into(),
                            location_id: Some(location_id.into()),
                        },
                        on_enter_spawns: vec![],
                        branches: vec![],
                        is_terminal: true,
                    },
                ],
                failure_rules: vec![QuestFailureRule::TimeExpired {
                    deadline_hours: game_time_hours + 96.0,
                }],
                on_success: QuestOutcomeSpec {
                    reward_currency: 450,
                    reward_item_tag: None,
                    reputation_delta: 18.0,
                    aftermath_summary: format!(
                        "{recipient} resolved the crisis in {location_name}, reshaping local fortunes."
                    ),
                    reward_directives: vec![
                        GameDirective::GrantSpell {
                            spell_key: spell_key.into(),
                            reason: format!("Rewarded by {issuer_name}"),
                        },
                        GameDirective::GrantSkillXp {
                            skill_name: skill_name.into(),
                            xp_amount: 150.0,
                            reason: "Mastery earned on quest".into(),
                        },
                    ],
                },
                on_failure: QuestOutcomeSpec {
                    reward_currency: 0,
                    reward_item_tag: None,
                    reputation_delta: -10.0,
                    aftermath_summary: format!(
                        "The crisis in {location_name} went unanswered and deepened local distrust."
                    ),
                    reward_directives: vec![],
                },
                source_quest_id: None,
            }
        }
    }
}

/// Phase 1 of PASM JIT Quest Authoring: lean triage deciding whether to author a quest and which
/// Witcher-style DAG pattern fits best (#464, #465).
#[derive(Debug, Clone, Deserialize)]
pub struct QuestTriageContract {
    pub should_author_quest: bool,
    pub pattern: QuestDagPatternKind,
    pub theme: String,
    pub rationale: String,
}

impl ContractSpec for QuestTriageContract {
    fn contract_name() -> &'static str {
        "pasm_quest_triage"
    }

    fn schema_description() -> &'static str {
        r#"{"should_author_quest":true,"pattern":"empathetic_crossroads|lost_livestock_herding|hold_intrigue_investigation|dwemer_or_relic_expedition|caravan_or_bounty_crisis","theme":"<short Tamriel theme>","rationale":"<1 sentence>"}"#
    }

    fn json_example() -> &'static str {
        r#"{"should_author_quest":true,"pattern":"lost_livestock_herding","theme":"rural agriculture","rationale":"Wolves scattered a farmer's flock outside Whiterun, fitting a herding quest."}"#
    }

    fn validate(&self) -> Result<(), String> {
        if self.theme.trim().is_empty() {
            return Err("theme must not be empty".into());
        }
        Ok(())
    }
}

/// Phase 2 of PASM JIT Quest Authoring: typed `QuestBlueprint` validated by `validate_quest_dag`!
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct QuestBlueprintContract(pub QuestBlueprint);

impl ContractSpec for QuestBlueprintContract {
    fn contract_name() -> &'static str {
        "pasm_quest_dag_blueprint"
    }

    fn schema_description() -> &'static str {
        r#"QuestBlueprint JSON with >=3 stages, branching QuestBranchEdge(s), OnReadLetter activation, opening_directives DeliverContract, failure_rules, and on_success with optional vanilla GrantSpell/GrantShout/GrantSkillXp/GrantPerkPoints reward_directives."#
    }

    fn json_example() -> &'static str {
        r#"{"quest_id":"q_example","title":"A Quiet Word in Whiterun","summary":"Help a troubled local.","issuer_name":"Ysolda","location_id":"whiterun","activation":{"trigger":"on_read_letter","letter_id":"letter_q_example"},"opening_directives":[],"stages":[{"stage_id":"s1","summary":"Meet Ysolda","objective":{"rule":"talk_to_npc","npc_id":"Ysolda","npc_name":"Ysolda"},"on_enter_spawns":[],"branches":[],"is_terminal":false},{"stage_id":"s2","summary":"Investigate","objective":{"rule":"visit_location","location_id":"whiterun"},"on_enter_spawns":[],"branches":[{"choice_label":"Empathize","trigger_keyword":"empathy","next_stage_id":"s3"}],"is_terminal":false},{"stage_id":"s3","summary":"Return","objective":{"rule":"talk_to_npc","npc_id":"Ysolda","npc_name":"Ysolda"},"on_enter_spawns":[],"branches":[],"is_terminal":true}],"failure_rules":[],"on_success":{"reward_currency":200,"reputation_delta":10.0,"aftermath_summary":"Peace restored.","reward_directives":[]},"on_failure":{"reward_currency":0,"reputation_delta":-5.0,"aftermath_summary":"Unresolved.","reward_directives":[]}}"#
    }

    fn validate(&self) -> Result<(), String> {
        validate_quest_dag(&self.0)
    }
}

/// 2-Phase PASM JIT Quest Authoring Pipeline (Anti-"God Prompt", #464, #465).
pub async fn run_pasm_quest_authoring(
    llm: &dyn LLMPort,
    event_summary: &str,
    location_id: &str,
    location_name: &str,
    issuer_name: &str,
    player_name: &str,
    game_time_hours: f64,
    debug_cb: Option<&dyn DebugCallbackPort>,
) -> DomainResult<Option<(QuestDagPatternKind, QuestBlueprint)>> {
    let npc_stub = NpcProfile {
        id: "quest_architect".into(),
        name: "PASM Quest Architect".into(),
        race: "System".into(),
        gender: "Unknown".into(),
        current_location: location_id.into(),
        factions: vec![],
        traits: vec![],
        base_lore: String::new(),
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
    };
    let base_scene = SceneContext {
        location_id: location_id.into(),
        game_time_hours,
        weather: Some("Clear".into()),
        player_activity: None,
        npc_activity: None,
        nearby_npcs: vec![],
        nearby_items: vec![],
    };

    // Phase 1: Lean Triage (NO giant quest schema stuffed into system prompt!).
    let triage_req = LlmRequest {
        npc: npc_stub.clone(),
        knowledge: SubgraphView {
            commit_id: String::new(),
            viewed_as_npc: None,
            npc_profile: None,
            nodes: vec![],
            edges: vec![],
            grants: vec![],
            reputation: None,
        },
        scene: base_scene.clone(),
        user_message: format!(
            "Location: {location_name} ({location_id})\nIssuer: {issuer_name}\nEvent: {event_summary}\nChoose whether to author a quest and which DAG pattern fits best."
        ),
        system_directives: "You are the Phase-1 Quest Triage agent. Choose the best non-repetitive Skyrim DAG quest pattern.".into(),
        available_tools: vec![],
        vision_context: None,
        history_messages: vec![],
        turn_messages: vec![],
        state_augmentation: "[PASM PHASE: QUEST_TRIAGE] Pick a diverse Tamriel theme (avoid necromancer repetition).".into(),
        rendered_system_prompt: Some("You are the Phase-1 Quest Triage agent.".into()),
        conversation_id: None,
    };

    let triage = execute_with_contract::<QuestTriageContract>(llm, triage_req, 2, debug_cb).await?;
    if !triage.value.should_author_quest {
        return Ok(None);
    }
    let pattern = triage.value.pattern;
    if let Some(cb) = debug_cb {
        cb.emit(
            "quest_dag:pattern_selected",
            serde_json::json!({
                "pattern": pattern.as_str(),
                "theme": triage.value.theme,
                "location_id": location_id,
                "rationale": triage.value.rationale,
            }),
        )
        .await;
    }

    // Phase 2: PASM JIT Quest Authoring (injects ONLY the chosen pattern's schema & rules!).
    let authoring_req = LlmRequest {
        npc: npc_stub,
        knowledge: SubgraphView {
            commit_id: String::new(),
            viewed_as_npc: None,
            npc_profile: None,
            nodes: vec![],
            edges: vec![],
            grants: vec![],
            reputation: None,
        },
        scene: base_scene,
        user_message: format!(
            "Author a complete 3-4+ stage branching QuestBlueprint for player '{player_name}' in {location_name} ({location_id}) issued by {issuer_name} about: {event_summary}"
        ),
        system_directives: "You are the Phase-2 PASM Quest Authoring agent.".into(),
        available_tools: vec![],
        vision_context: None,
        history_messages: vec![],
        turn_messages: vec![],
        state_augmentation: format!(
            "[PASM PHASE: QUEST_AUTHORING | pattern={}]\n{}\nValid vanilla spell_keys: flames, healing, calm, courage, candlelight, oakflesh, muffle, clairvoyance, firebolt, ice_spike, lightning_bolt, fast_healing. NO custom spells.",
            pattern.as_str(),
            pattern.jit_authoring_guidance()
        ),
        rendered_system_prompt: Some("You are the Phase-2 PASM Quest Authoring agent.".into()),
        conversation_id: None,
    };

    match execute_with_contract::<QuestBlueprintContract>(llm, authoring_req, 2, debug_cb).await {
        Ok(authored) => Ok(Some((pattern, authored.value.0))),
        Err(_) => {
            // Deterministic pattern fallback guarantees valid >=3-stage DAG even if LLM retries exhaust.
            let qid = format!("q_dag_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            Ok(Some((
                pattern,
                instantiate_dag_pattern(
                    pattern,
                    &qid,
                    location_id,
                    location_name,
                    issuer_name,
                    player_name,
                    game_time_hours,
                ),
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{LlmResponse, NoopDebugCallback};
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[test]
    fn m24_4_all_five_dag_patterns_pass_validation_and_reject_cycles_and_short_quests() {
        let patterns = [
            QuestDagPatternKind::EmpatheticCrossroads,
            QuestDagPatternKind::LostLivestockHerding,
            QuestDagPatternKind::HoldIntrigueInvestigation,
            QuestDagPatternKind::DwemerOrRelicExpedition,
            QuestDagPatternKind::CaravanOrBountyCrisis,
        ];
        for p in patterns {
            let bp = instantiate_dag_pattern(
                p,
                &format!("q_{}", p.as_str()),
                "whiterun",
                "Whiterun",
                "Ysolda",
                "Loki",
                12.0,
            );
            validate_quest_dag(&bp).unwrap_or_else(|e| panic!("pattern {:?} invalid: {e}", p));
            assert!(bp.stages.len() >= 3);
        }

        // Reject < 3 stages
        let mut short = instantiate_dag_pattern(
            QuestDagPatternKind::EmpatheticCrossroads,
            "q_short",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            12.0,
        );
        short.stages.truncate(2);
        assert!(validate_quest_dag(&short).is_err());

        // Reject cycle
        let mut cyclic = instantiate_dag_pattern(
            QuestDagPatternKind::EmpatheticCrossroads,
            "q_cyc",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            12.0,
        );
        cyclic.stages[2].branches.push(QuestBranchEdge {
            choice_label: "Loop back".into(),
            trigger_keyword: "loop".into(),
            next_stage_id: "s1_meet_issuer".into(),
        });
        assert!(validate_quest_dag(&cyclic).unwrap_err().contains("cycle"));
    }

    #[tokio::test]
    async fn m24_4_pasm_two_phase_quest_authoring_repairs_broken_dag_json() {
        struct ScriptedQuestLlm {
            replies: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl LLMPort for ScriptedQuestLlm {
            async fn generate(&self, _req: LlmRequest) -> DomainResult<LlmResponse> {
                let r = self.replies.lock().unwrap().pop().unwrap();
                Ok(LlmResponse {
                    reply_text: r,
                    tool_calls: vec![],
                    relationship_delta: None,
                    new_trait: None,
                    usage: None,
                })
            }
        }
        let valid_bp = instantiate_dag_pattern(
            QuestDagPatternKind::EmpatheticCrossroads,
            "q_pasm_emp",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            14.0,
        );
        let valid_json = serde_json::to_string(&valid_bp).unwrap();
        let llm = ScriptedQuestLlm {
            replies: Mutex::new(vec![
                valid_json,
                "{bad json".into(),
                r#"{"should_author_quest":true,"pattern":"empathetic_crossroads","theme":"human drama","rationale":"Fits quiet Whiterun drama."}"#.into(),
            ]),
        };
        let cb = NoopDebugCallback;
        let (pattern, bp) = run_pasm_quest_authoring(
            &llm,
            "A local resident seems heartbroken by the market.",
            "whiterun",
            "Whiterun",
            "Ysolda",
            "Loki",
            14.0,
            Some(&cb),
        )
        .await
        .unwrap()
        .expect("authored quest");
        assert_eq!(pattern, QuestDagPatternKind::EmpatheticCrossroads);
        assert_eq!(bp.quest_id, "q_pasm_emp");
        assert!(bp.stages.len() >= 3);
    }
}
