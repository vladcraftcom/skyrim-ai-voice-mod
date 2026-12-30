use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

const DEFAULT_SKYRIM_DIR: &str =
    r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition";
const DEFAULT_SIDECAR_DASHBOARD: &str = "http://127.0.0.1:17421";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

fn skyrim_dir() -> PathBuf {
    std::env::var("SKYRIM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_SKYRIM_DIR))
}

fn sidecar_base_url() -> String {
    std::env::var("SIDECAR_DASHBOARD_URL")
        .unwrap_or_else(|_| DEFAULT_SIDECAR_DASHBOARD.to_string())
}

fn saves_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("SKYRIM_SAVES_DIR") {
        return PathBuf::from(custom);
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join("Documents")
        .join("My Games")
        .join("Skyrim Special Edition")
        .join("Saves")
}

fn skse_debug_log_path() -> PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join("Documents")
        .join("My Games")
        .join("Skyrim Special Edition")
        .join("SKSE")
        .join("SkyrimAIVoiceMod_debug.txt")
}

fn list_skyrim_saves(limit: usize) -> Value {
    let dir = saves_dir();
    let mut entries: Vec<(std::time::SystemTime, String, u64)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("ess"))
                == Some(true)
                && let Ok(meta) = entry.metadata()
            {
                let modified = meta
                    .modified()
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                entries.push((modified, name, meta.len()));
            }
        }
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    entries.truncate(limit.clamp(1, 100));
    let list: Vec<Value> = entries
        .into_iter()
        .map(|(_, name, bytes)| {
            let stem = name.strip_suffix(".ess").unwrap_or(&name).to_string();
            json!({ "file_name": name, "save_name": stem, "bytes": bytes })
        })
        .collect();
    json!({
        "saves_dir": dir.to_string_lossy(),
        "count": list.len(),
        "saves": list
    })
}

fn is_skyrim_running() -> (bool, String) {
    let out = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq SkyrimSE.exe", "/NH"])
        .output();
    match out {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            let running = text.contains("SkyrimSE.exe");
            (running, text.trim().to_string())
        }
        Err(e) => (false, format!("tasklist error: {e}")),
    }
}

fn read_log_tail(lines: usize) -> Vec<String> {
    let path = skse_debug_log_path();
    let Ok(content) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let all: Vec<String> = content.lines().map(|l| l.to_string()).collect();
    let start = all.len().saturating_sub(lines.clamp(1, 200));
    all[start..].to_vec()
}

fn tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "skyrim_launch",
                "description": "Launch Skyrim SE via skse64_loader.exe and optionally wait for SKSE WebSocket connection to sidecar.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "wait_ws_secs": { "type": "integer", "description": "Max seconds to wait for SKSE WS connection (default 25, 0 = do not wait)." }
                    }
                }
            },
            {
                "name": "skyrim_stop",
                "description": "Cleanly stop SkyrimSE.exe so SKSE plugin DLLs can be rebuilt and reinstalled.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "skyrim_status",
                "description": "Inspect SkyrimSE.exe process state, sidecar WS client count, recent CommandAcks, and SKSE debug log tail.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "log_lines": { "type": "integer", "description": "Number of SKSE debug log tail lines (default 20)." }
                    }
                }
            },
            {
                "name": "skyrim_list_saves",
                "description": "List available Skyrim SE .ess save files sorted newest-first.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": { "type": "integer", "description": "Max saves to return (default 20)." }
                    }
                }
            },
            {
                "name": "skyrim_load_save",
                "description": "Programmatically load a Skyrim .ess save in the running game via SKSE BGSSaveLoadManager::Load.",
                "inputSchema": {
                    "type": "object",
                    "required": ["save_name"],
                    "properties": {
                        "save_name": { "type": "string", "description": "Save filename (with or without .ess)." },
                        "timeout_ms": { "type": "integer", "description": "Ack wait timeout in ms (default 8000)." }
                    }
                }
            },
            {
                "name": "close_game_menu",
                "description": "Natively close an open Skyrim SE UI menu (e.g. GiftMenu, ContainerMenu, TweenMenu, InventoryMenu, MessageBoxMenu, or 'all_overlays') via SKSE UIMessageQueue::AddMessage(kHide) without synthetic keyboard input (M70).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "menu_name": { "type": "string", "description": "Skyrim menu name or 'all_overlays' (default)." },
                        "timeout_ms": { "type": "integer", "description": "Ack wait timeout in ms (default 5000)." }
                    }
                }
            },
            {
                "name": "skyrim_exec_command",
                "description": "Push any GameCommand JSON to the connected Skyrim SKSE plugin via sidecar /api/dev/command.",
                "inputSchema": {
                    "type": "object",
                    "required": ["command"],
                    "properties": {
                        "command": { "type": "object", "description": "Serialized GameCommand JSON ({type, payload})." },
                        "wait_request_id": { "type": "string", "description": "Optional request_id to wait for matching CommandAck." },
                        "timeout_ms": { "type": "integer", "description": "Ack wait timeout in ms (default 5000)." }
                    }
                }
            },
            {
                "name": "skyrim_spawn_actor",
                "description": "Spawn an actor in-world near player or target actor via TESDataHandler::CreateReferenceAtLocation.",
                "inputSchema": {
                    "type": "object",
                    "required": ["base_form_id"],
                    "properties": {
                        "base_form_id": { "type": "string", "description": "Hex FormID of base TESNPC/TESBoundObject (e.g. 0x00023AB8)." },
                        "near_actor_id": { "type": "string", "description": "Anchor actor FormID or 'player' (default 'player')." },
                        "distance_meters": { "type": "number", "description": "Spawn distance in front of anchor (default 5.0)." },
                        "count": { "type": "integer", "description": "Count to spawn (default 1)." },
                        "hostile": { "type": "boolean", "description": "If true, immediately starts combat with player." },
                        "custom_name": { "type": "string", "description": "Optional display name override." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_spawn_item",
                "description": "Spawn an item into an actor's inventory (AddObjectToContainer) or into the world (CreateReferenceAtLocation).",
                "inputSchema": {
                    "type": "object",
                    "required": ["base_form_id"],
                    "properties": {
                        "base_form_id": { "type": "string", "description": "Hex FormID of TESBoundObject item (e.g. 0x00064B3D Sweetroll, 0x0000000F Gold)." },
                        "target_actor_id": { "type": "string", "description": "If set ('player' or '0x...'), adds directly to inventory; else spawns in world." },
                        "near_actor_id": { "type": "string", "description": "Anchor for world spawn (default 'player')." },
                        "count": { "type": "integer", "description": "Quantity (default 1)." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_spawn_courier",
                "description": "Trigger Skyrim's vanilla WICourier ('I've been looking for you...') to deliver a custom note to the player.",
                "inputSchema": {
                    "type": "object",
                    "required": ["title", "body"],
                    "properties": {
                        "quest_id": { "type": "string", "description": "Quest ID label (default 'courier_test')." },
                        "sender": { "type": "string", "description": "Sender NPC name (default 'A Friend')." },
                        "title": { "type": "string", "description": "Note title." },
                        "body": { "type": "string", "description": "Note body text." },
                        "target_location_id": { "type": "string", "description": "Target location (default 'whiterun')." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_transfer_gold",
                "description": "Transfer gold between an NPC and the player (npc_to_player or player_to_npc) with native HUD notification.",
                "inputSchema": {
                    "type": "object",
                    "required": ["amount"],
                    "properties": {
                        "npc_id": { "type": "string", "description": "NPC FormID hex (default '0x0001A66A')." },
                        "npc_name": { "type": "string", "description": "NPC display name for HUD banner (default 'NPC')." },
                        "amount": { "type": "integer", "description": "Gold amount (> 0)." },
                        "direction": { "type": "string", "description": "'npc_to_player' (default) or 'player_to_npc'." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_request_consent",
                "description": "Open a native Skyrim modal MessageBoxMenu asking the player for consent to give gold or an item to an NPC.",
                "inputSchema": {
                    "type": "object",
                    "required": ["prompt", "amount"],
                    "properties": {
                        "npc_id": { "type": "string", "description": "NPC FormID hex (default '0x0001A66A')." },
                        "npc_name": { "type": "string", "description": "NPC display name." },
                        "prompt": { "type": "string", "description": "Modal dialog text shown to the player." },
                        "item_form_id": { "type": "string", "description": "Item FormID hex (default '0x0000000F' Gold001)." },
                        "amount": { "type": "integer", "description": "Quantity requested." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_start_template_quest",
                "description": "Start a portable template-based dynamic quest (kill_target, steal_item, persuade_npc, fetch_item, deliver_note), spawning world targets and tracking completion reactively.",
                "inputSchema": {
                    "type": "object",
                    "required": ["giver_npc_id", "giver_name", "title", "template"],
                    "properties": {
                        "giver_npc_id": { "type": "string", "description": "Quest giver NPC FormID hex." },
                        "giver_name": { "type": "string", "description": "Quest giver display name." },
                        "title": { "type": "string", "description": "Quest title." },
                        "description": { "type": "string", "description": "Quest lore description." },
                        "reward_gold": { "type": "integer", "description": "Gold reward on completion." },
                        "template": { "type": "object", "description": "QuestTemplateKind JSON ({kind: 'kill_target'|'steal_item'|'persuade_npc'|'fetch_item'|'deliver_note', ...})." },
                        "timeout_ms": { "type": "integer", "description": "Spawn ack wait timeout in ms (default 8000)." }
                    }
                }
            },
            {
                "name": "skyrim_list_template_quests",
                "description": "List active and completed template quests in the sidecar QuestTemplateEngine.",
                "inputSchema": { "type": "object", "properties": {} }
            },
            {
                "name": "skyrim_look_at",
                "description": "Physically turn an NPC toward a target actor ('player' or FormID hex) or relative yaw angle via TESObjectREFR::SetAngle.",
                "inputSchema": {
                    "type": "object",
                    "required": ["npc_id"],
                    "properties": {
                        "npc_id": { "type": "string", "description": "NPC FormID hex to turn (e.g. 0x0001A66A Amren)." },
                        "target_actor_id": { "type": "string", "description": "Target actor FormID hex or 'player'." },
                        "angle_offset_deg": { "type": "number", "description": "Relative yaw offset in degrees if target_actor_id is omitted." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_teleport",
                "description": "Teleport the player to a Skyrim settlement/cell (e.g. whiterun, riften, riverwood, solitude, windhelm, markarth).",
                "inputSchema": {
                    "type": "object",
                    "required": ["location_id"],
                    "properties": {
                        "location_id": { "type": "string", "description": "Settlement ID or Skyrim cell EditorID." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 10000)." }
                    }
                }
            },
            {
                "name": "skyrim_move_npc",
                "description": "Move an existing named NPC directly in front of the player via MoveTo + SetPosition.",
                "inputSchema": {
                    "type": "object",
                    "required": ["npc_id"],
                    "properties": {
                        "npc_id": { "type": "string", "description": "NPC FormID hex (e.g. 0x0001A66A Amren)." },
                        "distance_meters": { "type": "number", "description": "Meters in front of player (default 3.0)." },
                        "timeout_ms": { "type": "integer", "description": "Ack timeout in ms (default 6000)." }
                    }
                }
            },
            {
                "name": "skyrim_spawn_custom_item",
                "description": "Runtime-instantiate a custom legendary Skyrim item with custom display name and boosted temper/damage via ExtraTextDisplayData + ExtraHealth (M15-2).",
                "inputSchema": {
                    "type": "object",
                    "required": ["base_form_id", "custom_name"],
                    "properties": {
                        "base_form_id": { "type": "string", "description": "Hex FormID of base Skyrim item (e.g. 0x0009F25D Skyforge Steel Sword)." },
                        "custom_name": { "type": "string", "description": "Custom legendary display name." },
                        "lore_description": { "type": "string" },
                        "temper_health_mult": { "type": "number", "description": "Boosted temper multiplier (default 1.6)." },
                        "target_actor_id": { "type": "string", "description": "'player' or NPC FormID hex; omit to spawn in world near player." },
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_spawn_skirmish",
                "description": "Spawn a live multi-sided Skyrim battle/skirmish (e.g. Orcs vs Frost Trolls, Imperials vs Stormcloaks) on navmesh with mutual StartCombat (M17-2).",
                "inputSchema": {
                    "type": "object",
                    "required": ["side_a_base_form_id", "side_b_base_form_id"],
                    "properties": {
                        "side_a_base_form_id": { "type": "string", "description": "Hex FormID for Side A (e.g. 0x00039D2E Orc Warrior)." },
                        "side_a_count": { "type": "integer", "description": "Number of Side A fighters (1..5, default 2)." },
                        "side_a_label": { "type": "string" },
                        "side_b_base_form_id": { "type": "string", "description": "Hex FormID for Side B (e.g. 0x00023ABB Frost Troll)." },
                        "side_b_count": { "type": "integer", "description": "Number of Side B fighters (1..5, default 2)." },
                        "side_b_label": { "type": "string" },
                        "distance_meters": { "type": "number", "description": "Distance ahead of player (default 14.0)." },
                        "summary": { "type": "string" },
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_execute_director_scenario",
                "description": "Submit a composite ScenarioDirectiveRequest (courier letter, custom items, NPCs, skirmish) to POST /api/director/scenario with location-aware deferred materialization (M17-2).",
                "inputSchema": {
                    "type": "object",
                    "required": ["location_id", "summary", "directives"],
                    "properties": {
                        "scenario_id": { "type": "string" },
                        "location_id": { "type": "string" },
                        "location_name": { "type": "string" },
                        "summary": { "type": "string" },
                        "directives": { "type": "array", "items": { "type": "object" } }
                    }
                }
            },
            {
                "name": "skyrim_trigger_world_consequence",
                "description": "Trigger a cascading WorldConsequenceOrchestrator plan (KG aftermath + vanilla Skyrim Courier contract + runtime custom legendary item, M15-2).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "template_id": { "type": "string", "description": "Optional template id (e.g. legendary_blade_forged, stolen_heirloom_bounty, ancient_relic_unearthed)." },
                        "target_actor_id": { "type": "string", "description": "Optional override actor ('player' or NPC FormID) for the custom item." }
                    }
                }
            },
            {
                "name": "skyrim_set_god_mode",
                "description": "Enable or disable Skyrim God Mode (tgm) for safe autonomous E2E combat testing.",
                "inputSchema": {
                    "type": "object",
                    "required": ["enabled"],
                    "properties": {
                        "enabled": { "type": "boolean" },
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_set_player_state",
                "description": "Programmatically set player weapon_drawn and/or sneaking state to test live perception & triggers.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "weapon_drawn": { "type": "boolean" },
                        "sneaking": { "type": "boolean" },
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_attack_npc",
                "description": "Deal controlled damage or kill a target NPC on the main thread so organic TESHitEvent/TESDeathEvent + WitnessResolver fire.",
                "inputSchema": {
                    "type": "object",
                    "required": ["target_id"],
                    "properties": {
                        "target_id": { "type": "string", "description": "Target NPC FormID hex." },
                        "kill": { "type": "boolean", "description": "If true, kills target immediately (default false)." },
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_query_state",
                "description": "Query live Skyrim player location, cell, coordinates, god_mode, weapon_drawn, sneaking, and up to 10 nearby NPCs.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "timeout_ms": { "type": "integer" }
                    }
                }
            },
            {
                "name": "skyrim_speak_to_npc",
                "description": "Send a text utterance from the player to an NPC via POST /api/sim/utterance and return the full LLM reply, PASM tool calls, and KG commit.",
                "inputSchema": {
                    "type": "object",
                    "required": ["npc_id", "text"],
                    "properties": {
                        "npc_id": { "type": "string" },
                        "text": { "type": "string" },
                        "location_id": { "type": "string" }
                    }
                }
            }
        ]
    })
}

async fn call_tool(name: &str, args: &Value, http: &reqwest::Client) -> Value {
    match name {
        "skyrim_list_saves" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
            list_skyrim_saves(limit)
        }
        "skyrim_status" => {
            let log_lines = args.get("log_lines").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
            let (running, proc_info) = is_skyrim_running();
            let dev_status = http
                .get(format!("{}/api/dev/status", sidecar_base_url()))
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await
                .ok();
            let sidecar_json = match dev_status {
                Some(resp) => resp.json::<Value>().await.unwrap_or_else(|_| json!(null)),
                None => json!({ "error": "sidecar unreachable" }),
            };
            json!({
                "skyrim_running": running,
                "process_info": proc_info,
                "sidecar": sidecar_json,
                "skse_log_tail": read_log_tail(log_lines),
            })
        }
        "skyrim_launch" => {
            let (already_running, _) = is_skyrim_running();
            if !already_running {
                let dir = skyrim_dir();
                let loader = dir.join("skse64_loader.exe");
                if !loader.exists() {
                    return json!({ "ok": false, "error": format!("skse64_loader.exe not found at {}", loader.display()) });
                }
                // Launch via Win32_Process.Create (WMI) so SkyrimSE.exe gets the exact Skyrim
                // WorkingDirectory (required by Address Library) AND runs outside any CLI/MCP job object.
                let ps_cmd = format!(
                    "Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{ CommandLine = '\"{}\"'; CurrentDirectory = '{}' }} | Out-Null",
                    loader.display(),
                    dir.display()
                );
                if let Err(e) = Command::new("powershell")
                    .args(["-NoProfile", "-Command", &ps_cmd])
                    .status()
                {
                    return json!({ "ok": false, "error": format!("failed to spawn skse64_loader.exe via Win32_Process: {e}") });
                }
            }
            let wait_secs = args
                .get("wait_ws_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(25);
            let mut ws_connected = false;
            if wait_secs > 0 {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait_secs);
                while tokio::time::Instant::now() < deadline {
                    if let Ok(resp) = http
                        .get(format!("{}/api/dev/status", sidecar_base_url()))
                        .timeout(std::time::Duration::from_secs(2))
                        .send()
                        .await
                        && let Ok(v) = resp.json::<Value>().await
                        && v.get("connected_ws_clients").and_then(|c| c.as_u64()).unwrap_or(0) > 0
                    {
                        ws_connected = true;
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
            let (running, _) = is_skyrim_running();
            json!({
                "ok": true,
                "already_running": already_running,
                "skyrim_running": running,
                "ws_connected": ws_connected
            })
        }
        "skyrim_stop" => {
            let out = Command::new("taskkill")
                .args(["/IM", "SkyrimSE.exe", "/F"])
                .output();
            match out {
                Ok(o) => json!({
                    "ok": true,
                    "exit_code": o.status.code(),
                    "stdout": String::from_utf8_lossy(&o.stdout).trim(),
                    "stderr": String::from_utf8_lossy(&o.stderr).trim()
                }),
                Err(e) => json!({ "ok": false, "error": format!("taskkill failed: {e}") }),
            }
        }
        "skyrim_load_save" => {
            let Some(save_name) = args.get("save_name").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing save_name" });
            };
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(8000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "load_save",
                    "payload": {
                        "request_id": request_id,
                        "save_name": save_name
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "close_game_menu" => {
            let menu_name = args
                .get("menu_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("all_overlays");
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(5000);
            let request_id = format!("req_close_menu_{}", &Uuid::new_v4().simple().to_string()[..8]);
            let body = json!({
                "command": {
                    "type": "close_menu",
                    "payload": {
                        "request_id": request_id,
                        "menu_name": menu_name
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_exec_command" => {
            let Some(command) = args.get("command") else {
                return json!({ "ok": false, "error": "missing command" });
            };
            let wait_request_id = args.get("wait_request_id").and_then(|v| v.as_str());
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(5000);
            let body = json!({
                "command": command,
                "wait_request_id": wait_request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_spawn_actor" => {
            let Some(base_form_id) = args.get("base_form_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing base_form_id" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "spawn_actor",
                    "payload": {
                        "request_id": request_id,
                        "base_form_id": base_form_id,
                        "near_actor_id": args.get("near_actor_id").and_then(|v| v.as_str()).unwrap_or("player"),
                        "distance_meters": args.get("distance_meters").and_then(|v| v.as_f64()).unwrap_or(5.0),
                        "count": args.get("count").and_then(|v| v.as_u64()).unwrap_or(1),
                        "hostile": args.get("hostile").and_then(|v| v.as_bool()).unwrap_or(false),
                        "custom_name": args.get("custom_name").and_then(|v| v.as_str())
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_spawn_item" => {
            let Some(base_form_id) = args.get("base_form_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing base_form_id" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "spawn_item",
                    "payload": {
                        "request_id": request_id,
                        "base_form_id": base_form_id,
                        "target_actor_id": args.get("target_actor_id").and_then(|v| v.as_str()),
                        "near_actor_id": args.get("near_actor_id").and_then(|v| v.as_str()).unwrap_or("player"),
                        "count": args.get("count").and_then(|v| v.as_u64()).unwrap_or(1)
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_spawn_courier" => {
            let Some(title) = args.get("title").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing title" });
            };
            let Some(body_text) = args.get("body").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing body" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "spawn_courier_note",
                    "payload": {
                        "request_id": request_id,
                        "quest_id": args.get("quest_id").and_then(|v| v.as_str()).unwrap_or("courier_test"),
                        "sender": args.get("sender").and_then(|v| v.as_str()).unwrap_or("A Friend"),
                        "title": title,
                        "body": body_text,
                        "target_location_id": args.get("target_location_id").and_then(|v| v.as_str()).unwrap_or("whiterun")
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_transfer_gold" => {
            let Some(amount) = args.get("amount").and_then(|v| v.as_i64()) else {
                return json!({ "ok": false, "error": "missing amount" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "transfer_currency",
                    "payload": {
                        "request_id": request_id,
                        "npc_id": args.get("npc_id").and_then(|v| v.as_str()).unwrap_or("0x0001A66A"),
                        "npc_name": args.get("npc_name").and_then(|v| v.as_str()).unwrap_or("NPC"),
                        "amount": amount,
                        "direction": args.get("direction").and_then(|v| v.as_str()).unwrap_or("npc_to_player")
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_request_consent" => {
            let Some(prompt) = args.get("prompt").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing prompt" });
            };
            let Some(amount) = args.get("amount").and_then(|v| v.as_i64()) else {
                return json!({ "ok": false, "error": "missing amount" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "request_player_consent",
                    "payload": {
                        "request_id": request_id,
                        "npc_id": args.get("npc_id").and_then(|v| v.as_str()).unwrap_or("0x0001A66A"),
                        "npc_name": args.get("npc_name").and_then(|v| v.as_str()).unwrap_or("NPC"),
                        "prompt": prompt,
                        "item_form_id": args.get("item_form_id").and_then(|v| v.as_str()).unwrap_or("0x0000000F"),
                        "amount": amount
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_start_template_quest" => {
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(8000);
            let body = json!({
                "request": {
                    "giver_npc_id": args.get("giver_npc_id").and_then(|v| v.as_str()).unwrap_or("0x0001A66A"),
                    "giver_name": args.get("giver_name").and_then(|v| v.as_str()).unwrap_or("Amren"),
                    "title": args.get("title").and_then(|v| v.as_str()).unwrap_or("Dynamic Quest"),
                    "description": args.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                    "reward_gold": args.get("reward_gold").and_then(|v| v.as_i64()).unwrap_or(100),
                    "template": args.get("template").cloned().unwrap_or_else(|| json!({}))
                },
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/template_quests", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_list_template_quests" => {
            match http
                .get(format!("{}/api/dev/template_quests", sidecar_base_url()))
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar GET failed: {e}") }),
            }
        }
        "skyrim_look_at" => {
            let Some(npc_id) = args.get("npc_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing npc_id" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "look_at",
                    "payload": {
                        "request_id": request_id,
                        "npc_id": npc_id,
                        "target_actor_id": args.get("target_actor_id").and_then(|v| v.as_str()),
                        "angle_offset_deg": args.get("angle_offset_deg").and_then(|v| v.as_f64()).unwrap_or(0.0)
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_teleport" => {
            let location_id = args.get("location_id").and_then(|v| v.as_str()).unwrap_or_default();
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000);
            let req_id = format!("req_tp_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "teleport_to_location",
                    "payload": { "request_id": req_id, "location_id": location_id }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_move_npc" => {
            let npc_id = args.get("npc_id").and_then(|v| v.as_str()).unwrap_or_default();
            let distance_meters = args.get("distance_meters").and_then(|v| v.as_f64()).unwrap_or(3.0);
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let req_id = format!("req_mv_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "move_npc_to_player",
                    "payload": { "request_id": req_id, "npc_id": npc_id, "distance_meters": distance_meters }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_set_god_mode" => {
            let enabled = args.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let req_id = format!("req_god_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "set_god_mode",
                    "payload": { "request_id": req_id, "enabled": enabled }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_set_player_state" => {
            let weapon_drawn = args.get("weapon_drawn").and_then(|v| v.as_bool());
            let sneaking = args.get("sneaking").and_then(|v| v.as_bool());
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let req_id = format!("req_st_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "set_player_state",
                    "payload": { "request_id": req_id, "weapon_drawn": weapon_drawn, "sneaking": sneaking }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_attack_npc" => {
            let target_id = args.get("target_id").and_then(|v| v.as_str()).unwrap_or_default();
            let kill = args.get("kill").and_then(|v| v.as_bool()).unwrap_or(false);
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let req_id = format!("req_atk_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "simulate_attack_npc",
                    "payload": { "request_id": req_id, "target_id": target_id, "kill": kill }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_query_state" => {
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let req_id = format!("req_q_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "query_game_state",
                    "payload": { "request_id": req_id }
                },
                "wait_ack_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_speak_to_npc" => {
            let npc_id = args.get("npc_id").and_then(|v| v.as_str()).unwrap_or_default();
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or_default();
            let location_id = args.get("location_id").and_then(|v| v.as_str()).unwrap_or("whiterun");
            let body = json!({
                "npc_id": npc_id,
                "text": text,
                "location_id": location_id
            });
            match http
                .post(format!("{}/api/sim/utterance", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_secs(30))
                .send()
                .await
            {
                Ok(resp) => resp.json::<Value>().await.unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_spawn_custom_item" => {
            let Some(base_form_id) = args.get("base_form_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing base_form_id" });
            };
            let Some(custom_name) = args.get("custom_name").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing custom_name" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(6000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "spawn_custom_item",
                    "payload": {
                        "request_id": request_id,
                        "item_id": format!("mcp_item_{}", &Uuid::new_v4().simple().to_string()[..8]),
                        "base_form_id": base_form_id,
                        "custom_name": custom_name,
                        "lore_description": args.get("lore_description").and_then(|v| v.as_str()).unwrap_or(""),
                        "temper_health_mult": args.get("temper_health_mult").and_then(|v| v.as_f64()).unwrap_or(1.6),
                        "value_bonus": 400,
                        "target_actor_id": args.get("target_actor_id").and_then(|v| v.as_str()),
                        "near_actor_id": "player"
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_spawn_skirmish" => {
            let Some(side_a) = args.get("side_a_base_form_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing side_a_base_form_id" });
            };
            let Some(side_b) = args.get("side_b_base_form_id").and_then(|v| v.as_str()) else {
                return json!({ "ok": false, "error": "missing side_b_base_form_id" });
            };
            let timeout_ms = args.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(8000);
            let request_id = format!("req_{}", Uuid::new_v4().simple());
            let body = json!({
                "command": {
                    "type": "spawn_skirmish",
                    "payload": {
                        "request_id": request_id,
                        "encounter_id": format!("mcp_skirmish_{}", &Uuid::new_v4().simple().to_string()[..8]),
                        "side_a_base_form_id": side_a,
                        "side_a_count": args.get("side_a_count").and_then(|v| v.as_u64()).unwrap_or(2),
                        "side_a_label": args.get("side_a_label").and_then(|v| v.as_str()),
                        "side_b_base_form_id": side_b,
                        "side_b_count": args.get("side_b_count").and_then(|v| v.as_u64()).unwrap_or(2),
                        "side_b_label": args.get("side_b_label").and_then(|v| v.as_str()),
                        "distance_meters": args.get("distance_meters").and_then(|v| v.as_f64()).unwrap_or(14.0),
                        "summary": args.get("summary").and_then(|v| v.as_str()).unwrap_or("Skirmish erupted")
                    }
                },
                "wait_request_id": request_id,
                "timeout_ms": timeout_ms
            });
            match http
                .post(format!("{}/api/dev/command", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_millis(timeout_ms + 3000))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_execute_director_scenario" => {
            match http
                .post(format!("{}/api/director/scenario", sidecar_base_url()))
                .json(args)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        "skyrim_trigger_world_consequence" => {
            let body = json!({
                "template_id": args.get("template_id").and_then(|v| v.as_str()),
                "target_actor_id": args.get("target_actor_id").and_then(|v| v.as_str()),
            });
            match http
                .post(format!("{}/api/world-sim/consequence", sidecar_base_url()))
                .json(&body)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                Ok(resp) => resp
                    .json::<Value>()
                    .await
                    .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
                Err(e) => json!({ "ok": false, "error": format!("sidecar POST failed: {e}") }),
            }
        }
        other => json!({ "ok": false, "error": format!("unknown tool: {other}") }),
    }
}

async fn handle_rpc(req: JsonRpcRequest, http: &reqwest::Client) -> Option<JsonRpcResponse> {
    let id = req.id?;
    let result = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mcp-skyrim-dev", "version": "0.1.0" }
        })),
        "tools/list" => Ok(tool_definitions()),
        "tools/call" => {
            let name = req
                .params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let args = req.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let payload = call_tool(name, &args, http).await;
            Ok(json!({
                "content": [{
                    "type": "text",
                    "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
                }]
            }))
        }
        "ping" => Ok(json!({})),
        other => Err(json!({ "code": -32601, "message": format!("Method not found: {other}") })),
    };

    Some(match result {
        Ok(res) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(res),
            error: None,
        },
        Err(err) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(err),
        },
    })
}

#[tokio::main]
async fn main() {
    let http = reqwest::Client::new();
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<JsonRpcRequest>(trimmed) else {
            continue;
        };
        if let Some(resp) = handle_rpc(req, &http).await
            && let Ok(mut out) = serde_json::to_string(&resp)
        {
            out.push('\n');
            let _ = stdout.write_all(out.as_bytes()).await;
            let _ = stdout.flush().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mcp_stdio_jsonrpc_initialize_list_and_call_roundtrip() {
        let http = reqwest::Client::new();

        // 1. initialize
        let init_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(1)),
            method: "initialize".into(),
            params: json!({}),
        };
        let init_resp = handle_rpc(init_req, &http).await.unwrap();
        assert!(init_resp.error.is_none());
        assert_eq!(
            init_resp.result.as_ref().unwrap()["serverInfo"]["name"],
            "mcp-skyrim-dev"
        );

        // 2. tools/list
        let list_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(2)),
            method: "tools/list".into(),
            params: json!({}),
        };
        let list_resp = handle_rpc(list_req, &http).await.unwrap();
        let tools = list_resp.result.unwrap()["tools"].as_array().unwrap().clone();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(|n| n.as_str()))
            .collect();
        assert!(names.contains(&"skyrim_launch"));
        assert!(names.contains(&"skyrim_stop"));
        assert!(names.contains(&"skyrim_status"));
        assert!(names.contains(&"skyrim_list_saves"));
        assert!(names.contains(&"skyrim_load_save"));
        assert!(names.contains(&"skyrim_exec_command"));

        // 3. tools/call skyrim_list_saves
        let call_req = JsonRpcRequest {
            jsonrpc: Some("2.0".into()),
            id: Some(json!(3)),
            method: "tools/call".into(),
            params: json!({ "name": "skyrim_list_saves", "arguments": { "limit": 5 } }),
        };
        let call_resp = handle_rpc(call_req, &http).await.unwrap();
        assert!(call_resp.error.is_none());
        let text = call_resp.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert!(parsed.get("saves").unwrap().is_array());
    }
}
