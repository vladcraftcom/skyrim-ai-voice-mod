# Catalog-Driven AI Artifact & Item Behavior Framework Specification (M65)

> **Status:** Designed & implemented in M65 (`journal#1146`–`#1152`).
> **Portability:** 100% game-agnostic in `core/crates/domain/src/artifacts.rs`, `behavior_protocols.rs`, `orchestrator.rs`, `adapter-kg-sqlite`, and `adapter-mcp-world`. Only the visual FormID/Asset mapper and native equip/input hooks live in the game adapter.

---

## 1. Product Vision

Enable authorized NPCs (wizards, technicians, blacksmiths, traders, faction leaders) to **dynamically create custom in-world items/artifacts on the fly** whose appearance, naming, lore, and **interactive runtime behavior** bridge the native game engine and the AI pipeline — **without** letting LLMs hallucinate raw asset IDs or generate arbitrary code.

### Canonical Reference Scenario
- **Skyrim SE:** Player tells Farengar Secret-Fire that Jarl Balgruuf authorized a magic communication artifact. Farengar is skeptical (`INV-1`), walks to Balgruuf, verifies via `TalkToNpc` + `BranchCondition`, inspects his role catalog (`inspect_item_catalog`), crafts a custom-named non-hostile **Communication Staff** (`CraftCustomItem`) in his own inventory, walks to the player, plays `IdleGive` handover animation, and transfers it (`TransferItem` preserving custom name). Player equips the staff, taps cast while aiming at Balgruuf to attune/mark him (0 damage/aggro), walks away, and holds cast to speak remotely with Balgruuf like an arcane walkie-talkie.
- **S.T.A.L.K.E.R. 2 Equivalent:** Player tells a Zone Technician (e.g., Lens / Harpy) that a faction leader approved an encrypted long-range radio. Technician verifies with the leader, queries `inspect_item_catalog(role: Technician)`, crafts an **Encrypted Zone Transceiver**, hands it over, and the player attunes/uses it to hold live AI voice conversations with that leader from anywhere in the Zone.

---

## 2. Architecture: Strict Catalog Progressive Disclosure (Zero Hallucinations)

Agents NEVER invent raw game IDs, visuals, triggers, or behaviors. Everything flows through a pre-registered, versioned **Artifact Catalog**:

### 2.1 Visual Templates (`ItemVisualTemplate`)
Each template defines:
- `template_id`: stable semantic key (e.g., `staff_arcane_link`, `staff_noble_runic`, `soul_gem_greater`, `ring_gold_enchanted`, `scroll_arcane_seal`, `sword_steel_fine`, `sword_ebony_legendary`, `potion_elixir_fine`).
- `category`: `staff | soul_gem | gem | ring | amulet | sword | axe | dagger | scroll | book | potion`.
- `tier`: `cheap | standard | fine | noble | arcane | legendary`.
- `supported_triggers`: exact list of native triggers this item class supports (e.g., `staff` supports `on_cast_mark_target` + `on_hold_cast_mic`; `scroll`/`book` supports `on_read`; `ring`/`amulet` supports `on_equip`).
- `allowed_roles`: which crafting professions may create it.
- `non_hostile`: if `true`, the game adapter MUST suppress combat damage, random weapon enchantments, bounty, and guard aggro.

### 2.2 Role-Gated Access (`CraftingRole`)
Only NPCs with a matching `CraftingRole` receive the on-demand `inspect_item_catalog` tool (`ToolKind::Query`):
- `CourtWizard` (S.T.A.L.K.E.R. 2: `ZoneTechnician` / `Scientist`) → arcane/electronic comms, resonance gems, living artifacts, stat charms, signal beacons.
- `Blacksmith` (S.T.A.L.K.E.R. 2: `WeaponTechnician`) → weapons & armor tiers (`cheap..legendary`), `damage_modifier`, `stat_buff`.
- `Alchemist` (S.T.A.L.K.E.R. 2: `Medic`) → elixirs, tonics, protective amulets, `stat_buff`.
- `RulerSteward` (S.T.A.L.K.E.R. 2: `FactionCommander` / `Trader`) → official seals, decrees, scrolls, `emit_world_signal`, `trigger_action_graph`.

### 2.3 Composable `Trigger → Effect` Behavior Primitives

**Triggers (`ArtifactTriggerKind`):**
- `on_cast_mark_target` — Short tap/use while aiming at an NPC marks/binds `linked_actor_id` (0 damage, 0 aggro).
- `on_hold_cast_mic` — Holding the item's use/cast button activates Push-to-Talk voice capture routed to `linked_actor_id`.
- `on_equip` — Fires when equipped in inventory.
- `on_read` — Fires when a scroll/book/PDA note is opened.
- `on_transfer_to_npc` — Fires when handed to a target NPC (e.g., presenting an official seal or delivering a beacon).
- `on_proximity_to_actor` — Fires when the holder approaches the linked actor.
- `on_voice_invoke` — Fires when the player speaks via PTT while carrying the artifact.

**Effects (`ArtifactEffectKind`):**
- `remote_npc_link { target_actor_id?, audio_style, charges? }` — Opens a live remote AI voice/dialogue channel to `linked_actor_id` from anywhere in the world; injects remote-link context into the target NPC's prompt and returns synthesized voice audio to the player.
- `stat_buff { stat, delta }` — Numeric stat bonus while equipped/carried.
- `damage_modifier { delta_pct }` — Combat damage percentage modifier.
- `trigger_action_graph { target_actor_id, intent }` — Dispatches an Action Graph intent to a linked NPC (e.g., signal flare/horn calling squad/guards).
- `emit_world_signal { event_type, radius_m, description }` — Injects an epistemic world event into KG/WorldSim.
- `living_artifact_voice { persona_hint }` — Gives the artifact its own speaking AI persona.

---

## 3. Persistence, Ownership & PASM Enforcement

1. **PASM Validation (`validate_craft_custom_item_against_catalog`):**
   - Runs at all 3 `orchestrator.rs` Action Graph gates before execution.
   - Rejects unknown `template_id`, unsupported `triggers` for that template, unauthorized `CraftingRole`, or empty `display_name`, emitting `artifact:validation_rejected` so the LLM self-corrects.
2. **SQLite Registry (`ArtifactStorePort` / `ai_artifacts` table):**
   - Tracks `artifact_id`, `template_id`, `display_name`, `creator_actor_id`, `owner_actor_id`, `linked_actor_id`, `triggers`, `effects`, `non_hostile`, `charges_remaining`.
   - Ownership updates atomically on `TransferItem` (`artifact:transferred`), so a player cannot use an artifact they dropped or gave away.
3. **HTTP / WS Endpoints:**
   - `GET /api/artifacts` — Inspect all crafted artifacts, owners, and bound targets.
   - `POST /api/artifacts/{artifact_id}/utterance` — Send a remote text/voice utterance through a player-owned `RemoteNpcLink` artifact.
   - `POST /api/dialogue/voice_audio?artifact_id=<id>` — Native PC PTT audio upload routed directly to the artifact's `linked_actor_id`.

---

## 5. PASM Artifact Obligation Gate & `metadata.crafted_artifacts` Writeback (M66 — Implemented & Verified)

To ensure multi-agent crafting delegations never silently drop an expected item while strictly preserving NPC agency (`journal#1141`) and **never injecting hardcoded orders in system prompts** (`journal#1162`):
1. **Free-Form `expected_artifact` on Handoff Edge (`HandoffTarget`):** An upstream NPC (e.g., Jarl Balgruuf, a S.T.A.L.K.E.R. 2 Faction Commander, or a customer commissioning a technician) may attach an optional free-form JSON `expected_artifact` specification (alias `artifact_obligation`, max 2048 bytes) on `next_responsible`.
2. **Privilege-Gated PASM Artifact Obligation Gate (`plan_handoff_continuation`, M66 + M68):**
   - Evaluates live two-layer `SocialAuthority` (`docs/social-authority-spec.md`, `authority:assessed`):
     - **`DirectSuperior` / `InstitutionalSuperior` (`can_bind_artifact_obligation = true`, e.g. `Balgruuf → Farengar` via `BossEmployee`):** Enforces a **Binding Gate** (`action_graph:artifact_obligation_binding_enforced`) — the crafter cannot casually exit/defer without `craft_custom_item` (except via `obligation_status: "impossible_by_lore"` for genuinely lore-impossible demands).
     - **`CommercialPeer` / `Peer` / `Subordinate` (`can_bind_artifact_obligation = false`, e.g. independent Blacksmiths/Traders):** Strictly **non-binding / optional** — `obligation_status: "refused" | "deferred"` exits cleanly on attempt 1 (`action_graph:artifact_obligation_declined`).
3. **Automatic `metadata.crafted_artifacts` Writeback:**
   - When `CraftCustomItem` succeeds, the runtime automatically appends `{ artifact_id, display_name, template_id, lore_description, owner_actor_id, linked_actor_id }` to `metadata.crafted_artifacts` (`action_graph:metadata_artifact_written_back`), updates `owner_actor_id` on subsequent `TransferItem`, persists it in SQLite, and forwards it to every downstream NPC in the Action Graph.

---

## 6. Verbal `open_npc_inventory` Handover & Closed-Loop Live Inventory Verification (`M67` — Implemented & Verified)

To support natural player-to-NPC item/component handovers (e.g., bringing 3 crafting ingredients to a Court Wizard or Zone Technician):
1. **Verbal Inventory Opening (`open_npc_inventory`):**
   - Exposed universally as an MCP action tool (`TOOL_OPEN_NPC_INVENTORY`) and Action Graph step (`ActionKind::OpenNpcInventory { mode: "gift" | "container" }`).
   - Emits `GameCommand::OpenNpcInventory { request_id, npc_id, mode }` (`inventory:open_requested`).
   - **Skyrim SE (SKSE C++):** Dispatches native Papyrus `ShowGiftMenu` (`"gift"`) or `OpenInventory` (`"container"`).
   - **S.T.A.L.K.E.R. 2 (UE5):** Opens native trade/transfer panel for the target NPC.
2. **Closed-Loop Live Inventory Snapshot (`INV-3`):**
   - When the handover menu closes (`RE::MenuOpenCloseEvent` on `GiftMenu` / `ContainerMenu` in Skyrim SE), the game adapter snapshots the NPC's inventory and emits `GameEvent::NpcInventoryUpdated { npc_id, npc_name, items }` (`inventory:updated`).
   - `LivePerceptionStore` stores `my_inventory` per NPC and injects `[MY VERIFIED INVENTORY (INV-3): ...]` into the NPC's dialogue context & `plan_action` — so the NPC verifies real received items and cannot be lied to.
   - Delivered components remain in the NPC's inventory without mandatory deletion (`journal#1170`).

---

## 4. Game Adapter Contract (Skyrim SE vs S.T.A.L.K.E.R. 2)

| Adapter Responsibility | Skyrim SE (SKSE C++) | S.T.A.L.K.E.R. 2 (UE5) |
|---|---|---|
| **Visual Mapping** | `SkyrimArtifactVisualMapper` maps `template_id` → vanilla `Skyrim.esm` FormID (e.g., `staff_arcane_link` → `0x000BE121` non-hostile Staff). | `StalkerArtifactVisualMapper` maps `template_id` → UE5 item prototype ID (e.g., `radio_encrypted_link`, `pda_note`, `detector_echo`). |
| **Custom Spawn** | `AddObjectToContainer` + `ExtraTextDisplayData` (`no_random_enchantment = true` when `non_hostile`). | Spawn item instance into NPC inventory with custom display name & metadata tag `artifact_id`. |
| **Physical Handover** | `NotifyAnimationGraph("IdleGive")` + `RemoveItem` preserving `ExtraDataList*` into receiver. | Play handover montage + move item instance preserving `artifact_id` & display name. |
| **Attune / Mark Target** | Equipped staff short tap (`< 350ms`) reads `CrosshairPickData::target` → emits `GameEvent::ArtifactBoundTarget` (0 damage/aggro). | Equipped transceiver tap / line-trace actor → emits `GameEvent::ArtifactBoundTarget`. |
| **Hold-to-Talk Remote Mic** | Equipped staff hold (`>= 350ms`) triggers WinMM 16kHz PTT capture → `POST /api/dialogue/voice_audio?artifact_id=<id>`. | Equipped transceiver hold triggers mic capture → `POST /api/dialogue/voice_audio?artifact_id=<id>`. |
