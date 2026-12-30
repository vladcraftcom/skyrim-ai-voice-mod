# Two-Layer Social Authority & Privilege Hierarchy Specification (M68)

> **Status:** Implemented & verified (`journal#1166`, `#1178`–`#1186`).
> **Portability:** 100% game-agnostic in `core/crates/domain/src/authority.rs`, `perception.rs`, and `orchestrator.rs` (`P-1`). Designed for direct reuse in **S.T.A.L.K.E.R. 2 (UE5)** and any faction-based RPG.

---

## 1. Product Problem & Core Principle

Without a grounded in-world authority model, an Action Graph handoff (`next_responsible.expected_artifact`) faces a dilemma:
- If `expected_artifact` is always **binding**, any random NPC or guard could coerce an independent Blacksmith or Court Wizard into crafting items via the API contract.
- If `expected_artifact` is always **optional**, a subordinate crafter (e.g., Court Wizard Farengar) might casually ignore or defer a direct lawful directive from their ruler (Jarl Balgruuf).

**Solution:** Ground crafting-obligation authority in the **live two-layer social hierarchy** reported by the game engine itself — never hardcoded per-character prompt orders.

---

## 2. Two-Layer Game-Agnostic Authority Model (`domain::authority`)

`resolve_social_authority(from, to, from_snap, to_snap, from_profile, to_profile)` evaluates two layers in order and returns `AuthorityAssessment { relation, can_bind_artifact_obligation, reason }`:

### Layer 1 — Explicit Directed Superior/Subordinate Links (`authority_links`)
- Directly encodes personal employer/command bonds (`boss_employee`, `jarl_steward`, `jarl_housecarl`, `master_assistant`, `commander_soldier`, `leader_member`).
- If `from` is `parent` (`is_superior: true`) over `to` → **`DirectSuperior`** (`can_bind_artifact_obligation = true`).
- Reverse direction → **`Subordinate`** (`can_bind_artifact_obligation = false`).

### Layer 2 — Shared Institutional / Territorial Faction Vertical (`active_factions`)
- Evaluated when no Layer-1 bond exists.
- If `to` is an independent merchant/service provider (`is_vendor: true` / `JobMerchantFaction` / `JobBlacksmithFaction`) with no institutional subordination tier → **`CommercialPeer`** (`can_bind_artifact_obligation = false`). Nobody can coerce an independent merchant or blacksmith via hierarchy!
- Otherwise, if `from` and `to` share an active territorial/institutional domain (`CrimeFaction*`, `*Occupants`, `Town*`, `CWImperial*`, `CWSons*`, `faction_*`) and `from` is **not exiled/deposed** (`!GovExiled`), compare role tiers:
  - `RulerOrCommander` (`GovRuling`, `JobJarlFaction`, `*FactionLeader`, `*Commander`)
  - `StewardOrDeputy` (`JobStewardFaction`, `JobHousecarlFaction`, `*Officer`)
  - `CourtSpecialist` (`JobCourtWizardFaction`)
  - `ServantOrGuard` (`IsGuardFaction`, `GuardFaction*`, `*Servants`, `*Soldier`)
- Higher tier over lower tier in the same domain → **`InstitutionalSuperior`** (`can_bind_artifact_obligation = true`).
- Reverse → **`Subordinate`**; otherwise → **`Peer`** (`can_bind_artifact_obligation = false`).

---

## 3. Agent Visibility & Privilege-Gated PASM Behavior

1. **Live Visibility in `plan_action`:**
   - Every NPC in `plan_action`'s `nearby_actors` includes `authority_relation` and `can_bind_artifact_obligation` relative to the calling NPC.
2. **Privilege-Gated `expected_artifact` in `plan_handoff_continuation`:**
   - **`can_bind_artifact_obligation == true` (`DirectSuperior` / `InstitutionalSuperior`) + recipient has a `CraftingRole`:**
     - Activates the **Binding PASM Artifact Obligation Gate** (`action_graph:artifact_obligation_binding_enforced`).
     - Casual `refused` or `deferred` exits without `craft_custom_item` are rejected by PASM until the crafter fulfills the directive.
     - **Lore Safety Valve:** Only `obligation_status: "impossible_by_lore"` is accepted without crafting (prevents forcing genuinely lore-impossible demands).
   - **`can_bind_artifact_obligation == false` (`CommercialPeer` / `Peer` / `Subordinate`):**
     - Strictly **non-binding / optional**: `obligation_status: "refused" | "deferred"` exits cleanly on attempt 1 (`action_graph:artifact_obligation_declined`), preserving full commercial bargaining and NPC agency (`journal#1141`, `#1162`).

---

## 4. Game Adapter Mapping: Skyrim SE vs S.T.A.L.K.E.R. 2

| Aspect | Skyrim SE (`plugin/src/PerceptionPoller.cpp`) | S.T.A.L.K.E.R. 2 (UE5 Adapter) |
|---|---|---|
| **Layer 1 (Direct Links)** | Reads `actorBase->relationships` (`BGSRelationship::assocType`: `0x0001E817` `BossEmployee`, `0x0001E75A` `JarlSteward`, `0x0001E75D` `JarlHousecarl`, `0x0001E74F` `MasterAssistant`). Example: `Balgruuf → Farengar` is natively `BossEmployee`. | Squad/unit command hierarchy (`Commander → SquadMember`, `BaseLeader → BaseTechnician`). |
| **Layer 2 (Live Factions)** | Reads `actor->VisitFactions` (`rank >= 0`, `IsVendor()`, `TracksCrimes()`) on every perception tick — automatically tracks runtime **Civil War** regime flips (`GovRuling → GovExiled`) with zero extra hooks. | Reads live Zone faction membership & rank (`Duty`, `Freedom`, `Ward`, `Spark`, `Monolith`) + independent trader/technician flags (`CommercialPeer`). |
| **Wire Event** | `GameEvent::AuthoritySnapshotsUpdated { snapshots }` | Identical JSON wire event (`GameEvent::AuthoritySnapshotsUpdated`). |
