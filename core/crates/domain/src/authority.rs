use crate::model::{EntityId, NpcProfile};
use serde::{Deserialize, Serialize};

/// Directed social authority relation from an initiator (`from`) toward a recipient (`to`)
/// (`M68-1`, `journal#1166`, `#1178`, `#1180`, 100% game-agnostic per `P-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityRelation {
    /// Explicit direct superior->subordinate bond (e.g. `BossEmployee`, `JarlSteward`,
    /// `JarlHousecarl`, `MasterAssistant`, or squad commander -> subordinate).
    DirectSuperior,
    /// Shared territorial/institutional authority tier (e.g. ruling leader -> guard/servant
    /// within the same hold, settlement, or faction).
    InstitutionalSuperior,
    /// Independent merchant/crafter/service provider with no direct employment bond to `from`.
    CommercialPeer,
    /// Social equals / unrelated citizens.
    Peer,
    /// Reverse direction: `from` is subordinate to `to`.
    Subordinate,
}

impl AuthorityRelation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectSuperior => "direct_superior",
            Self::InstitutionalSuperior => "institutional_superior",
            Self::CommercialPeer => "commercial_peer",
            Self::Peer => "peer",
            Self::Subordinate => "subordinate",
        }
    }

    /// Returns `true` ONLY when `from` holds legitimate in-world command authority over `to`
    /// sufficient to make an `expected_artifact` handoff binding in PASM (`journal#1166`, `#1180`).
    pub fn can_bind_artifact_obligation(self) -> bool {
        matches!(self, Self::DirectSuperior | Self::InstitutionalSuperior)
    }
}

/// Result of evaluating social authority from one NPC (`from`) toward another (`to`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorityAssessment {
    pub relation: AuthorityRelation,
    pub can_bind_artifact_obligation: bool,
    pub reason: String,
}

/// Live active faction membership reported by the game adapter for an NPC (`rank >= 0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorFactionEntry {
    #[serde(default)]
    pub form_id: String,
    pub edid: String,
    #[serde(default)]
    pub rank: i32,
    #[serde(default)]
    pub is_vendor: bool,
}

/// Directed authority/employment relationship link reported by the game adapter
/// (e.g. `boss_employee`, `jarl_steward`, `jarl_housecarl`, `master_assistant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorAuthorityLink {
    pub target_actor_id: EntityId,
    pub assoc_kind: String,
    /// `true` when the owning NPC of this snapshot is the superior (`parent`) in the link;
    /// `false` when the owning NPC is the subordinate (`child`).
    pub is_superior: bool,
}

/// Per-NPC live social-authority snapshot pushed alongside `PerceptionSnapshot` (`M68-1`, `journal#1179`).
/// Automatically reflects runtime faction mutations (e.g. regime changes or rank promotions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcAuthoritySnapshot {
    pub npc_id: EntityId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_form_id: Option<EntityId>,
    #[serde(default)]
    pub active_factions: Vec<ActorFactionEntry>,
    #[serde(default)]
    pub authority_links: Vec<ActorAuthorityLink>,
}

fn id_matches(a: &str, b: &str) -> bool {
    !a.is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
}

fn target_matches_actor(
    target_id: &str,
    actor_id: &str,
    actor_snap: Option<&NpcAuthoritySnapshot>,
) -> bool {
    if id_matches(target_id, actor_id) {
        return true;
    }
    if let Some(base) = actor_snap.and_then(|s| s.base_form_id.as_deref())
        && id_matches(target_id, base)
    {
        return true;
    }
    false
}

fn is_authority_assoc_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "boss_employee"
            | "bossemployee"
            | "jarl_steward"
            | "jarlsteward"
            | "jarl_housecarl"
            | "jarlhousecarl"
            | "master_assistant"
            | "masterassistant"
            | "commander_soldier"
            | "leader_member"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum InstitutionalTier {
    None = 0,
    ServantOrGuard = 1,
    CourtSpecialist = 2,
    StewardOrDeputy = 3,
    RulerOrCommander = 4,
}

fn active_faction_edids<'a>(
    snap: Option<&'a NpcAuthoritySnapshot>,
    profile: Option<&'a NpcProfile>,
) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = snap {
        for f in &s.active_factions {
            if f.rank >= 0 && !f.edid.trim().is_empty() {
                out.push(f.edid.trim().to_ascii_lowercase());
            }
        }
    }
    if out.is_empty()
        && let Some(p) = profile
    {
        for f in &p.factions {
            if !f.trim().is_empty() {
                out.push(f.trim().to_ascii_lowercase());
            }
        }
    }
    out
}

fn is_exiled_or_deposed(edids: &[String]) -> bool {
    edids
        .iter()
        .any(|e| e.contains("govexiled") || e.contains("exiled"))
}

fn institutional_tier(edids: &[String]) -> InstitutionalTier {
    if is_exiled_or_deposed(edids) {
        return InstitutionalTier::None;
    }
    if edids.iter().any(|e| {
        e == "govruling"
            || e == "jobjjarlfaction"
            || e == "jobjarlfaction"
            || e.contains("factionleader")
            || e.contains("commander")
    }) {
        return InstitutionalTier::RulerOrCommander;
    }
    if edids.iter().any(|e| {
        e == "jobstewardfaction"
            || e == "jobhousecarlfaction"
            || e.contains("steward")
            || e.contains("housecarl")
            || e.contains("officer")
    }) {
        return InstitutionalTier::StewardOrDeputy;
    }
    if edids
        .iter()
        .any(|e| e == "jobcourtwizardfaction" || e.contains("courtwizard") || e.contains("court_wizard"))
    {
        return InstitutionalTier::CourtSpecialist;
    }
    if edids.iter().any(|e| {
        e == "isguardfaction"
            || e.starts_with("guardfaction")
            || e.contains("servants")
            || e.contains("soldier")
            || e.contains("guard")
    }) {
        return InstitutionalTier::ServantOrGuard;
    }
    InstitutionalTier::None
}

fn is_independent_merchant(
    snap: Option<&NpcAuthoritySnapshot>,
    edids: &[String],
) -> bool {
    if let Some(s) = snap
        && s.active_factions.iter().any(|f| f.rank >= 0 && f.is_vendor)
    {
        return true;
    }
    edids.iter().any(|e| {
        e == "jobmerchantfaction"
            || e == "jobblacksmithfaction"
            || e.starts_with("services")
            || e.contains("merchant")
            || e.contains("trader")
            || e.contains("blacksmith")
    })
}

fn shared_institutional_domain(from_edids: &[String], to_edids: &[String]) -> Option<String> {
    for f in from_edids {
        let is_domain = f.starts_with("crimefaction")
            || f.ends_with("occupants")
            || f.starts_with("town")
            || f.starts_with("cwimperial")
            || f.starts_with("cwsons")
            || f.starts_with("faction_");
        if is_domain && to_edids.iter().any(|t| t == f) {
            return Some(f.clone());
        }
    }
    None
}

/// Evaluates the directed social authority from `from_id` toward `to_id` using the two-layer
/// game-agnostic model (`M68-1`, `journal#1178`, `#1180`):
/// 1. **Layer 1 (Direct relationship links):** `BossEmployee`, `JarlSteward`, `JarlHousecarl`,
///    `MasterAssistant` -> `DirectSuperior` (`can_bind = true`) or `Subordinate` (`can_bind = false`).
/// 2. **Layer 2 (Shared institutional/territorial faction tiering):** Ruling leader > Steward/Deputy >
///    Court Specialist / Guard / Servant within the same hold/faction -> `InstitutionalSuperior`
///    (`can_bind = true`), while independent merchants/crafters without a Layer-1 bond resolve to
///    `CommercialPeer` (`can_bind = false`).
pub fn resolve_social_authority(
    from_id: &str,
    to_id: &str,
    from_snap: Option<&NpcAuthoritySnapshot>,
    to_snap: Option<&NpcAuthoritySnapshot>,
    from_profile: Option<&NpcProfile>,
    to_profile: Option<&NpcProfile>,
) -> AuthorityAssessment {
    // Layer 1a: Check `from_snap.authority_links` pointing to `to_id`
    if let Some(fs) = from_snap {
        for link in &fs.authority_links {
            if is_authority_assoc_kind(&link.assoc_kind)
                && target_matches_actor(&link.target_actor_id, to_id, to_snap)
            {
                if link.is_superior {
                    return AuthorityAssessment {
                        relation: AuthorityRelation::DirectSuperior,
                        can_bind_artifact_obligation: true,
                        reason: format!("direct_link:{}", link.assoc_kind),
                    };
                } else {
                    return AuthorityAssessment {
                        relation: AuthorityRelation::Subordinate,
                        can_bind_artifact_obligation: false,
                        reason: format!("direct_subordinate:{}", link.assoc_kind),
                    };
                }
            }
        }
    }

    // Layer 1b: Symmetric check on `to_snap.authority_links` pointing to `from_id`
    if let Some(ts) = to_snap {
        for link in &ts.authority_links {
            if is_authority_assoc_kind(&link.assoc_kind)
                && target_matches_actor(&link.target_actor_id, from_id, from_snap)
            {
                if !link.is_superior {
                    return AuthorityAssessment {
                        relation: AuthorityRelation::DirectSuperior,
                        can_bind_artifact_obligation: true,
                        reason: format!("direct_link_reverse:{}", link.assoc_kind),
                    };
                } else {
                    return AuthorityAssessment {
                        relation: AuthorityRelation::Subordinate,
                        can_bind_artifact_obligation: false,
                        reason: format!("direct_subordinate_reverse:{}", link.assoc_kind),
                    };
                }
            }
        }
    }

    // Layer 2: Shared institutional/hold faction vertical vs independent commercial peers
    let from_edids = active_faction_edids(from_snap, from_profile);
    let to_edids = active_faction_edids(to_snap, to_profile);
    let from_tier = institutional_tier(&from_edids);
    let to_tier = institutional_tier(&to_edids);
    let to_is_merchant = is_independent_merchant(to_snap, &to_edids);

    // Independent merchants/blacksmiths with no institutional subordination tier (or no Layer-1 bond)
    // are always `CommercialPeer` — nobody can bind them via hierarchy!
    if to_is_merchant && to_tier == InstitutionalTier::None {
        return AuthorityAssessment {
            relation: AuthorityRelation::CommercialPeer,
            can_bind_artifact_obligation: false,
            reason: "independent_merchant_commercial_peer".to_string(),
        };
    }

    if let Some(shared_domain) = shared_institutional_domain(&from_edids, &to_edids) {
        if from_tier > to_tier && to_tier != InstitutionalTier::None {
            return AuthorityAssessment {
                relation: AuthorityRelation::InstitutionalSuperior,
                can_bind_artifact_obligation: true,
                reason: format!("institutional_hierarchy:{shared_domain}"),
            };
        }
        if to_tier > from_tier && from_tier != InstitutionalTier::None {
            return AuthorityAssessment {
                relation: AuthorityRelation::Subordinate,
                can_bind_artifact_obligation: false,
                reason: format!("institutional_subordinate:{shared_domain}"),
            };
        }
    }

    if to_is_merchant {
        return AuthorityAssessment {
            relation: AuthorityRelation::CommercialPeer,
            can_bind_artifact_obligation: false,
            reason: "commercial_peer".to_string(),
        };
    }

    AuthorityAssessment {
        relation: AuthorityRelation::Peer,
        can_bind_artifact_obligation: false,
        reason: "no_authority_hierarchy".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fac(edid: &str, rank: i32, is_vendor: bool) -> ActorFactionEntry {
        ActorFactionEntry {
            form_id: String::new(),
            edid: edid.into(),
            rank,
            is_vendor,
        }
    }

    #[test]
    fn m68_1_two_layer_social_authority_and_regime_flip() {
        let balgruuf = NpcAuthoritySnapshot {
            npc_id: "0x0001A677".into(),
            base_form_id: Some("0x00013BBD".into()),
            active_factions: vec![
                fac("CrimeFactionWhiterun", 0, false),
                fac("DragonsreachOccupants", 0, false),
                fac("GovRuling", 0, false),
            ],
            authority_links: vec![ActorAuthorityLink {
                target_actor_id: "0x00013BBB".into(),
                assoc_kind: "boss_employee".into(),
                is_superior: true,
            }],
        };
        let farengar = NpcAuthoritySnapshot {
            npc_id: "0x00013BBB".into(),
            base_form_id: Some("0x00013BBB".into()),
            active_factions: vec![
                fac("CrimeFactionWhiterun", 0, false),
                fac("DragonsreachOccupants", 0, false),
                fac("JobCourtWizardFaction", 0, false),
                fac("ServicesWhiterunFarengar", 0, true),
            ],
            authority_links: vec![ActorAuthorityLink {
                target_actor_id: "0x00013BBD".into(),
                assoc_kind: "boss_employee".into(),
                is_superior: false,
            }],
        };
        let gerda = NpcAuthoritySnapshot {
            npc_id: "0x000C247E".into(),
            base_form_id: Some("0x000C247E".into()),
            active_factions: vec![
                fac("CrimeFactionWhiterun", 0, false),
                fac("DragonsreachOccupants", 0, false),
                fac("WhiterunDragonsreachServants", 0, false),
            ],
            authority_links: vec![],
        };
        let guard = NpcAuthoritySnapshot {
            npc_id: "0x000D0FF5".into(),
            base_form_id: None,
            active_factions: vec![
                fac("CrimeFactionWhiterun", 0, false),
                fac("IsGuardFaction", 0, false),
                fac("GuardFactionWhiterun", 0, false),
            ],
            authority_links: vec![],
        };
        let adrianne = NpcAuthoritySnapshot {
            npc_id: "0x00013BB9".into(),
            base_form_id: Some("0x00013BB9".into()),
            active_factions: vec![
                fac("CrimeFactionWhiterun", 0, false),
                fac("JobBlacksmithFaction", 0, false),
                fac("JobMerchantFaction", 0, false),
                fac("ServicesWhiterunWarmaidens", 0, true),
            ],
            authority_links: vec![],
        };

        // 1. Layer 1: Balgruuf -> Farengar (BossEmployee) => DirectSuperior, binding
        let a1 = resolve_social_authority(
            "0x0001A677",
            "0x00013BBB",
            Some(&balgruuf),
            Some(&farengar),
            None,
            None,
        );
        assert_eq!(a1.relation, AuthorityRelation::DirectSuperior);
        assert!(a1.can_bind_artifact_obligation);

        // 2. Reverse: Farengar -> Balgruuf => Subordinate, non-binding
        let a2 = resolve_social_authority(
            "0x00013BBB",
            "0x0001A677",
            Some(&farengar),
            Some(&balgruuf),
            None,
            None,
        );
        assert_eq!(a2.relation, AuthorityRelation::Subordinate);
        assert!(!a2.can_bind_artifact_obligation);

        // 3. Layer 2: Balgruuf -> Gerda & Guard (shared hold) => InstitutionalSuperior, binding
        let a3 = resolve_social_authority(
            "0x0001A677",
            "0x000C247E",
            Some(&balgruuf),
            Some(&gerda),
            None,
            None,
        );
        assert_eq!(a3.relation, AuthorityRelation::InstitutionalSuperior);
        assert!(a3.can_bind_artifact_obligation);

        let a4 = resolve_social_authority(
            "0x0001A677",
            "0x000D0FF5",
            Some(&balgruuf),
            Some(&guard),
            None,
            None,
        );
        assert_eq!(a4.relation, AuthorityRelation::InstitutionalSuperior);
        assert!(a4.can_bind_artifact_obligation);

        // 4. Independent Blacksmith: Guard -> Adrianne AND Balgruuf -> Adrianne => CommercialPeer, non-binding!
        let a5 = resolve_social_authority(
            "0x000D0FF5",
            "0x00013BB9",
            Some(&guard),
            Some(&adrianne),
            None,
            None,
        );
        assert_eq!(a5.relation, AuthorityRelation::CommercialPeer);
        assert!(!a5.can_bind_artifact_obligation);

        let a6 = resolve_social_authority(
            "0x0001A677",
            "0x00013BB9",
            Some(&balgruuf),
            Some(&adrianne),
            None,
            None,
        );
        assert_eq!(a6.relation, AuthorityRelation::CommercialPeer);
        assert!(!a6.can_bind_artifact_obligation);

        // 5. Dynamic Civil War regime flip: Balgruuf moves GovRuling -> GovExiled, loses InstitutionalSuperior over Guard!
        let mut exiled_balgruuf = balgruuf.clone();
        exiled_balgruuf.active_factions = vec![
            fac("CrimeFactionWhiterun", 0, false),
            fac("GovExiled", 0, false),
        ];
        let a7 = resolve_social_authority(
            "0x0001A677",
            "0x000D0FF5",
            Some(&exiled_balgruuf),
            Some(&guard),
            None,
            None,
        );
        assert_eq!(a7.relation, AuthorityRelation::Peer);
        assert!(!a7.can_bind_artifact_obligation);
    }
}
