# Universal Any-NPC Companion / Follower System (Game-Agnostic Specification)

> **Status:** Implemented & Verified (Milestone 72, `journal#1215`, `journal#960`).  
> **Portability Contract:** 100% engine-agnostic in `core/crates/domain` (`P-1`, `journal#1153`). Game-specific faction/squad wiring lives exclusively in the thin game adapter (`plugin/` for Skyrim SE, or a UE5 A-Life/Squad adapter for S.T.A.L.K.E.R. 2).

---

## 1. Product Purpose & Player Experience

In traditional RPGs, only a tiny hardcoded roster of NPCs can accompany the player on quests or into combat. With the **Universal Any-NPC Companion System**, **any** living NPC in the world can decide—through natural voice/text conversation, persuasion, shared stakes, or faction authority—to join the player's party, travel with them across zones, fight alongside them as a combat ally, and later part ways cleanly back to their daily schedule.

### Key Guarantees
1. **Full NPC Agency & Lore/Trust Gating:** The AI decides in character whether joining makes sense based on the NPC's profession, duties, lore, and per-NPC relationship tier (`SocialStanceTier` from M71). A ruler or sworn court official will naturally refuse frivolous requests unless convinced by extraordinary stakes; an adventurer, mercenary, or trusted ally may agree.
2. **Strict Sequential Execution (`journal#1191`):** Companion recruitment and dismissal are **Action-Graph-only** primitives (`recruit_companion` / `dismiss_companion` inside `execute_action_pipeline`). They never fire out-of-band during dialogue generation; the NPC speaks first, then transitions into companion state.
3. **Clean Reversible State:** Dismissing a companion restores their normal AI package/schedule and removes temporary ally/follower flags without corrupting vanilla quests or factions.

---

## 2. Game-Agnostic Domain Contract (`core/crates/domain`)

### Action Graph Primitives (`domain::action_graph::ActionKind`)
- `recruit_companion` (`ActionKind::RecruitCompanion { combat_ally: bool }`, default `combat_ally: true`):
  - Registers the executing NPC in `SidecarRuntime::active_companions`.
  - Emits debug callback `companion:recruited` (`{ request_id, actor_id, actor_name, combat_ally }`).
  - Dispatches `GameCommand::SetFollowPlayer { actor_id, actor_name, enable: true, destination_location_id: None, activate_to_follow: false, combat_ally }`.
- `dismiss_companion` (`ActionKind::DismissCompanion`):
  - Removes the executing NPC from `SidecarRuntime::active_companions`.
  - Emits debug callback `companion:dismissed` (`{ request_id, actor_id, actor_name }`).
  - Dispatches `GameCommand::SetFollowPlayer { actor_id, actor_name, enable: false, destination_location_id: None, activate_to_follow: false, combat_ally: false }`.

### Wire Protocol (`domain::protocol::GameCommand`)
```json
{
  "type": "SetFollowPlayer",
  "request_id": "req_ag_comp_12345678",
  "actor_id": "0x00013BBB",
  "actor_name": "Farengar Secret-Fire",
  "enable": true,
  "destination_location_id": null,
  "activate_to_follow": false,
  "combat_ally": true
}
```

### Runtime Observability
- `SidecarRuntime::active_companions() -> Vec<String>`
- `GET /api/dev/status` exposes `"active_companions": ["0x00013BBB", ...]`.

---

## 3. Game Adapter Mappings

| Capability | Skyrim SE (`plugin/src/GameCommandExecutor.cpp`) | S.T.A.L.K.E.R. 2 (UE5 / A-Life 2.0 Adapter) |
|---|---|---|
| **Actor Resolution** | `ResolveActorStrict(actorId)` (supports canonical BaseID & RefID) | Resolve live `AActor*` / `FGuid` via A-Life entity registry |
| **Follow Locomotion** | `g_herdingByFormId[refId]` follow tick + `EvaluatePackage(false, false)` | Assign UE5 `AAIController` follow-player BT task / A-Life squad tether |
| **Combat Ally Flag** | `BOOL_BITS::kPlayerTeammate` + `AddToFaction(PlayerFaction 0x00000DB1, 0)` + `AddToFaction(CurrentFollowerFaction 0x0005C84E, 0)` | Add NPC to player squad `IGenericTeamAgentInterface` team & friendly combat attitude |
| **Clean Dismissal** | Erase from `g_herdingByFormId`, reset `kPlayerTeammate`, `RemoveFromFaction(CurrentFollowerFaction)` + `RemoveFromFaction(PlayerFaction)`, `EvaluatePackage(false, false)` | Detach from player squad, restore original faction team ID & A-Life home smart-terrain |
| **Closed-Loop Ack (`INV-3`)** | `SendCommandAck(reqId, "set_follow_player", ok, detail, payload)` | Emit `CommandAck("set_follow_player")` after squad state mutation |

---

## 4. Verification
- **Unit / Integration Test:** `cargo test --manifest-path core/Cargo.toml -p adapter-transport-ws m72_1_recruit_and_dismiss_any_npc_companion` verifies ActionGraph parsing, `active_companions` tracking, `companion:recruited` / `companion:dismissed` callbacks, and outbound `GameCommand::SetFollowPlayer` payloads for both recruitment (`enable=true, combat_ally=true`) and dismissal (`enable=false, combat_ally=false`).
