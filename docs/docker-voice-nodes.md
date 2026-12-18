# Portable Docker Voice Nodes (`XTTS-v2` + `Streaming RVC v2`)

All local AI audio nodes ship with portable `Dockerfile` + `docker-compose.yml` definitions supporting both **NVIDIA CUDA GPUs** (e.g. RTX 4060) and **CPU / Unified-Memory Linux hosts** (e.g. 48GB Linux workstation over LAN).

## 1. Unified Multi-Node Stack (Recommended)

From the project root (`skyrim-ai-voice-mod/`):

### NVIDIA CUDA GPU (`--profile gpu`)
```bash
docker compose --profile gpu up -d --build
```
Starts:
- `xtts-gpu` on port **`17425`** (`http://<HOST_IP>:17425/health`) — 1-to-1 Skyrim BSA voice cloning (`XTTS-v2` CUDA).
- `rvc-gpu` on port **`17426`** (`http://<HOST_IP>:17426/health`) — real-time streaming RVC v2 Voice-to-Voice (`RMVPE`).

### CPU / 48GB Unified-Memory Linux Host (`--profile cpu`)
```bash
docker compose --profile cpu up -d --build
```
Starts `xtts-cpu` (`17425`) and `rvc-cpu` (`17426`) with `RVC_DEVICE=cpu` and automatic CUDA -> CPU fallback, mounting `./data/voice_references` and `./data/rvc_models` read-only.

## 2. Connecting Skyrim (Windows PC) to a Remote Linux Host

1. Copy `data/voice_references/{en,ru}/` (extracted via `adapter-tts`) and/or `data/rvc_models/{en,ru}/` (`.pth` + `.index` models) to your Linux host.
2. Start `docker compose --profile cpu up -d --build` (or `--profile gpu` if the Linux host has NVIDIA CUDA).
3. In **Skyrim AI Launcher** on Windows:
   - Set **Voice Engine** to `Local Authentic Skyrim Voices (XTTS-v2 CUDA)` (or keep `Cloud OpenAI` for ultra-fast Realtime).
   - Enable **`RVC Voice-to-Voice (.pth)`** and set **RVC Server URL** to `http://<LINUX_IP>:17426` (and `XTTS_SERVER_URL=http://<LINUX_IP>:17425` if using XTTS over LAN).

## 3. Adding Community Skyrim RVC Models

Drop downloaded `.pth` + `.index` pairs (from `voice-models.com` or HuggingFace `RVC-RU`) into:
- `data/rvc_models/en/<voicetype>.pth` (e.g. `maleguard.pth`, `malekhajiit.pth`)
- `data/rvc_models/ru/<voicetype>.pth` (or `data/rvc_models/ru/<voicetype>/*.pth`)

Then refresh the manifest:
```powershell
powershell -ExecutionPolicy Bypass -File scripts\scan-rvc-models.ps1
```
Missing `VoiceType` models automatically fall back to zero-stall passthrough so live dialogue never interrupts.
