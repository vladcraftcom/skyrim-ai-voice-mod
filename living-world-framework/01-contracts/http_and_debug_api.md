# Sidecar HTTP Control, Audit, Prompt Studio & Step-Debug API Contract (`:17421`)

All endpoints are served by `02-ai-core/crates/adapter-dashboard-web` & `adapter-transport-ws` (default `DASHBOARD_ADDR=127.0.0.1:17421`):

| Group | Endpoints | Purpose |
|---|---|---|
| **Dev & Live Status** | `GET /api/dev/status`, `POST /api/dev/command`, `GET /api/artifacts`, `GET /api/sim/rumor-waves` | Live WS connection count, active `head_commit_id`, open UI menus, active companions, LLM lanes, crafted artifacts, propagating rumors. |
| **Autonomous LifeLoop** | `GET /api/life-loop/status`, `POST /api/life-loop/config` | Configure `enabled`, `economy_circle_max_npcs`, `economy_circle_radius_m`, `tick_interval_secs`, `banter_cooldown_secs`, `worldview_cooldown_secs`, `max_llm_calls_per_minute`. |
| **Session Audit & Replay** | `GET /api/audit/sessions`, `GET /api/audit/sessions/{session_id}/events`, `GET /api/audit/sessions/{session_id}/step/{seq}` | Immutable SQLite raw audit log & retrospective step-by-step replay debugger. |
| **Prompt Studio & Telemetry** | `GET /api/prompts`, `POST /api/prompts/block`, `POST /api/prompts/preview`, `GET /api/telemetry/cost`, `POST /api/telemetry/model`, `POST /api/telemetry/reset` | Live modular prompt editing & real-time token/cost monitoring + hot model switching. |
| **Android TTS / Companion** | `POST /api/tts/register_worker`, `POST /api/tts/upload/{id}` | Mobile companion SSE feed & on-device Neural TTS worker bridge. |
| **Step-Debug Router (`debug_contract`)** | `GET /debug/status`, `POST /debug/approve` (Bearer `MULTITOOL_DEBUG_TOKEN`) | Strictly gated to `MULTITOOL_DEBUG_MODE=1` / `MULTITOOL_STEP_DEBUG=1` (off by default in production); pauses at callback breakpoints until approved. |
