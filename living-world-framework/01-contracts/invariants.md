# Canonical Framework Invariants & Hard Constraints

Every game adapter and AI Core deployment using `living-world-framework` MUST uphold these invariants:

| ID / Constant | Layer | Invariant / Constraint |
|---|---|---|
| **`P-1`** | All | **Strict Hexagonal Architecture:** `domain` depends ONLY on its 20 Port traits (`ports.rs` and submodules). Zero engine IDs, FormIDs, or game-specific structs inside `domain`. All entity IDs are opaque `EntityId` strings, distances in meters, time in `game_time_hours: f64`. |
| **`P-3`** | KG / WorldSim | **Read-Time Blast-Radius Evaluation:** Event visibility (`AclGrant`) and 4-layer `ReputationSnapshot` are evaluated at query time for `(npc_id, current_game_time)`. |
| **`P-5`** | Perception | **Ephemeral Live Perception:** `LivePerceptionStore` (`NpcLiveAwareness`) lives strictly in RAM with TTL (`DEFAULT_PERCEPTION_TTL_MS`) and is NEVER persisted into the KG DAG. |
| **`INV-1`** | Epistemic | **Zero-Witness Silence & Zero Save-Name Leak:** Unwitnessed events produce zero KG edges. The player's save-file name is NEVER injected into NPC prompts unless that specific NPC learned an alias via `DirectIntroduction`, `Overheard` (10m), or `Rumor`. |
| **`INV-2`** | Reputation | **Delayed Multi-Layered Reputation:** Personal opinion, faction standing, regional reputation, and global notoriety propagate along settlement roads over in-game time (`DailyHopPropagator`) — never instant global flips. |
| **`INV-3`** | Execution | **Closed-Loop Action-Observed Truth:** Physical world/inventory mutations are committed ONLY after the game adapter returns `CommandAck` / `NpcInventoryUpdated` — zero regex parsing of LLM speech. |
| **`INV-4`** | Mortality | **Universal Actor Mortality:** Dead NPCs (and dead player on active branch until `SessionLoad` rollback) are hard-gated out of dialogue, handoffs, banter, and living rumor propagation. |
| **`Agency`** (`journal#1141`) | PASM | **Preserve Full NPC Free Will:** PASM rejects ONLY objective mechanical/contract errors (unknown IDs, unauthorized crafting role, invalid catalog template, ping-pong loops) — NEVER forces a downstream NPC to obey an upstream NPC's request. |
| **`M76`** (`journal#1246`) | Director | **Zero-Hardcode Signal-Driven Consequences:** Never hardcode antagonist/responder lookup tables. Tag rumors/events with semantic signals (`is_bait`, `signal_tags`) so `director_llm` dynamically generates quests, responders, and scenarios. |
| **`HEARING_RADIUS_METERS`** | Acquaintance | `10.0m` 3D acoustic eavesdropping radius: bystanders record `AliasSource::Overheard` + private `overheard_conversation` KG fact while remaining `SocialStanceTier::Stranger` (`has_direct_interaction = false`). |
| **`AMBIENT_EVENT_DEDUP_MS`** | Banter / Worldview | `900_000 ms` (15 min) per-location spoken-event lock (max 1 NPC speaks aloud per `WorldEvent` per hub) + bounded 8-line per-location banter anti-repetition ring buffer (`AmbientTopicLedger`). |
| **Physical Reachability** | Action Graph | `ApproachActor`: same interior cell OR `<= 30m` exterior; `TransferItem`: `<= 5m` proximity (`target_unreachable`). |
| **Action Graph Guardrails** | Action Graph | Pure-ID `next_responsible` (control flow) vs object-only `metadata` (world payload); bounded `DEFAULT_MAX_ACTION_GRAPH_NODES`, `DEFAULT_MAX_CASCADE_DEPTH`, `MAX_ACTION_GRAPH_METADATA_BYTES`, `MAX_EXPECTED_ARTIFACT_BYTES`, `is_handoff_ping_pong`, `MAX_TURN_RELATIONSHIP_DELTA`. |
| **Pre-Synthesis** (`journal#1062`) | Voice | Multi-turn NPC-to-NPC dialogue MUST pre-synthesize ALL turns to WAV before starting 3D audio playback (plus lookahead during `ApproachActor`) for zero mid-scene silences. |
