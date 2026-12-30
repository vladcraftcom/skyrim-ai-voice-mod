# Epistemic Per-NPC Acquaintance, Tiered Alias Propagation & Social Stance (M71 + M73)

> **Status:** Implemented & verified (`journal#1132`, `#1133`, `#1134`, `#1208`–`#1214`, `#1222`–`#1228`).
> **Portability:** 100% game-agnostic pure Rust in `core/crates/domain/src/acquaintance.rs`, `orchestrator.rs`, and `adapter-kg-sqlite` (`P-1`, `INV-1`). Zero game-engine changes needed for **Skyrim SE** or **S.T.A.L.K.E.R. 2 (UE5)**.

---

## 1. Core Principle (`INV-1`: Zero Default Name Leak)

Previously, injecting the save file's character name globally into every NPC prompt caused unintroduced NPCs (e.g. a Jarl or Zone faction leader on first meeting) to magically know the protagonist's name.

**Rule:** No NPC knows the protagonist's name until:
1. The protagonist explicitly introduces themselves to that NPC (`AliasSource::DirectIntroduction`), OR
2. A nearby bystander physically overhears the introduction within acoustic hearing radius (`AliasSource::Overheard`, `HEARING_RADIUS_METERS = 10.0m`), OR
3. That NPC hears a deed-driven BlastRadius rumor (`AliasSource::DeedRumor`) or local village talk (`AliasSource::LocalRumor`) or another NPC's introduction (`AliasSource::NpcIntroduction`).

Before introduction, every prompt receives a natural stranger framing (`"незнакомый путник"` / `"unknown traveler"`) and an explicit `INV-1` directive forbidding name hallucination.

---

## 2. Three-Tier Epistemic Alias Propagation Architecture (M73)

A bare name introduction by an unknown traveler MUST NOT automatically broadcast across the world graph. Instead, protagonist aliases spread through three natural, game-agnostic tiers:

### Tier 1 — Physical Acoustic Hearing Radius (`HEARING_RADIUS_METERS = 10.0m`)
- When the protagonist introduces themselves to NPC A (via speech extractor or `record_protagonist_introduction` MCP tool), `AgentOrchestrator::process_protagonist_introduction` queries `LivePerceptionStore::list_fresh_relative_to(primary_npc_id)` using true 3D coordinates (`world_pos_meters`).
- Bystander NPCs within `<= 10.0m` record `AliasSource::Overheard` with `acquainted = false` and `overheard_from_npc = Some(primary_npc_name)` (so their `SocialStanceTier` remains `Stranger` — they accidentally overheard the name in someone else's conversation, and are NOT personally acquainted).
- In addition, each unacquainted bystander receives a private Knowledge Graph `PersonalFact` node (`AclScope::Npc(bystander_id)`, `EpistemicProvenance::HeardNearby`, `metadata.epistemic_source = "overheard_conversation"`, `metadata.personally_acquainted = false`) recording that they accidentally overheard the traveler introduce themselves to `primary_npc_name` — never leaking to other NPCs (`INV-1`).
- Bystanders beyond `10.0m` learn nothing (`INV-1`). Overhearing NEVER downgrades an existing direct acquaintance. Emits `acquaintance:eavesdropped`.

### Tier 2 — Settlement-Tier Local Gating (`introduction_propagation_policy`)
Bare introductions NEVER leave the origin locality (`<= MaxHops(0)`):

| `SettlementTier` | Low Notoriety (Nobody) | High Notoriety |
|---|---|---|
| `RemoteVillage` (e.g. Riverwood / Rookie Village) | `MaxHops(0)` (village-only talk) | `MaxHops(0)` |
| `Town` (e.g. Falkreath / Garbage) | `WitnessesOnly` (`< 0.35`) | `MaxHops(0)` (`>= 0.35`) |
| `MajorCity` (e.g. Whiterun / Rostok) | `WitnessesOnly` (`< 0.70`, zero city rumors) | `MaxHops(0)` (`>= 0.70`) |
| `Wilderness` | `WitnessesOnly` | `WitnessesOnly` |

### Tier 3 — Deed-Driven Inter-City BlastRadius & Multi-Alias Non-Collapse
- Inter-city propagation (`DailyHopPropagator`: **1 road hop = 1 in-game day**, certainty `-0.12`/hop, min `0.35`; faction internal spread ~6h) ONLY carries protagonist aliases **piggybacking on actual `WorldEvent`s** (quests, crimes, heroic deeds, `spread_word`).
- At `WorldEvent` creation time, `stamp_local_alias_in_summary` stamps the origin locality's alias (`known_alias_for_location(&loc)`, or `"незнакомец"` / `"a stranger"` if unknown there) via `[alias:<name>]`.
- On read-time KG retrieval (`hydrate_rumored_aliases_from_knowledge`), `RumorViaRoad` / `RumorViaFaction` grants hydrate `NpcAcquaintanceRecord.heard_rumor_aliases: Vec<RumoredAlias>`, keyed by `(alias, origin_location)`.
- **Strict Non-Collapse (`INV-1`):** If one NPC hears BlastRadius rumors about `"Эрик"` (from Whiterun / Rostok) and `"Ворон"` (from Riften / Zaton), they are kept as **two separate rumored individuals** — never merged into one identity without direct witness/proof.
- **Personal Contradiction Detection:** If the protagonist personally introduces themselves to the **same NPC** under a second different alias, the previous alias is appended to `conflicting_aliases`, emitting `acquaintance:alias_conflict` and surfacing an explicit in-character contradiction alert in the prompt block.

---

## 3. Durable SQLite Persistence (`AcquaintanceStorePort`)

- Hexagonal port `domain::AcquaintanceStorePort` (`upsert_npc_acquaintance`, `load_all_npc_acquaintances`, `clear_npc_acquaintances`) implemented by `SqliteKnowledgeGraph` (`npc_acquaintances` table).
- Hydrated automatically on `SidecarRuntime` startup; persisted on every introduction, eavesdrop, and rumored-alias hydration (`acquaintance:persisted`).

---

## 4. Relationship-Tiered Social Stance (`SocialStanceTier`)

Derived deterministically from `(acquainted: bool, player_relationship: f32)`:

| Tier | Condition | Behavioral Stance |
|---|---|---|
| `Hostile` | `rel <= -0.50` | Sharp, openly resentful, refuses favors |
| `Distrustful` | `rel <= -0.15` | Guarded, cold, skeptical of motives |
| `Stranger` | `!acquainted` & `-0.15 < rel < 0.25` | Formal/guarded; **zero name knowledge** (or overheard-only distance) |
| `Acquaintance` | `acquainted` & `-0.15 < rel < 0.25` | Matter-of-fact; uses known local alias |
| `Friendly` | `0.25 <= rel < 0.65` | Warm, helpful; uses known local alias |
| `TrustedAlly` | `rel >= 0.65` | Deep loyalty & openness; uses known local alias |

---

## 5. S.T.A.L.K.E.R. 2 (UE5) Portability Notes

- **Zero code changes** in `domain` or `adapter-kg-sqlite`: Rookie Village (`RemoteVillage`) gossips about a new stalker's callsign locally (`MaxHops(0)`), while Rostok (`MajorCity`) ignores a nobody (`WitnessesOnly`).
- Different stalker callsigns per Zone hub (e.g. `"Эрик"` in Rostok, `"Ворон"` in Zaton) travel between hubs strictly attached to Zone deeds/PDA rumors at 1 hub-hop/day and remain isolated rumored identities until exposed.
