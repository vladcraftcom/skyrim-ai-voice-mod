//! Tamriel-Wide Macro Geopolitics Simulation Engine (M27-1, journal#512, journal#520).
//!
//! Simulates off-stage (`Visibility::Invisible`) inter-province events across all 9 Tamriel
//! provinces (Skyrim, Morrowind, Cyrodiil, High Rock, Hammerfell, Summerset Isles, Valenwood,
//! Elsweyr, Black Marsh). Commits province-level events to the Knowledge Graph and seeds
//! `[RUMOR]` ACL grants ONLY at Skyrim's border holds & ports (`windhelm`, `riften`, `solitude`,
//! `dawnstar`, `falkreath`, `markarth`), letting merchants, sailors, and guards carry news
//! inland organically via the rumor network (strict `INV-1` zero-hivemind).

use domain::error::DomainResult;
use domain::model::{
    AclGrant, AclScope, CommitId, EpistemicProvenance, GraphDelta, GraphNode, NodeKind,
    PerceptionChannel, PropagationRadius, WorldEvent,
};
use domain::ports::KnowledgeGraphPort;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// All 9 Tamriel provinces tracked by the macro geopolitical layer.
pub const TAMRIEL_PROVINCES: &[&str] = &[
    "skyrim",
    "morrowind",
    "cyrodiil",
    "high_rock",
    "hammerfell",
    "summerset_isles",
    "valenwood",
    "elsweyr",
    "black_marsh",
];

/// Persistent bilateral state between two Tamriel provinces (`-100..=100` for trade/diplomacy, `0..=100` for tension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvinceRelationState {
    pub province_a: String,
    pub province_b: String,
    pub trade: i32,
    pub diplomacy: i32,
    pub tension: i32,
}

impl ProvinceRelationState {
    pub fn pair_key(a: &str, b: &str) -> (String, String) {
        if a <= b {
            (a.to_string(), b.to_string())
        } else {
            (b.to_string(), a.to_string())
        }
    }

    pub fn baseline(a: &str, b: &str) -> Self {
        let (pa, pb) = Self::pair_key(a, b);
        Self {
            province_a: pa,
            province_b: pb,
            trade: 20,
            diplomacy: 10,
            tension: 30,
        }
    }
}

/// Reusable invisible Tamriel geopolitical shadow arc pattern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroGeopoliticalPattern {
    pub event_kind: String,
    pub province_a: String,
    pub province_b: String,
    pub entry_holds: Vec<String>,
    pub macro_actors: Vec<String>,
    pub summary_template: String,
    pub trade_delta: i32,
    pub diplomacy_delta: i32,
    pub tension_delta: i32,
}

/// Output of a single `TamrielGeopoliticsEngine::step` tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MacroGeopoliticalOutput {
    pub event: WorldEvent,
    pub province_a: String,
    pub province_b: String,
    pub entry_holds: Vec<String>,
    pub macro_actors: Vec<String>,
    pub relation_after: ProvinceRelationState,
    pub deltas: Vec<GraphDelta>,
}

/// Default catalog of 10 Tamriel-wide geopolitical shadow arcs (M27-1, `docs/plans/m27_living_skyrim_scenarios.md`).
pub fn default_tamriel_geopolitics_catalog() -> Vec<MacroGeopoliticalPattern> {
    vec![
        MacroGeopoliticalPattern {
            event_kind: "ebony_ash_yam_trade_scandal".into(),
            province_a: "morrowind".into(),
            province_b: "skyrim".into(),
            entry_holds: vec!["windhelm".into(), "riften".into()],
            macro_actors: vec!["Great House Redoran".into(), "East Empire Company".into()],
            summary_template: "Word arrives through {entry_hold} that Great House Redoran seized caravans bound from Morrowind to Skyrim, accusing East Empire Company factors of smuggling untaxed raw ebony beneath ash-yam crates.".into(),
            trade_delta: -18,
            diplomacy_delta: -10,
            tension_delta: 16,
        },
        MacroGeopoliticalPattern {
            event_kind: "imperial_dunmer_diplomatic_rift".into(),
            province_a: "cyrodiil".into(),
            province_b: "morrowind".into(),
            entry_holds: vec!["riften".into(), "windhelm".into()],
            macro_actors: vec!["Imperial Elder Council".into(), "Grand Council of Blacklight".into()],
            summary_template: "Couriers passing {entry_hold} report a sharp rupture between the Imperial Elder Council and the Grand Council of Blacklight after Cyrodiil revoked reconstruction stipends owed to Morrowind.".into(),
            trade_delta: -8,
            diplomacy_delta: -22,
            tension_delta: 18,
        },
        MacroGeopoliticalPattern {
            event_kind: "daggerfall_border_raid".into(),
            province_a: "high_rock".into(),
            province_b: "hammerfell".into(),
            entry_holds: vec!["markarth".into(), "solitude".into()],
            macro_actors: vec!["King of Daggerfall".into(), "Forebear Council of Sentinel".into()],
            summary_template: "Western merchants reaching {entry_hold} whisper that Breton lances under the King of Daggerfall crossed the Iliac frontier in a midnight raid against Hammerfell supply depots.".into(),
            trade_delta: -14,
            diplomacy_delta: -16,
            tension_delta: 24,
        },
        MacroGeopoliticalPattern {
            event_kind: "high_rock_skyrim_tariff_treaty".into(),
            province_a: "high_rock".into(),
            province_b: "skyrim".into(),
            entry_holds: vec!["solitude".into(), "dawnstar".into()],
            macro_actors: vec!["King of Wayrest".into(), "Solitude Merchant Admiralty".into()],
            summary_template: "Captains docking at {entry_hold} bring word of a closed-door maritime pact between Wayrest and the Solitude Merchant Admiralty slashing Sea of Ghosts tariffs on northern timber and wool.".into(),
            trade_delta: 20,
            diplomacy_delta: 14,
            tension_delta: -8,
        },
        MacroGeopoliticalPattern {
            event_kind: "hammerfell_corsair_blockade".into(),
            province_a: "hammerfell".into(),
            province_b: "summerset_isles".into(),
            entry_holds: vec!["solitude".into(), "dawnstar".into(), "markarth".into()],
            macro_actors: vec!["Redguard Corsair League".into(), "Aldmeri Navy Command".into()],
            summary_template: "Sailors ashore in {entry_hold} warn that Hammerfell privateers have strung a blockade across the Abecean lanes, choking Aldmeri galleons and driving coastal freight prices skyward.".into(),
            trade_delta: -24,
            diplomacy_delta: -14,
            tension_delta: 22,
        },
        MacroGeopoliticalPattern {
            event_kind: "white_gold_concordat_edict".into(),
            province_a: "summerset_isles".into(),
            province_b: "cyrodiil".into(),
            entry_holds: vec!["solitude".into(), "falkreath".into(), "markarth".into()],
            macro_actors: vec!["Thalmor Justiciar Command".into(), "Imperial Elder Council".into()],
            summary_template: "Sealed dispatches carried past {entry_hold} reveal a sweeping Concordat decree pushed by Thalmor Justiciar Command onto the Elder Council, mandating shrine audits across Imperial garrisons.".into(),
            trade_delta: -6,
            diplomacy_delta: -18,
            tension_delta: 25,
        },
        MacroGeopoliticalPattern {
            event_kind: "black_marsh_border_skirmish".into(),
            province_a: "black_marsh".into(),
            province_b: "morrowind".into(),
            entry_holds: vec!["riften".into(), "windhelm".into()],
            macro_actors: vec!["An-Xileel Council".into(), "Great House Redoran".into()],
            summary_template: "Refugees trudging through {entry_hold} tell of fresh clashes on the southern frontier where An-Xileel marsh-warriors ambushed Redoran garrisons guarding reclaimed border plantations.".into(),
            trade_delta: -15,
            diplomacy_delta: -20,
            tension_delta: 26,
        },
        MacroGeopoliticalPattern {
            event_kind: "valenwood_green_pact_embargo".into(),
            province_a: "valenwood".into(),
            province_b: "cyrodiil".into(),
            entry_holds: vec!["falkreath".into(), "solitude".into()],
            macro_actors: vec!["Camoran Throne of Elden Root".into(), "Colovian Estates Syndicate".into()],
            summary_template: "Alchemists in {entry_hold} lament a sudden herb shortage after the Camoran Throne invoked Green Pact sanctions, barring Colovian factors from Valenwood's canopy.".into(),
            trade_delta: -20,
            diplomacy_delta: -12,
            tension_delta: 14,
        },
        MacroGeopoliticalPattern {
            event_kind: "elsweyr_moon_sugar_caravan_purge".into(),
            province_a: "elsweyr".into(),
            province_b: "cyrodiil".into(),
            entry_holds: vec!["falkreath".into(), "riften".into()],
            macro_actors: vec!["Mane's Regency of Anequina".into(), "Imperial Legion Customs".into()],
            summary_template: "Khajiit drovers arriving outside {entry_hold} report that Elsweyr's Regency and Imperial customs clashed at border crossings after an anti-skooma sweep netted legitimate spice caravans.".into(),
            trade_delta: -16,
            diplomacy_delta: -14,
            tension_delta: 17,
        },
        MacroGeopoliticalPattern {
            event_kind: "colovian_imperial_war_levy".into(),
            province_a: "cyrodiil".into(),
            province_b: "skyrim".into(),
            entry_holds: vec!["falkreath".into(), "markarth".into()],
            macro_actors: vec!["Imperial Elder Council".into(), "Imperial Legion Quartermastery".into()],
            summary_template: "Quartermasters riding north into {entry_hold} carry requisition seals from the Imperial Elder Council, demanding grain tithes and silver bullion to shore up Cyrodiil's southern borders.".into(),
            trade_delta: -12,
            diplomacy_delta: -8,
            tension_delta: 19,
        },
    ]
}

/// Stateful Tamriel macro geopolitics simulation engine.
#[derive(Debug, Clone)]
pub struct TamrielGeopoliticsEngine {
    catalog: Vec<MacroGeopoliticalPattern>,
    relations: HashMap<(String, String), ProvinceRelationState>,
    cursor: usize,
    ticks_emitted: u64,
}

impl TamrielGeopoliticsEngine {
    pub fn new(seed: u64) -> Self {
        let catalog = default_tamriel_geopolitics_catalog();
        let cursor = if catalog.is_empty() {
            0
        } else {
            (seed as usize) % catalog.len()
        };
        Self {
            catalog,
            relations: HashMap::new(),
            cursor,
            ticks_emitted: 0,
        }
    }

    pub fn relation(&self, province_a: &str, province_b: &str) -> ProvinceRelationState {
        let key = ProvinceRelationState::pair_key(province_a, province_b);
        self.relations
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ProvinceRelationState::baseline(&key.0, &key.1))
    }

    pub fn all_relations(&self) -> Vec<ProvinceRelationState> {
        let mut out: Vec<_> = self.relations.values().cloned().collect();
        out.sort_by(|a, b| (&a.province_a, &a.province_b).cmp(&(&b.province_a, &b.province_b)));
        out
    }

    /// Advances Tamriel macro geopolitics by one off-stage shadow event, mutates inter-province
    /// `(trade, diplomacy, tension)`, and produces KG deltas with `[RUMOR]` grants scoped ONLY
    /// to Skyrim's border entry holds.
    pub fn step(&mut self, game_time_hours: f64) -> Option<MacroGeopoliticalOutput> {
        if self.catalog.is_empty() {
            return None;
        }
        let pat = self.catalog[self.cursor % self.catalog.len()].clone();
        self.cursor = (self.cursor + 1) % self.catalog.len();
        self.ticks_emitted += 1;

        let key = ProvinceRelationState::pair_key(&pat.province_a, &pat.province_b);
        let rel = self
            .relations
            .entry(key.clone())
            .or_insert_with(|| ProvinceRelationState::baseline(&key.0, &key.1));
        rel.trade = (rel.trade + pat.trade_delta).clamp(-100, 100);
        rel.diplomacy = (rel.diplomacy + pat.diplomacy_delta).clamp(-100, 100);
        rel.tension = (rel.tension + pat.tension_delta).clamp(0, 100);
        let relation_after = rel.clone();

        let primary_hold = pat
            .entry_holds
            .first()
            .cloned()
            .unwrap_or_else(|| "solitude".into());
        let summary = pat.summary_template.replace("{entry_hold}", &primary_hold);
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let event_id = format!("geo_{}_{}", pat.event_kind, short_id);

        let event = WorldEvent {
            id: event_id.clone(),
            event_kind: pat.event_kind.clone(),
            actor_id: pat
                .macro_actors
                .first()
                .cloned()
                .unwrap_or_else(|| "tamriel_macro".into()),
            location_id: primary_hold.clone(),
            game_time: game_time_hours,
            summary,
            significance: 0.78,
            perception_radius_meters: 0.0,
            perception_channel: PerceptionChannel::Hearing,
            propagation_radius: PropagationRadius::MaxHops(2),
            reputation_delta: 0.0,
            witnesses: vec![format!("border_rumor_{primary_hold}")],
            involved_factions: pat.macro_actors.clone(),
        };

        let mut deltas = vec![
            GraphDelta::UpsertNode(GraphNode {
                id: event_id.clone(),
                kind: NodeKind::Event,
                label: format!("Tamriel: {} ({} <-> {})", pat.event_kind, pat.province_a, pat.province_b),
                summary: event.summary.clone(),
                game_time: game_time_hours,
                metadata: HashMap::from([
                    ("province_a".into(), serde_json::json!(pat.province_a)),
                    ("province_b".into(), serde_json::json!(pat.province_b)),
                    ("visibility".into(), serde_json::json!("invisible")),
                ]),
            }),
            GraphDelta::RecordWorldEvent(event.clone()),
        ];
        for hold in &pat.entry_holds {
            deltas.push(GraphDelta::GrantAcl(AclGrant {
                node_id: event_id.clone(),
                scope: AclScope::Location(hold.clone()),
                certainty: 0.85,
                known_since_game_time: game_time_hours,
                distortion_note: Some(format!(
                    "Word from {} & {} border trade",
                    pat.province_a, pat.province_b
                )),
                provenance: Some(EpistemicProvenance::RumorViaRoad {
                    origin_location: pat.province_a.clone(),
                    hops: 1,
                    from_location: None,
                }),
            }));
        }

        Some(MacroGeopoliticalOutput {
            event,
            province_a: pat.province_a,
            province_b: pat.province_b,
            entry_holds: pat.entry_holds,
            macro_actors: pat.macro_actors,
            relation_after,
            deltas,
        })
    }
}

/// Commits a `MacroGeopoliticalOutput` into any `KnowledgeGraphPort`.
pub async fn commit_geopolitical_output(
    kg: &dyn KnowledgeGraphPort,
    parent: &CommitId,
    output: &MacroGeopoliticalOutput,
) -> DomainResult<CommitId> {
    let summary = format!(
        "TamrielGeopolitics: {} ({} <-> {})",
        output.event.event_kind, output.province_a, output.province_b
    );
    kg.append_commit(
        parent,
        output.event.game_time,
        summary,
        None,
        output.deltas.clone(),
    )
    .await
}
