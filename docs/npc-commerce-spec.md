# NPC-to-NPC Commerce, Bargaining & Real-Balance Currency Transfers (`M79`, `journal#1163`)

## 1. Product Goal (100% Game-Agnostic)
NPCs in a living world must be able to negotiate prices, request funding/payment for crafting or services, and transfer real currency to **each other** (not only to/from the protagonist) — with **zero infinite NPC money (`INV-3`)** and **full NPC agency (`journal#1141`)**.

Examples:
- A court artificer requesting funding from a ruler before crafting a custom communication artifact.
- A citizen commissioning a blacksmith/technician, who quotes a price (*"100 gold / 2,000 coupons up front"*); the client checks their real inventory balance (`inspect_my_inventory`), pays via `transfer_currency(direction="give")`, or bargains/refuses if short on coin.

## 2. Core AI Layer Contract (`living-world-framework`)
- **Action Graph Node (`domain::ActionKind::TransferCurrency`):**
  - `direction: Give` (NPC → NPC):
    1. Resolves target actor via `resolve_verification_target_npc(target, actor_id)`.
    2. Dispatches `GameCommand::TransferCurrency { request_id, npc_id, amount, direction: "npc_to_npc:<target_id>" }`.
    3. **Closed-Loop `INV-3` Gate:** When a game client is connected, awaits `GameEvent::CommandAck` (`command == "transfer_currency"`, 10s timeout).
       - `success == true` → `ActionStepResult::Ok` (follows `on_ok`), emits `commerce:npc_currency_transfer { ok: true }`.
       - `success == false` (e.g. `insufficient_funds`) → `ActionStepResult::Failed` (routes cleanly to `on_fail` so the NPC can bargain, borrow, or abort), emits `commerce:npc_currency_transfer { ok: false, reason }`.
  - `direction: Request | Take` (NPC → NPC):
    - **Agency-Preserving (`journal#1141`):** NEVER silently removes another NPC's currency.
    - Writes `currency_request: { requester_npc_id, payer_npc_id, amount, status: "pending_negotiation" }` into shared Action Graph `metadata` and emits `commerce:npc_payment_requested`.
    - Target NPC decides in-character (via `TalkToNpc` / handoff) whether to pay, counter-offer, or refuse.
- **Prompt Guidance (`domain::NPC_COMMERCE_AND_BARGAINING_DIRECTIVE`):** Instructs NPCs to verify their own carried balance via `inspect_my_inventory` before committing to payments.

## 3. Game Engine Adapter Mapping

| Engine / Game | Currency Representation | Real Balance Gate (`INV-3`) |
| :--- | :--- | :--- |
| **Skyrim SE (SKSE64)** | `Gold001` (`0x0000000F`) | `npc->GetInventoryCounts` for `Gold001`; if `owned < amount`, return `SendCommandAck(false, ..., {"reason":"insufficient_funds","owned":...,"required":...})` before `RemoveItem(..., targetNpc)`. |
| **S.T.A.L.K.E.R. 2 (UE5)** | Coupons (`K`) | Query actor wallet/inventory coupon balance; reject with `insufficient_funds` ACK if balance < amount before transferring coupons between stalker actors. |
| **Generic RPG / Sim** | Any fungible currency item or integer wallet | Check sender balance >= amount atomically on main/game thread; ACK `success: false` with `insufficient_funds` on shortfall. |
