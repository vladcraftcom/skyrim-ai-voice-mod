#!/usr/bin/env node
// Headless Skyrim SE WebSocket Simulator for fast, game-free multi-agent Action Graph debugging.
// Connects to the real running `sidecar.exe` (ws://127.0.0.1:17420/ws/game), streams live
// Dragonsreach perception snapshots, and executes/acknowledges physical game commands
// (`approach_actor`, `approach_object`, `pickup_item`, `drop_item`, `set_npc_ai_lease`, etc.)
// so the entire multi-agent pipeline can be observed live in Web Dashboard & Android Actions tab.

import crypto from "node:crypto";

const WS_URL = process.env.SIDECAR_WS_URL || "ws://127.0.0.1:17420/ws/game";
const HTTP_URL = process.env.SIDECAR_HTTP_URL || "http://127.0.0.1:17421";
const RUN_SCENARIO = process.argv.includes("--run-scenario");
const npcArgIdx = process.argv.indexOf("--npc");
const TARGET_NPC_ID = npcArgIdx >= 0 && process.argv[npcArgIdx + 1] ? process.argv[npcArgIdx + 1] : "0x0001A677";
const textArgIdx = process.argv.indexOf("--text");
const CUSTOM_TEXT = textArgIdx >= 0 && process.argv[textArgIdx + 1] ? process.argv[textArgIdx + 1] : null;

const npcs = [
  { npc_id: "0x0001A677", base_form_id: "0x00013BBD", npc_name: "Balgruuf the Greater", distance_to_player_meters: 2.5, voice_type: "MaleNord" },
  { npc_id: "0x000D0FF5", base_form_id: "0x000D0FF5", npc_name: "Whiterun Guard", distance_to_player_meters: 5.5, voice_type: "MaleGuard" },
  { npc_id: "0x0001A67D", base_form_id: "0x00013BBA", npc_name: "Proventus Avenicci", distance_to_player_meters: 6.2, voice_type: "MaleEvenToned" },
  { npc_id: "0x000D16E1", base_form_id: "0x000C247E", npc_name: "Gerda", distance_to_player_meters: 22.0, voice_type: "FemaleOldKindly" },
  { npc_id: "0x0001A67E", base_form_id: "0x00013BBB", npc_name: "Farengar Secret-Fire", distance_to_player_meters: 24.0, voice_type: "MaleEvenTonedAccented" },
];

let groundItems = [
  { ref_id: "0xFF000DDE", name: "Red Apple", item_kind: "food", distance_meters: 1.8 },
  { ref_id: "0xFF000DE3", name: "Cabbage", item_kind: "food", distance_meters: 2.4 },
  { ref_id: "0xFF000DE4", name: "Sweetroll", item_kind: "food", distance_meters: 2.8 },
];

let gameTimeHours = 40.5;
const activeLeases = new Map();

function buildPerceptionEvent() {
  gameTimeHours += 0.01;
  return {
    type: "perception_snapshot",
    payload: {
      game_time_hours: Number(gameTimeHours.toFixed(2)),
      location_id: "whiterun",
      is_interior: true,
      observations: npcs.map((n) => ({
        npc_id: n.npc_id,
        base_form_id: n.base_form_id,
        npc_name: n.npc_name,
        location_id: "whiterun",
        is_interior: true,
        distance_to_player_meters: n.distance_to_player_meters,
        can_see_player: n.distance_to_player_meters <= 15.0,
        can_hear_player: n.distance_to_player_meters <= 18.0,
        detection_level: n.distance_to_player_meters <= 15.0 ? 45 : 10,
        npc_health_pct: 1.0,
        npc_in_combat: false,
        npc_weapon_drawn: false,
        player_in_combat: false,
        player_is_sneaking: false,
        player_weapon_drawn: false,
        npc_activity: null,
        voice_type: n.voice_type,
        seen_entities: [],
        heard_signals: [],
        nearby_dead_npcs: [],
        nearby_living_npcs: [],
        nearby_items: groundItems.map((it) => ({ ...it })),
        updated_game_time: Number(gameTimeHours.toFixed(2)),
        updated_wall_ms: Date.now(),
      })),
    },
  };
}

function sendJson(ws, bodyObj) {
  if (ws.readyState === WebSocket.OPEN) {
    const envelope = {
      id: crypto.randomUUID(),
      ts_game: Number(gameTimeHours.toFixed(2)),
      body: bodyObj,
    };
    ws.send(JSON.stringify(envelope));
  }
}

function findNpcName(id) {
  const hit = npcs.find((n) => n.npc_id.toLowerCase() === String(id || "").toLowerCase());
  return hit ? hit.npc_name : String(id || "?");
}

const ws = new WebSocket(WS_URL);
let pollTimer = null;

ws.addEventListener("open", () => {
  console.log(`[sim] Connected to sidecar WS: ${WS_URL}`);
  sendJson(ws, buildPerceptionEvent());
  pollTimer = setInterval(() => sendJson(ws, buildPerceptionEvent()), 1500);

  if (RUN_SCENARIO) {
    setTimeout(runScenario, 2000);
  }
});

ws.addEventListener("message", (ev) => {
  let raw;
  try {
    raw = JSON.parse(String(ev.data));
  } catch {
    return;
  }
  const msg = raw.body || raw;
  const t = msg.type;
  const p = msg.payload || {};

  if (t === "set_npc_ai_lease") {
    if (p.active) {
      activeLeases.set(p.actor_id, p.reason || "action_graph");
      console.log(`[sim] LEASE ACQUIRED: ${findNpcName(p.actor_id)} (${p.actor_id}) reason=${p.reason}`);
    } else {
      activeLeases.delete(p.actor_id);
      console.log(`[sim] LEASE RELEASED: ${findNpcName(p.actor_id)} (${p.actor_id})`);
    }
    return;
  }

  if (t === "approach_actor") {
    console.log(`[sim] APPROACH_ACTOR: ${findNpcName(p.npc_id)} (${p.npc_id}) -> ${findNpcName(p.target_actor_id)} (${p.target_actor_id}) pace=${p.pace}`);
    setTimeout(() => {
      sendJson(ws, {
        type: "command_ack",
        payload: {
          request_id: p.request_id,
          command: "approach_actor",
          success: true,
          detail: `${findNpcName(p.npc_id)} arrived at ${findNpcName(p.target_actor_id)} (1.6m)`,
          data: {
            arrived: true,
            distance_m: 1.6,
            npc_name: findNpcName(p.npc_id),
            target_name: findNpcName(p.target_actor_id),
          },
        },
      });
    }, 450);
    return;
  }

  if (t === "approach_object") {
    console.log(`[sim] APPROACH_OBJECT: ${findNpcName(p.npc_id)} (${p.npc_id}) -> item ${p.item_ref_id}`);
    setTimeout(() => {
      sendJson(ws, {
        type: "command_ack",
        payload: {
          request_id: p.request_id,
          command: "approach_object",
          success: true,
          detail: `${findNpcName(p.npc_id)} arrived at item ${p.item_ref_id} (1.2m)`,
          data: { arrived: true, distance_m: 1.2, item_ref_id: p.item_ref_id },
        },
      });
    }, 450);
    return;
  }

  if (t === "pickup_item") {
    const idx = groundItems.findIndex((it) => it.ref_id.toLowerCase() === String(p.item_ref_id || "").toLowerCase());
    const removed = idx >= 0 ? groundItems.splice(idx, 1)[0] : null;
    console.log(`[sim] PICKUP_ITEM: ${findNpcName(p.npc_id)} picked up ${removed ? removed.name : p.item_ref_id} (remaining ground items: ${groundItems.length})`);
    // Immediately broadcast updated perception so subsequent scans see fewer/zero items
    sendJson(ws, buildPerceptionEvent());
    setTimeout(() => {
      sendJson(ws, {
        type: "command_ack",
        payload: {
          request_id: p.request_id,
          command: "pickup_item",
          success: true,
          detail: `Picked up ${removed ? removed.name : p.item_ref_id}`,
          data: { item_ref_id: p.item_ref_id, remaining_ground_items: groundItems.length },
        },
      });
    }, 350);
    return;
  }

  if (t === "npc_speak" || t === "npc_speak_ambient") {
    console.log(`[sim] SPEAK [${p.npc_name || p.npc_id}]: "${String(p.text || "").slice(0, 140)}"`);
    return;
  }
});

ws.addEventListener("close", () => {
  if (pollTimer) clearInterval(pollTimer);
  console.log("[sim] WebSocket closed.");
});

ws.addEventListener("error", (err) => {
  console.error("[sim] WebSocket error:", err.message || err);
});

async function runScenario() {
  try {
    const beforeRes = await fetch(`${HTTP_URL}/api/action-pipelines`);
    const beforeData = await beforeRes.json();
    const existingIds = new Set((beforeData.persisted_pipelines || []).map((p) => p.plan_id));

    console.log(`\n[sim] === STARTING HEADLESS 4-AGENT DRAGONSREACH CLEANUP SCENARIO (target=${TARGET_NPC_ID}) ===`);
    const utterance = CUSTOM_TEXT || "Ярл Балгруф, только что опрокинули корзину и прямо на полу в зале Драконьего Предела рассыпались яблоки, капуста и сладкий рулет! Подойди прямо сейчас к стражнику и прикажи ему сходить к Герде, чтобы Герда собрала мусор с пола и потом подошла и отчиталась тебе.";
    fetch(`${HTTP_URL}/api/dialogue/utterance`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ npc_id: TARGET_NPC_ID, text: utterance, mode: "speech" }),
    })
      .then((r) => r.json())
      .then((j) => console.log(`[sim] Balgruuf HTTP dialogue ok=${j.ok}`))
      .catch((e) => console.log(`[sim] Balgruuf HTTP note: ${e.message}`));

    let lastPrinted = "";
    let idleTicks = 0;
    for (let i = 1; i <= 36; i++) {
      await new Promise((r) => setTimeout(r, 5000));
      const res = await fetch(`${HTTP_URL}/api/action-pipelines`);
      const data = await res.json();
      const newPlans = (data.persisted_pipelines || []).filter((p) => !existingIds.has(p.plan_id));
      const summary = newPlans
        .map((pp) => {
          const nr = pp.plan?.next_responsible ? `${pp.plan.next_responsible.entity_type}:${pp.plan.next_responsible.entity_id}` : "none";
          const steps = (pp.record?.executed_nodes || []).map((n) => `${n.action_kind}:${n.ok}`).join(" -> ");
          return `  depth=${pp.plan?.cascade_depth} actor=${findNpcName(pp.actor_id)}(${pp.actor_id}) status=${pp.status_kind} next=${nr} steps=[${steps}]`;
        })
        .join("\n");

      if (summary !== lastPrinted) {
        console.log(`\n[sim] T+${i * 5}s | segments=${newPlans.length} | ground_items_left=${groundItems.length}\n${summary || "  (none yet)"}`);
        lastPrinted = summary;
        idleTicks = 0;
      } else if (newPlans.length > 0) {
        idleTicks++;
      }

      const anyRunning = newPlans.some((p) => p.status_kind === "running");
      if (newPlans.length > 0 && !anyRunning && idleTicks >= 4) {
        console.log("\n[sim] === CHAIN SETTLED ===");
        break;
      }
    }
  } catch (e) {
    console.error("[sim] Scenario error:", e);
  } finally {
    ws.close();
    process.exit(0);
  }
}
