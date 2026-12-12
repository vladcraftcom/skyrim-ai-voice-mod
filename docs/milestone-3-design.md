# Milestone 3 Design Specification — Two-Tier KG Writes, Threshold Escalation, Quest Mapping & Social Gossip

**Status:** Planned (`Planning Pipeline`)  
**References:** `journal#64` (P-4), `journal#72` (INV-3), `journal#65`, `journal#66`, `journal#51`, `journal#36` (INV-1), `journal#39` (INV-2), `journal#40` (P-2), `journal#41` (P-3), `journal#42`, `journal#44`.

---

## 0. Core Invariant: INV-3 Action-Observed World Truth (Closed-Loop AI → Engine → KG)

- AI NPC agents NEVER assert physical world facts directly into the Knowledge Graph.
- AI invokes only a bounded catalog of `WorldActionMCPPort` commands (`attack_target`, `drop_item`, `pickup_item`, `give_item`, `give_currency`, `speak_to_npc`, `follow_player`, etc.) executed by the game engine.
- The event-driven game listener (`GameAdapterPort` / `WorldEventListener` + `WitnessResolver`) reactively observes **all executed physical events — whether initiated by the Player or by an AI NPC** — computes real physical `witnesses` and `blast_radius`, and commits them to the KG.
- If an AI command fails in-engine, nothing enters the KG (zero hallucinated world state).

---

## 1. Core Architectural Principle: P-4 Two-Tier KG Write (`Propose → Validate → Commit`)

LLM agents **never** write directly to `KnowledgeGraphPort` and **never** set `blast_radius` or `AclScope`.

### Tier 1 — Objective World Stream (100% Deterministic, Zero LLM)
- **Physical Game Events:** Streamed from `GameAdapterPort` with `WitnessResolver` (`perception_radius_meters`, `witnesses`).
- **Portable Quest-to-BlastRadius Mapping (`WorldPack::quest_mappings`):** Maps `(quest_id, stage)` → `(event_kind, summary_template, propagation_radius, involved_factions, reputation_delta, significance, origin_location_id)`.
- **Threshold Reputation Escalation (`ReputationEscalationEngine`):**
  - Single local crimes stay `MaxHops(0)` (one settlement only).
  - When cumulative `|local_rep|` in a settlement crosses **Tier 1 (`>= 60.0`)**, Domain Core deterministically emits a synthetic regional `WorldEvent` (`MaxHops(2)`, e.g. *"Notorious outlaw/hero in Whiterun"*) once per `(settlement, tier, sign)`.
  - When `|local_rep|` crosses **Tier 2 (`>= 120.0`)**, Domain Core emits a province-wide `Unbounded` synthetic `WorldEvent`.

### Tier 2 — Personal & Social Memory Stream (Async `MemoryExtractorPort` Scribe + Gatekeeper)
- Runs **asynchronously after** the NPC's reply (0 ms added to voice/text response latency).
- `MemoryExtractorPort::extract(...)` returns a `Vec<MemoryProposal>`:
  - `PersonalFact { summary, subject_id, importance }`
  - `RelationshipShift { delta, reason }` — clamped by Gatekeeper to `[-10.0, +10.0]` per turn.
  - `GossipCandidate { summary, subject_id, importance, willing_to_share }`
- **Domain Core `MemoryGatekeeper`** validates every proposal before committing:
  - **Hard ACL Ceiling:** Only `AclScope::Npc(speaker_id)` + `AclScope::Npc(w)` for physical `scene.witnesses` (within ~10m). Cannot emit `Location`, `Faction`, or `Global`.
  - **Deduplication:** Drops near-duplicate summaries already known by the NPC.
  - **Auto-Summarization hook (`journal#12`):** Condenses old episodic memories when count exceeds threshold.

---

## 2. NPC-to-NPC Living Social Layer (Zero Hivemind)

1. **Online Radiant Banter (`handle_radiant_banter`):**
   - Triggered by `GameEvent::RadiantBanterTriggered { npc_a, npc_b, location_id, witnesses, game_time }`.
   - If `npc_a` has an eligible `GossipCandidate` (`willing_to_share = true`) and trusts `npc_b` (`social_links` or shared faction), `npc_a`'s prompt receives that gossip.
   - Runs a compact 2-turn exchange via `LlmPort`, then `MemoryExtractorPort` + `MemoryGatekeeper` commits the shared gossip to `npc_b` (and physical witnesses) with decayed `certainty` (`* 0.85`) and `distortion_note`.
2. **Offline Social Gossip Tick (`WorldSimulationEngine::run_gossip_tick`):**
   - **Zero LLM tokens, zero latency.**
   - Iterates `social_links` (family, friends, tavern peers, faction colleagues in the same or adjacent settlement).
   - Transfers eligible `GossipCandidate` nodes between connected NPCs based on trust affinity & elapsed time, decaying `certainty` per hop.
   - When the player later talks to `npc_b`, `KnowledgeGraphPort::query_for_npc` (P-3) already includes the overheard gossip.

---

## 3. Milestone 3 Task Breakdown

| Task | Scope | Planned Callbacks |
|---|---|---|
| **M3-1** | `crates/domain`: `MemoryExtractorPort`, `MemoryProposal`, `MemoryGatekeeper`, `ReputationEscalationEngine`, `QuestBlastRadiusMapping` | `memory:proposed`, `memory:committed`, `reputation:escalated` |
| **M3-2** | `crates/adapter-kg-sqlite` + `worlds/skyrim/world_pack.json` (v0.3.0): DAG persistence for gossip/escalations + canonical Skyrim `quest_mappings` | `kg:commit_created`, `reputation:escalated`, `quest:mapped_event` |
| **M3-3** | `crates/domain` + `crates/adapter-sim-headless`: Offline `SocialGossipTick` (0 LLM) + Online `RadiantBanter` orchestrator | `gossip:offline_spread`, `banter:completed`, `memory:committed` |
| **M3-4** | `adapter-transport-ws`, `adapter-dashboard-web`, `sidecar`: Live `QuestStageChanged` mapping, async Scribe hook, Dashboard M3 controls (`+ Quest Stage`, `+ Radiant Banter`, `+ Gossip Tick`, Memory/Gossip tab) | `ws:game_event_received`, `quest:mapped_event`, `reputation:escalated`, `gossip:offline_spread`, `banter:completed`, `memory:committed` |
| **M3-5** | End-to-End Verification: Release `sidecar.exe`, full `cargo test --workspace`, live Chrome Dashboard verification of all M3 flows | All M3 callbacks verified live |
