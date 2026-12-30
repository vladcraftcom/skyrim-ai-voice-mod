# Multi-Agent Action Graph Framework Specification (M51, M59–M64)

> **Status:** Implemented & verified end-to-end (Headless + Live Skyrim SE).
> **Portability:** 100% game-agnostic in `core/crates/domain/src/action_graph.rs`, `behavior_protocols.rs`, `orchestrator.rs`, and `adapter-kg-sqlite`. Ready for direct reuse in S.T.A.L.K.E.R. 2 (UE5).

---

## 1. Product Vision & Core Mechanics

Instead of hardcoding scripted quests or letting an LLM hallucinate impossible actions, every living NPC can dynamically compose and execute a **bounded, durable, multi-agent Directed Acyclic Graph (DAG)** of physical, social, and inventory actions in the live game world.

### Key Product Behaviors
1. **On-Demand Progressive Disclosure (`plan_action`, `journal#1052`):**
   - Ordinary conversation prompts stay lean (no tool-manual bloat).
   - When an NPC decides to act physically in the world, it calls `plan_action({ intent })` and receives fresh at the end of its context:
     - The full Action Graph manual & schema;
     - Live `nearby_actors` and `nearby_items` sorted **nearest-first from THIS calling NPC** using 3D `world_pos_meters` (`journal#1126`);
     - The mandatory `next_responsible` handoff contract.
2. **Caller-Relative 3D Perception (`journal#1057`, `#1095`, `#1126`):**
   - Every NPC sees distances computed from **their own 3D world coordinates**, not the player's coordinates — so a leader delegating to "the nearest guard" picks the guard standing 1.5m from *them*, not 15m away near the player.
   - **Scope rule:** Inside interiors (`is_interior == true`), NPCs see all actors & loose items in the interior cell; outdoors, items are scoped to a 15m radius and actors to the settlement/city scope.
   - **Immediate cache eviction:** Picking up a ground item immediately evicts it from `LivePerceptionStore` so subsequent steps never see stale ghost items.
3. **Decentralized Multi-Agent Handoffs (`next_responsible`, `journal#1048`, `#1049`, `#1053`, `#1054`):**
   - Each agent plans **ONLY its own segment** (1–16 acyclic steps) up to the boundary of its role/competence.
   - To pass responsibility to another NPC (e.g., `Jarl → Closest Guard → Housekeeper`, or `Trader → Squad Leader → Stalker`), the agent sets `next_responsible: { entity_type: "npc", entity_id: "<pure hex/game ID>" }`.
   - When no further NPC needs to act, `next_responsible` is omitted or `null` — the graph terminates automatically (no `chain_complete` flag).
   - **Epistemic Neighbor-Only Context (`INV-1`):** A downstream NPC only sees what the immediately preceding NPC physically told them + the shared `metadata` object buffer — never omniscient knowledge of the whole chain.
4. **Shared Object-Only `metadata` JSON Buffer (`journal#1115`, `#1119`, `#1125`):**
   - Optional free-form JSON carried edge-by-edge across handoffs.
   - **Strict Separation Rule:** `next_responsible` is the **SOLE** control-flow routing channel. `metadata` may ONLY contain **world objects/items & human-readable descriptions/purpose** (because LLM agents lack visual game sight and cannot distinguish raw IDs like two different weapons on the floor). Putting NPCs/subjects or routing keys (`target_cleaner`, `assignee`, `messenger`) into `metadata` is forbidden.
5. **Cinematic Anti-Echo NPC-to-NPC Dialogues & Clarifying Questions (`journal#1102`, `#1112`):**
   - `TalkToNpc` defaults to crisp 2-turn exchanges (initiator states order/question → target responds with concrete stance/action) with anti-echo rules (no robotic parroting).
   - If the target asks a direct clarifying question (`?`) because the initiator was vague, the engine **dynamically triggers Turn 3** so the initiator clarifies concrete details before handoff.
   - **Full-Node Pre-Synthesis (`journal#1062`):** Audio for all turns of a `TalkToNpc` node is synthesized before playback begins so there are zero awkward silences between lines.
6. **Zero Fixed Walk Timeouts (`journal#1060`):**
   - Physical `ApproachActor` / `ApproachObject` walks never abort on arbitrary wall-clock timers. They run as long as the game adapter reports forward progress and only fail on genuine `PathFailed` / `Blocked` / `Died` / `CombatStarted` engine callbacks.

---

## 2. Atomic Action Primitives (`ActionKind`)

| Primitive | Parameters | Behavior |
|---|---|---|
| `approach_actor` | `target`, `stop_distance_m`, `pace` (`walk`/`run`/`sprint`) | Physically navigates along NavMesh to another NPC or `"player"`; waits for arrival `CommandAck`. |
| `call_actor_over` | `target`, `pace` | Summons a subordinate/peer to walk over to the executing actor. |
| `talk_to_npc` | `target`, `topic`, `question`, `max_turns` | Runs bounded multi-turn in-character dialogue, writes `$last_dialogue_summary` and `$last_outcome` (`confirmed`/`denied`/`referred_to`/`refused`/`hostile`/`neutral`) to blackboard. |
| `scan_nearby_items` | `query?`, `radius_m` | Queries loose ground/surface items; binds `$found_item_ref_id`, `$found_item_name`, `$found_item_count`. |
| `approach_object` | `item_ref_id`, `item_name`, `pace` | Navigates to a loose physical object (always precedes `pickup_item`). |
| `pickup_item` | `item_ref_id`, `item_name` | Physically picks up the loose object into inventory (requires `<= 2.5m` reach). |
| `drop_item` | `item_name`, `count` | Drops an item from inventory onto the ground. |
| `transfer_item` | `target`, `item_name`, `count`, `direction` (`give`/`take`) | Plays handover animation (`IdleGive`), removes from giver, adds to receiver preserving custom display name. |
| `transfer_currency` | `target`, `amount`, `direction` (`give`/`request`) | Transfers currency directly or opens native player consent dialog on `request`. |
| `craft_custom_item` | `template_id`, `display_name`, `lore_description`, `triggers`, `effects`, `target_actor_id?` | Role-gated, catalog-validated creation of a custom AI artifact in the actor's inventory (see [ai-artifact-framework-spec.md](ai-artifact-framework-spec.md)). |
| `branch_condition` | `expr` (`outcome_is`, `var_exists`, `var_equals`, `var_contains`, `and`/`or`/`not`), `on_true`, `on_false` | Deterministic DAG branching on blackboard variables & dialogue outcomes. |
| `confront_player` / `report_to_authority` / `flee_from` / `attack_target` / `speak_ambient` / `wait_seconds` | Role-specific params | Social confrontation, guard reporting, tactical retreat, combat engagement, ambient bark, short pause. |

---

## 3. PASM Validation & Agency Guardrails

1. **Pure Entity IDs Only (`journal#1053`):** `next_responsible.entity_id` and NPC step targets must be pure game entity IDs (never display names).
2. **Strict Known-ID Validation Against Live Perception (`journal#1136`):** Every actor ID, item `ref_id`, and hex ID inside `metadata` is validated against the caller's live perception set. Placeholder slugs (e.g. `throne_hall_cabbage`) or hallucinated IDs trigger `CONTRACT VIOLATION [PASM]` (`action_graph:unknown_id_rejected`) with an immediate list of valid IDs so the agent self-corrects.
3. **Anti-Ping-Pong & Self-Target Guard (`journal#1068`):** Prevents an NPC from handing off to themselves or bouncing infinitely back to the immediate sender.
4. **Universal Non-Coercive Exit Self-Check (`journal#1141`, `#1142`):** When an agent submits `next_responsible: null`, PASM runs one lightweight, social-role-aware self-check asking whether the agent genuinely intends to stop here or delegate further — **never forcing compliance** if the NPC chooses to refuse, ignore, or complete the task themselves.
5. **Relationship-Neutral & Privilege-Gated PASM Artifact Obligation Gate & `metadata.crafted_artifacts` Writeback (`M66` + `M68`, `journal#1156`–`#1162`, `#1180`):** When a `next_responsible` edge carries an optional free-form JSON `expected_artifact`, PASM evaluates live `SocialAuthority` (`docs/social-authority-spec.md`): `DirectSuperior`/`InstitutionalSuperior` enforces a binding gate (allowing exit without crafting only on `obligation_status: "impossible_by_lore"`), while `CommercialPeer`/`Peer`/`Subordinate` remains non-binding. Every crafted artifact's `artifact_id`, `display_name`, and live `owner_actor_id` is automatically written back into `metadata.crafted_artifacts` for downstream NPCs.
6. **Strict Sequential Action-Graph-Only UI/World Side Effects (`M69`, `journal#1191`):** World and UI handover actions (`open_npc_inventory`, `transfer_item`, `craft_custom_item`) MUST NEVER fire out-of-band as standalone dialogue tools; they execute strictly as sequential nodes inside `execute_action_pipeline` after preceding dialogue/movement nodes complete.
7. **Strict Physical Reachability Gate & Self-Inventory Inspection (`M70`, `journal#1199`):**
   - `ApproachActor` enforces physical reachability before pathing: same interior cell for interiors, or same worldspace + `<= 30m` for exteriors (`target_unreachable:different_cell` / `target_unreachable:out_of_range`, emitting `action_graph:target_unreachable`).
   - `TransferItem` enforces same-cell + `<= 5m` proximity (zero telekinetic cross-cell transfers). If the player leaves before delivery, the crafted artifact stays safely persisted in the crafter's inventory & `artifact_store`.
   - `inspect_my_inventory` (read-only MCP tool) + automatic owned-artifact sync into `LivePerceptionStore` and `plan_action` (`player_reachable`, `my_inventory`) ensure late-returning players receive the already-crafted item without duplicate crafting.

---

## 4. Game Adapter Requirements (What S.T.A.L.K.E.R. 2 Must Implement)

To run the entire Action Graph Engine in S.T.A.L.K.E.R. 2, the UE5 mod adapter only needs to implement:
1. **WebSocket client** speaking `GameEvent` / `GameCommand` JSON envelopes (`domain/src/protocol.rs`).
2. **AI Lease Override (`SetNpcAiLease`):** Temporarily pause vanilla A-Life / BehaviorTree sandbox packages for leased NPCs; release automatically on TTL, combat, or `active: false`.
3. **Bidirectional Watch (`WatchActors` → `WatchedActorCallback`):** Emit `PathComplete`, `PathFailed`, `Blocked`, `CombatStarted`, `Died`, `PlayerActivated`, `ItemChanged` events.
4. **Atomic Executors:** `ApproachActor`, `ApproachObject`, `PickupItem`, `DropItem`, `TransferItem`, `SpawnCustomItem`, `NpcSpeak` / `NpcSpeakAmbient` with `CommandAck`.
