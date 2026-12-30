# Harness-in-the-Loop OpenAI-Compatible LLM Bridge

The **Harness LLM Bridge** (`M23`, `journal#433`) lets our Harness agents (coordinator + orchestrated slave agents such as `npc-actor`) stand in directly for OpenAI GPT during live Skyrim SE gameplay and pipeline debugging, while preserving **100% byte-for-byte identical prompts, context windows, tool schemas, and OpenAI wire payloads**.

Because every LLM caller in the workspace (NPC dialogue + PASM tool loops, `LlmMemoryExtractor`, worldview/ambient thoughts, and `ConsequenceDirector`) uses a single `OpenAiCompatibleLlm` client posting standard OpenAI JSON to `POST {LLM_BASE_URL}/chat/completions`, pointing `LLM_BASE_URL` at the bridge requires **zero changes** to prompt construction or serialization.

---

## Launch Modes

### Option A — Mounted Inside `sidecar.exe` (Quickest)
Mounted automatically at `http://127.0.0.1:17421/harness-llm/*` whenever `HARNESS_LLM_BRIDGE=1` or `MULTITOOL_DEBUG_MODE=1` is set:

```powershell
$env:HARNESS_LLM_BRIDGE = "1"
$env:MULTITOOL_DEBUG_MODE = "1"
$env:MULTITOOL_CALLBACK_URL = "http://127.0.0.1:<port>/callback/<session-uuid>"
$env:LLM_BASE_URL = "http://127.0.0.1:17421/harness-llm/v1"
$env:LLM_MODEL = "harness-agent"
$env:HARNESS_LLM_TIMEOUT_SECS = "300"
.\core\target\release\sidecar.exe
```

### Option B — Standalone `harness-llm-bridge.exe` (Survives Sidecar Restarts)
Runs independently on `127.0.0.1:17422` (configurable via `HARNESS_LLM_BRIDGE_ADDR`) so registered agent `/routes` persist across `sidecar.exe` restarts:

```powershell
$env:MULTITOOL_CALLBACK_URL = "http://127.0.0.1:<port>/callback/<session-uuid>"
.\core\target\release\harness-llm-bridge.exe
```

Then start `sidecar.exe` with:

```powershell
$env:LLM_BASE_URL = "http://127.0.0.1:17422/v1"
$env:LLM_MODEL = "harness-agent"
.\core\target\release\sidecar.exe
```

---

## Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `HARNESS_LLM_BRIDGE` | unset (`0`) | Set to `1` to mount `/harness-llm/*` on `sidecar`'s dashboard server (`17421`). Also mounted if `MULTITOOL_DEBUG_MODE=1`. |
| `HARNESS_LLM_DEFAULT_CALLBACK_URL` | `MULTITOOL_CALLBACK_URL` | Fallback Harness callback URL for roles without an explicit `/routes` override. |
| `HARNESS_LLM_TIMEOUT_SECS` | `300` | Max seconds `/v1/chat/completions` waits for an agent `POST /respond/{id}` before returning HTTP `504`. |
| `HARNESS_LLM_DUMP_DIR` | `data/harness_llm` | Directory where raw `<request_id>.request.json` and `.response.json` files are saved losslessly. |
| `HARNESS_LLM_BRIDGE_ADDR` | `127.0.0.1:17422` | Bind address for the standalone `harness-llm-bridge.exe` binary. |

---

## Automatic Role Classification & Per-Role Routing

Each incoming `/v1/chat/completions` payload is classified strictly from the raw OpenAI messages (without mutating any field):

- `consequence_director`: system prompt contains `You are World Consequence Director (System`
- `memory_scribe`: user message contains `Extract memories, relationship shift, and optional custom hud_memory_notice.`
- `npc_dialogue`: all NPC dialogue, PASM tool-loop, and ambient prompts

### Registering a Dedicated Slave Agent (e.g. `npc-actor`)

```powershell
Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:17421/harness-llm/routes" `
  -ContentType "application/json" `
  -Body '{"role":"npc_dialogue","callback_url":"http://127.0.0.1:<port>/callback/<npc-agent-uuid>"}'
```

- `GET /harness-llm/routes` — inspect active role routes and default callback URL.
- `DELETE /harness-llm/routes/{role}` — remove an override so the role falls back to the coordinator.

---

## Agent Response Contract

When a request arrives, the target agent receives `[callback:harness_llm:request]` containing `request_id`, `role`, `npc_name`, `request_file` (full raw OpenAI JSON on disk), and `respond_url`.

Reply by POSTing to `respond_url` (`POST /harness-llm/respond/{request_id}`):

```json
{
  "content": "Здравствуй, путник! В Вайтране сегодня спокойно.",
  "tool_calls": [
    {
      "id": "call_1",
      "name": "look_at",
      "arguments": { "target": "player" }
    }
  ],
  "debug_notes": "Optional prompt-audit observation recorded in /history"
}
```

- JSON objects passed in `arguments` are automatically stringified into OpenAI's wire string format.
- Inspect in-flight and past calls at any time via `GET /harness-llm/pending`, `GET /harness-llm/requests/{request_id}`, and `GET /harness-llm/history`.
