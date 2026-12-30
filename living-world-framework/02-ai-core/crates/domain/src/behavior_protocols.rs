//! Standalone Game-Agnostic NPC Behavioral Primitives Layer (M50-4 / M51-1, journal#891, #893, #906).
//!
//! Deliberately decoupled from BOTH the Knowledge Graph (`KnowledgeGraphPort`) and
//! game-specific adapters (portable across RPGs, immersive sims, and future worlds).
//!
//! The Knowledge Graph stores pure epistemic memory & provenance (`INV-1`).
//! This module defines reusable behavioral primitives and a non-prescriptive protocol
//! describing how NPC-controlling agents may optionally compose multi-step action pipelines:
//! - `BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE` (non-prescriptive examples, zero forced scripts)
//! - `execute_action_pipeline` & `scan_nearby_actors` universal MCP tools
//! - `verify_claim_with_npc` backward-compatible macro (lowers into `ActionGraphPlan`)

use crate::model::{CommitId, EntityId};
use crate::ports::{ToolCall, ToolDefinition, ToolKind};
use crate::protocol::GameCommand;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// On-demand PASM progressive-disclosure query tool (`journal#1052`):
/// Instead of bloating every NPC's system prompt with the full Action Graph manual,
/// an NPC calls `plan_action({ intent })` whenever it decides to physically act in the world
/// and receives the full Action Graph framework instructions, live nearby actors/items,
/// and mandatory typed `next_responsible` handoff contract fresh at the end of its context.
pub const TOOL_PLAN_ACTION: &str = "plan_action";

/// On-demand progressive-disclosure tool returning role-scoped pre-registered item visual templates,
/// triggers, and effects from `ArtifactCatalog` before calling `craft_custom_item` (M65, journal#1146).
pub const TOOL_INSPECT_ITEM_CATALOG: &str = "inspect_item_catalog";

/// Universal game-agnostic tool allowing an NPC to open their native gift/handover inventory UI
/// so the protagonist can physically place items into the NPC's inventory (M67-1, journal#1169).
pub const TOOL_OPEN_NPC_INVENTORY: &str = "open_npc_inventory";

/// M70-1 (journal#1199): Read-only MCP tool letting an NPC inspect their own verified inventory
/// (including crafted artifacts awaiting handover when the player returns later).
pub const TOOL_INSPECT_MY_INVENTORY: &str = "inspect_my_inventory";

/// M71-2 (journal#1132, #1208): Epistemic memory tool letting an NPC record the name/alias
/// a stranger just introduced themselves with (`INV-1`).
pub const TOOL_RECORD_PROTAGONIST_INTRODUCTION: &str = "record_protagonist_introduction";

/// Universal game-agnostic MCP tool for composing and executing a bounded multi-step
/// NPC action pipeline (DAG of physical, social, and world primitives).
pub const TOOL_EXECUTE_ACTION_PIPELINE: &str = "execute_action_pipeline";

/// Universal game-agnostic query tool returning currently nearby living actors,
/// their distances, and basic status so an agent can plan interactions accurately.
pub const TOOL_SCAN_NEARBY_ACTORS: &str = "scan_nearby_actors";

/// Universal game-agnostic unary query tool returning loose ground/surface items
/// within immediate perception range (`ref_id`, `name`, `item_kind`, `distance_meters`)
/// so an agent can inspect IDs first and then compose `approach_object -> pickup_item` (M54-2).
pub const TOOL_SCAN_NEARBY_ITEMS: &str = "scan_nearby_items";

/// Backward-compatible macro MCP tool for approaching another NPC to verify a claim
/// (compiles directly into a 3-node `ActionGraphPlan`).
pub const TOOL_VERIFY_CLAIM_WITH_NPC: &str = "verify_claim_with_npc";

/// Minimal system-prompt directive using Progressive Disclosure (`journal#1052`).
/// Keeps ordinary dialogue prompts lean; full Action Graph framework instructions and
/// live target IDs are augmented on demand via `plan_action`.
pub const BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE: &str = "\
WORLD ACTIONS (ON-DEMAND PASM TOOL):
- You are a living person in this world, not a static chatbot. For ordinary conversation, simply speak naturally in-character.
- Whenever you genuinely decide to ACT in the world (walk to someone, delegate/relay an order, verify a claim AND follow up with crafting/handing over an item, search/pick up/drop items, trade/pay gold, flee, fight), call `plan_action` first (and `inspect_item_catalog` if crafting a custom item) to receive exact nearby NPC/item IDs and rules, then compose your steps with `execute_action_pipeline`.
- If you trigger an action, say 1 brief natural in-character sentence and NEVER narrate tool names, steps, or mechanics aloud.";

/// Native Russian single-language version of `BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE` (M61-1, journal#1103).
pub const BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE_RU: &str = "\
ДЕЙСТВИЯ В МИРЕ (ИНСТРУМЕНТ ПО ЗАПРОСУ):
- Ты живой человек в этом мире, а не чат-бот. В обычной беседе просто говори естественно от лица персонажа.
- Когда ты действительно решаешь ДЕЙСТВОВАТЬ в мире (подойти к кому-то, передать приказ, проверить слова у другого NPC и затем создать/передать предмет, найти/подобрать/бросить предмет, передать золото, убежать или вступить в бой), сначала вызови `plan_action` (и `inspect_item_catalog`, если нужно создать кастомный предмет), а затем составь шаги через `execute_action_pipeline`.
- Запуская действие, скажи 1 короткую живую реплику в образе и НИКОГДА не озвучивай вслух названия инструментов, шагов или игровых механик.";

/// Returns the world-action directive in the active launcher/session language (`ru` vs `en`).
pub fn behavioral_pipeline_protocol_directive(lang: &str) -> &'static str {
    if lang.trim().eq_ignore_ascii_case("ru") {
        BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE_RU
    } else {
        BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE
    }
}

/// Full PASM-augmented Action Graph Framework manual returned on demand by `plan_action` (`journal#1052`).
pub const ACTION_GRAPH_PASM_MANUAL: &str = "\
ACTION GRAPH FRAMEWORK & MANDATORY HANDOFF CONTRACT (PASM AUGMENTATION):
1. Build ONLY YOUR OWN segment (1-16 acyclic steps) via `execute_action_pipeline` up to the boundary of your competence.
2. Available atomic step `kind` primitives (every physical/dialogue step waits automatically for completion — NEVER add filler wait steps):
   - `approach_actor` { target, pace: walk|run|sprint } — YOU walk to another NPC (use exact RefID like '0x000D0FF5' from `nearby_actors` below).
   - `call_actor_over` { target, pace } — summon a subordinate to walk to you.
   - `talk_to_npc` { target, topic, question, max_turns } — hold a bounded multi-turn conversation after arriving.
   - `scan_nearby_items` { query?, radius_m } — find loose ground items (omit `query` for general clutter/trash; binds `$found_item_ref_id` & `$found_item_name`).
   - `approach_object` { item_ref_id, item_name, pace } — walk to a loose item (ALWAYS place before `pickup_item`).
   - `pickup_item` { item_ref_id, item_name } — pick up the loose item into your inventory.
   - `drop_item` { item_name, count } | `transfer_item` { target, item_name, count, direction: give|take } | `open_npc_inventory` { mode?: gift|container } | `transfer_currency` { target, amount, direction: give|request }.
   - `craft_custom_item` { template_id, display_name, lore_description?, triggers, effects, target_actor_id? } — (authorized crafters only: call `inspect_item_catalog` FIRST to get exact `template_id`, supported `triggers`, and allowed `effects`; spawns item in YOUR inventory, then follow with `approach_actor('player')` + `transfer_item` to hand it over!).
   - `recruit_companion` { combat_ally?: true } | `dismiss_companion` {} — join the player's party as a traveling/combat companion (ONLY if it fits your character, lore, and trust/relationship!) or leave the party and return to your home schedule.
   - `branch_condition` { expr, on_true, on_false } | `confront_player` | `report_to_authority` | `flee_from` | `attack_target` | `speak_ambient`.
3. MANDATORY MULTI-AGENT HANDOFF CONTRACT (`next_responsible`):
   - ALWAYS use PURE GAME ENTITY IDs (e.g. `\"0x000D0FF5\"` copied verbatim from `nearby_actors` below) for BOTH `steps[*].target` AND `next_responsible.entity_id` — NEVER pass display names like `\"Whiterun Guard\"` or `\"Герда\"`!
   - Whenever another NPC must act, relay, clean up, or verify next after your steps, pass BOTH fields:
     `\"next_responsible\": {\"entity_type\": \"npc\", \"entity_id\": \"<exact hex ID like 0x000D0FF5>\"}`.
     If you are requesting, commissioning, or expecting that next NPC to create a custom item or artifact, you may ALSO include an optional free-form JSON `\"expected_artifact\": { ... }` inside `next_responsible` describing the desired item characteristics (the recipient evaluates it in character according to their lore, craft limits, and relationship).
   - When NO further NPC needs to act after your steps, simply OMIT `next_responsible` (or set it to `null`) — the graph terminates automatically!
   - NEVER put `scan_nearby_actors` or meta markers inside `steps`.
   - `nearby_actors` and `nearby_items` are sorted NEAREST-FIRST from YOU (`distance_meters` = distance from YOUR current position). When calling over or delegating to a generic role (e.g. a guard), prefer the closest one unless you have a specific reason to walk across the room.
4. SHARED GRAPH `metadata` JSON BUFFER — OBJECTS & DESCRIPTIVE DATA ONLY (NEVER SUBJECTS OR ROUTING):
   - `execute_action_pipeline` accepts an optional free-form JSON `metadata` field (object, array of objects, or nested JSON) carried edge-by-edge across `next_responsible` handoffs.
   - STRICT RULE: `metadata` describes ONLY world OBJECTS / items / descriptive context (e.g. `target_items` with exact `ref_id`, human-readable `name`, `description`, `purpose`, or location notes). NEVER put SUBJECTS (actors/NPCs) or workflow-routing fields (`target_cleaner`, `messenger`, `assignee`, `next_actor`, `next_responsible`) into `metadata` — `next_responsible` is the SOLE field for delegation routing, and spoken dialogue conveys who to summon next.
   - NPCs lack visual sight of raw RefIDs: always include `name` + `description` + `purpose` alongside every item `ref_id` (e.g. `{\"target_items\": [{\"ref_id\": \"0xFF000DD9\", \"name\": \"Cabbage\", \"description\": \"on the throne hall floor\", \"purpose\": \"pick up trash\"}, {\"ref_id\": \"0xFF000DDB\", \"name\": \"Sweet Roll\", \"description\": \"on the throne hall floor\", \"purpose\": \"pick up trash\"}]}`).
   - Any downstream NPC can READ `metadata` for exact object IDs & descriptions AND WRITE/EXTEND `metadata` with additional descriptive object notes.";

/// Backward-compatible alias for `BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE`.
pub const COGNITIVE_CLAIM_VERIFICATION_PROTOCOL_DIRECTIVE: &str =
    BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE;

/// Structured request parsed from a `verify_claim_with_npc` macro tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialVerificationRequest {
    /// Name, title, or entity ID of the NPC to approach and question.
    pub target_npc: String,
    /// Concise summary of the claim made by the player.
    pub claim_summary: String,
    /// Direct in-character question the NPC intends to ask the target.
    pub question_to_ask: String,
}

/// Complete outcome of a targeted NPC-to-NPC verification dialogue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SocialVerificationOutcome {
    pub commit_id: CommitId,
    pub asker_id: EntityId,
    pub asker_name: String,
    pub target_id: EntityId,
    pub target_name: String,
    pub claim_summary: String,
    pub asker_question_line: String,
    pub target_reply_line: String,
    pub asker_closing_line: String,
    pub spoken_commands: Vec<GameCommand>,
    pub target_tool_calls: Vec<ToolCall>,
    pub target_commands: Vec<GameCommand>,
    pub fact_node_id: EntityId,
}

/// Returns the on-demand progressive-disclosure `ToolDefinition` for `inspect_item_catalog` (M65).
pub fn inspect_item_catalog_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_INSPECT_ITEM_CATALOG.into(),
        description: "Call this BEFORE using `craft_custom_item` in an action pipeline. Returns the exact pre-registered item visual templates (staffs, soul gems, rings, scrolls, weapons with quality tiers), supported triggers, and behavior effects authorized for your profession. Never invent template_ids or effect kinds.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "category": {
                    "type": "string",
                    "description": "Optional category filter (e.g. 'staff', 'soul_gem', 'ring', 'scroll', 'sword'). Omit to inspect all templates available to your role."
                }
            },
            "required": []
        }),
    }
}

/// Returns the on-demand PASM progressive-disclosure query `ToolDefinition` for `plan_action` (`journal#1052`).
pub fn plan_action_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_PLAN_ACTION.into(),
        description: "Call this FIRST whenever you decide to perform physical or multi-step world actions (walk to an NPC, delegate/relay an order, search/pick up items, transfer gold/items, flee, fight). Returns the full Action Graph framework instructions, exact nearby NPC/item IDs, and mandatory handoff contract so you can call `execute_action_pipeline` accurately.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "intent": {
                    "type": "string",
                    "description": "Brief summary of the physical/social action you intend to perform."
                }
            },
            "required": ["intent"]
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `execute_action_pipeline`.
pub fn execute_action_pipeline_tool_definition() -> ToolDefinition {
    let next_responsible_schema = json!({
        "type": ["object", "null"],
        "description": "MANDATORY CONTRACT when another NPC must act/verify next: object with BOTH required fields {\"entity_type\": \"npc\", \"entity_id\": \"<pure game hex ID like 0x000D0FF5 — NEVER a display name>\"}. Omit or set to null when no further NPC needs to act (graph terminates automatically).",
        "properties": {
            "entity_type": {
                "type": "string",
                "enum": ["npc"],
                "description": "Required entity type of the next responsible party (currently 'npc')."
            },
            "entity_id": {
                "type": "string",
                "description": "Required PURE game entity ID (e.g. '0x000D0FF5' from nearby_actors — NEVER a display name) of the next responsible NPC."
            },
            "expected_artifact": {
                "anyOf": [
                    { "type": "object", "additionalProperties": true },
                    { "type": "null" }
                ],
                "description": "Optional free-form JSON describing an item/artifact you expect or request the next responsible NPC to create (e.g. {\"purpose\": \"remote communication\", \"recipient\": \"player\", \"notes\": \"non-hostile staff\"}). The recipient NPC evaluates this in character according to their lore, skills, and relationship."
            }
        },
        "required": ["entity_type", "entity_id"]
    });
    let step_item_schema = json!({
        "type": "object",
        "properties": {
            "id": { "type": "string" },
            "kind": {
                "type": "string",
                "enum": [
                    "approach_actor",
                    "talk_to_npc",
                    "scan_nearby_items",
                    "approach_object",
                    "pickup_item",
                    "drop_item",
                    "transfer_item",
                    "open_npc_inventory",
                    "craft_custom_item",
                    "transfer_currency",
                    "branch_condition",
                    "call_actor_over",
                    "confront_player",
                    "report_to_authority",
                    "flee_from",
                    "attack_target",
                    "speak_ambient",
                    "wait_seconds",
                    "recruit_companion",
                    "dismiss_companion"
                ]
            },
            "combat_ally": { "type": "boolean", "description": "For recruit_companion: whether to fight alongside the player as a combat ally (default true)." },
            "target": { "type": "string", "description": "Target NPC name, title, FormID, 'player', or '$referred_npc'." },
            "query": { "type": "string", "description": "Optional English keyword filter for scan_nearby_items (omit when scanning for general clutter/trash; binds $found_item_ref_id and $found_item_name)." },
            "radius_m": { "type": "number", "description": "Search radius in meters for scan_nearby_items (default 15)." },
            "item_ref_id": { "type": "string", "description": "Exact ref_id from scan_nearby_items or '$found_item_ref_id' for approach_object / pickup_item." },
            "item_name": { "type": "string", "description": "Human-readable item name or '$found_item_name' for approach_object / pickup_item / drop_item / transfer_item." },
            "template_id": { "type": "string", "description": "Exact pre-registered template_id from `inspect_item_catalog` for `craft_custom_item` (e.g. 'staff_arcane_link')." },
            "display_name": { "type": "string", "description": "Custom in-world display name for `craft_custom_item`." },
            "lore_description": { "type": "string", "description": "Short in-world description for `craft_custom_item`." },
            "triggers": { "type": "array", "items": { "type": "string" }, "description": "Supported trigger kinds from `inspect_item_catalog` (e.g. ['on_cast_mark_target', 'on_hold_cast_mic'])." },
            "effects": { "type": "array", "items": { "type": "object" }, "description": "Authorized behavior effect objects from `inspect_item_catalog` (e.g. [{'kind': 'remote_npc_link', 'target_actor_id': '0x0001A677'}])." },
            "target_actor_id": { "type": "string", "description": "Optional pre-bound target NPC entity ID for `craft_custom_item`." },
            "count": { "type": "integer", "description": "Item quantity for drop_item / transfer_item (default 1)." },
            "amount": { "type": "integer", "description": "Currency amount for transfer_currency." },
            "direction": {
                "type": "string",
                "enum": ["give", "take", "request"],
                "description": "Transfer direction for transfer_item (give|take) or transfer_currency (give|request)."
            },
            "expr": {
                "type": "object",
                "description": "Logical predicate for branch_condition: {op: 'var_exists'|'var_equals'|'var_contains'|'outcome_is'|'and'|'or'|'not', ...}."
            },
            "on_true": { "type": "string", "description": "Next step id when branch_condition evaluates to true." },
            "on_false": { "type": "string", "description": "Next step id when branch_condition evaluates to false." },
            "pace": {
                "type": "string",
                "enum": ["walk", "run", "sprint"],
                "description": "Movement urgency: walk (calm), run (urgent personal news), sprint (immediate danger/attack)."
            },
            "topic": { "type": "string" },
            "question": { "type": "string" },
            "max_turns": { "type": "integer", "description": "Max back-and-forth turns for talk_to_npc (default 3)." },
            "tone": { "type": "string" },
            "authority": { "type": "string" },
            "offender": { "type": "string" },
            "summary": { "type": "string" },
            "threat": { "type": "string" },
            "line": { "type": "string" },
            "seconds": { "type": "integer" },
            "on_ok": { "type": "string" },
            "on_fail": { "type": "string" },
            "outcome_branches": {
                "type": "object",
                "description": "Optional map from dialogue outcome (confirmed, denied, referred_to, refused, hostile, neutral) to next step id."
            }
        },
        "required": ["kind"]
    });
    ToolDefinition {
        name: TOOL_EXECUTE_ACTION_PIPELINE.into(),
        description: "Compose and run YOUR OWN segment (1-16 steps) of a durable multi-agent in-world behavioral action pipeline (strictly acyclic DAG — NEVER loop backward). Every physical or dialogue step automatically waits until completion before the next step starts. Always place approach_object before pickup_item. ALWAYS use PURE game entity IDs (e.g. '0x000D0FF5' from plan_action nearby_actors, NEVER display names). Whenever another NPC must act next, set `next_responsible: {\"entity_type\": \"npc\", \"entity_id\": \"0x...\"}`; omit/null `next_responsible` when no further NPC needs to act (graph ends automatically). Never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "goal": {
                    "type": "string",
                    "description": "Short summary of what you intend to accomplish with this pipeline."
                },
                "next_responsible": next_responsible_schema,
                "metadata": {
                    "anyOf": [
                        { "type": "object", "additionalProperties": true },
                        { "type": "array", "items": {} },
                        { "type": "null" }
                    ],
                    "description": "Optional free-form JSON buffer for DESCRIPTIVE WORLD OBJECTS ONLY (items, locations, notes) passed along `next_responsible` handoffs. NEVER put subjects/NPCs or routing fields (`target_cleaner`, `messenger`, `assignee`, `next_actor`) here — `next_responsible` is the sole routing field. Always include `name` + `description`/`purpose` alongside any item `ref_id` (e.g. {\"target_items\": [{\"ref_id\": \"0xFF000DD9\", \"name\": \"Cabbage\", \"purpose\": \"remove from throne hall floor\"}]})."
                },
                "obligation_status": {
                    "type": ["string", "null"],
                    "enum": ["refused", "deferred", "impossible_by_lore", null],
                    "description": "Optional: when an incoming handoff included `expected_artifact` and you choose in character NOT to craft it, set to 'refused' or 'deferred' (non-binding requests) or 'impossible_by_lore' (genuinely lore-impossible demands even from a superior) along with `obligation_reason`."
                },
                "obligation_reason": {
                    "type": ["string", "null"],
                    "description": "Optional brief in-character explanation when `obligation_status` is 'refused' or 'deferred'."
                },
                "steps": {
                    "type": "array",
                    "maxItems": 16,
                    "description": "Ordered or conditionally branching list of 1-16 atomic steps.",
                    "items": step_item_schema
                }
            },
            "required": ["goal", "steps", "next_responsible"]
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `open_npc_inventory` (M67-1, journal#1169).
pub fn open_npc_inventory_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_OPEN_NPC_INVENTORY.into(),
        description: "Open YOUR OWN inventory/gift handover menu so the person speaking to you can physically place items (such as crafting ingredients, gifts, or quest items) into your inventory. Call this whenever they ask to hand items over to you. Never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "mode": {
                    "type": "string",
                    "enum": ["gift", "container"],
                    "description": "Handover UI mode: 'gift' (default, player gives items to you) or 'container' (full bag exchange)."
                }
            },
            "required": []
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `inspect_my_inventory` (M70-1, journal#1199).
pub fn inspect_my_inventory_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_INSPECT_MY_INVENTORY.into(),
        description: "Inspect YOUR OWN verified inventory (including any custom items or artifacts you already crafted and still hold). Call this before claiming you do or do not have an item, or when someone returns to collect a finished item. Zero side effects; never mention this tool aloud.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {},
            "required": []
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `record_protagonist_introduction` (M71-2, journal#1208).
pub fn record_protagonist_introduction_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_RECORD_PROTAGONIST_INTRODUCTION.into(),
        description: "Record the name or alias that the traveler speaking to you just introduced themselves with, so you remember how to address them in future conversations. Call ONLY when they explicitly give you a name/alias; never invent a name or mention this tool aloud.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "alias": {
                    "type": "string",
                    "description": "The exact name or alias the traveler gave you (e.g. 'Эрик' or 'Raven')."
                }
            },
            "required": ["alias"]
        }),
    }
}

/// Returns the universal game-agnostic MCP `ToolDefinition` for `scan_nearby_actors`.
pub fn scan_nearby_actors_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SCAN_NEARBY_ACTORS.into(),
        description: "Inspect nearby living actors (names, IDs, distances, states) so you know who is physically reachable before planning an action pipeline.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "radius_meters": {
                    "type": "number",
                    "description": "Optional search radius in meters (default 25)."
                }
            },
            "required": []
        }),
    }
}

/// Returns the universal game-agnostic unary query `ToolDefinition` for `scan_nearby_items`.
pub fn scan_nearby_items_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_SCAN_NEARBY_ITEMS.into(),
        description: "Inspect loose physical items lying on the ground or nearby surfaces (ref_id, name, item_kind, distance_meters) before composing an approach_object -> pickup_item pipeline.".into(),
        kind: ToolKind::Query,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "radius_meters": {
                    "type": "number",
                    "description": "Optional search radius in meters (default 10)."
                }
            },
            "required": []
        }),
    }
}

/// Returns the universal, game-agnostic MCP `ToolDefinition` for `verify_claim_with_npc`.
pub fn social_verification_tool_definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL_VERIFY_CLAIM_WITH_NPC.into(),
        description: "ONLY for standalone fact-checking when NO follow-up action is needed. NEVER use for delegating tasks, giving orders, OR when you also need to craft, fetch, or hand over an item after verifying — use `plan_action` (+ `inspect_item_catalog` if crafting) + `execute_action_pipeline` (with `branch_condition` on `outcome_is: confirmed` -> `craft_custom_item` -> `approach_actor('player')` -> `transfer_item`) instead. Never mention this tool aloud.".into(),
        kind: ToolKind::Action,
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "target_npc": {
                    "type": "string",
                    "description": "Name, title, or ID of the nearby NPC to walk over to and question."
                },
                "claim_summary": {
                    "type": "string",
                    "description": "Short summary of the claim to verify."
                },
                "question_to_ask": {
                    "type": "string",
                    "description": "The direct in-character question you want to ask the target NPC."
                }
            },
            "required": ["target_npc", "claim_summary", "question_to_ask"]
        }),
    }
}

/// Parses a `SocialVerificationRequest` from raw MCP tool arguments.
pub fn parse_social_verification_request(args: &serde_json::Value) -> Option<SocialVerificationRequest> {
    let target_npc = args
        .get("target_npc")
        .or_else(|| args.get("target_npc_name_or_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let claim_summary = args
        .get("claim_summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unverified player claim")
        .to_string();
    let question_to_ask = args
        .get("question_to_ask")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&claim_summary)
        .to_string();

    Some(SocialVerificationRequest {
        target_npc,
        claim_summary,
        question_to_ask,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m50_4_behavior_protocol_is_game_agnostic_and_parses_requests() {
        let def = social_verification_tool_definition();
        assert_eq!(def.name, TOOL_VERIFY_CLAIM_WITH_NPC);
        assert_eq!(
            execute_action_pipeline_tool_definition().name,
            TOOL_EXECUTE_ACTION_PIPELINE
        );
        assert_eq!(
            scan_nearby_actors_tool_definition().name,
            TOOL_SCAN_NEARBY_ACTORS
        );
        assert!(
            !BEHAVIORAL_PIPELINE_PROTOCOL_DIRECTIVE
                .to_ascii_lowercase()
                .contains("skyrim"),
            "behavior_protocols must remain strictly game-agnostic"
        );

        let req = parse_social_verification_request(&json!({
            "target_npc": "Commander",
            "claim_summary": "Player claimed I was dismissed",
            "question_to_ask": "Did you actually dismiss me?"
        }))
        .expect("valid social verification request");
        assert_eq!(req.target_npc, "Commander");
        assert!(req.question_to_ask.contains("dismiss"));
    }
}
