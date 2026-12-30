# Game-Archive Voice Extraction, Clean-Dialogue Filtering & Self-Training Guide (M45–M49 & M55)

> **Purpose:** Complete step-by-step playbook explaining how we solved missing/low-quality community voice models by extracting clean studio references directly from the game's own archives, filtering out audio poison (songs/screams/combat grunts), and producing authentic NPC voices via **Path A (Zero-Shot `OmniVoice` `.pt` profiles — Primary Production Engine)** and **Path B (Self-Contained `RVC v2` `.pth` + FAISS `.index` Fine-Tuning — Optional Cloud Overlay)**.
> **Directly Portable to S.T.A.L.K.E.R. 2:** Replace Skyrim `.bsa`/`.fuz` extraction with S.T.A.L.K.E.R. 2 UE5 `.pak` / Wwise `.wem` → `vgmstream-cli` `.wav` extraction; every downstream stage is 100% identical!

---

## 1. The Problem We Solved (`journal#811`, `#828`, `#829`, `#855`)

1. **Missing & Low-Quality Internet Models:** Community voice hubs (`voice-models.com`, HuggingFace) cover only a tiny fraction of characters, almost never include localized RU/UA dubbing actors, and frequently lack FAISS `.index` files (causing metallic/flat timbre).
2. **The Game Already Ships Clean Studio Audio:** Every RPG ships gigabytes of studio-recorded voice lines for every actor/VoiceType inside its own archives (`Skyrim - Voices_ru0.bsa` 2.03 GB, `Skyrim - Voices_en0.bsa` 1.80 GB; in S.T.A.L.K.E.R. 2: Wwise `.wem` banks inside UE5 `.pak` archives).
3. **CRITICAL Pitfall Discovered in M48 (`journal#855`):**
   - In our first self-training run (M47), `extract_training_dataset_for_voice_type` sorted candidates by **largest file size first** and only skipped `hit_`/`death_`/`combat`.
   - Result: `ru/femaleeventoned` (Lydia — clean conversational monologues) trained **1-to-1 on the first try**, whereas `ru/malenord` (Balgruuf/Ralof) came out unrecognizable!
   - **Root Cause:** For `MaleNord`, the *longest* files in the archive were **16–20s bard songs (`bardsongs__*`)**, **drunk tavern singing (`dialogueco_dcetidle_*`)**, and **screaming sermons (Heimskr)** — completely polluting the speaking timbre!
   - **Fix (`M48-1`, `core/crates/adapter-tts/src/bsa_extractor.rs:531-679`):** Strict conversational filename rejection + **mid-length ranking (`6–11s` ideal)** instead of longest-file ranking. Re-training `ru/malenord` on the clean 38-clip (`366.8s`) Balgruuf/Ralof dataset immediately fixed the voice (`journal#862`–`#863`)!

---

## 2. Stage 0 — Clean-Dialogue Dataset Extraction & Hygiene Filter

### Exact Filter Rules (`is_clean_dialogue_filename` & `dialogue_clip_rank`)
- **Reject by filename / category pattern:**
  - Skyrim patterns: `bardsong`, `song`, `sing`, `drunk`, `shout`, `voicepower`, `scream`, `yell`, `taunt`, `hit_`, `death_`, `attackpower`, `powerattack`, `combat`, `bash`, `bleedout`.
  - **S.T.A.L.K.E.R. 2 equivalents to reject:** `guitar`, `campfire_song`, `anecdote_laugh`, `radio_`, `walkie`, `pda_`, `megaphone`, `loudspeaker`, `combat`, `grenade`, `hit`, `pain`, `death`, `wounded`, `cough`, `breath`, `scream`, `anomaly`, `emission`, `blowout`.
- **Duration / Size Window:**
  - Reject tiny grunts/clicks (`< 3.0s` / `< 14 KB` xWMA) and ultra-long monologues/songs (`> 15s`).
  - **Rank by distance to ideal conversational length (`~6–11s`, `IDEAL_SIZE = 58_000` bytes xWMA)** — NOT largest file!
- **Target Dataset Volume per Actor:**
  - For **Path A (`OmniVoice` zero-shot):** 1 cleanest calm studio clip closest to **`8.5s`** (bounded to `5.0–11.5s`).
  - For **Path B (`RVC v2` full fine-tuning):** **3–7 minutes** (`recommended_min_secs = 180.0s`, works down to `>= 60s` for minor NPCs) of clean 48 kHz mono `.wav` clips in `data/training_datasets/<lang>/<actor_id>/` + `dataset_manifest.json`.
- **Reference CLI in this repo:** `core/crates/adapter-tts/src/bin/bsa_dataset_extract.rs` (extracted 29 clean clips = `302.24s` of Ulfric in `1.22s`, and all 23 RU+EN gap voices in one batch).

---

## 3. Path A (Recommended Primary Engine, M55): Zero-Shot `k2-fsa/OmniVoice` `.pt` Profiles

> **Why Primary (`journal#973`, `#974`, M55 Final Ear-QA Decision):**
> On blind ear-QA (`ru/femaleuniquedelphine` and flagship RU cast), standalone `k2-fsa/OmniVoice` (`24 kHz`, `1.94 GB VRAM`, `~834 ms`, `speed: 1.28`) sounded virtually indistinguishable from `OmniVoice -> RVC v2` (`+2277 ms`), eliminating the need for per-actor GPU training and making RVC v2 **OFF by default (`RVC_ENABLED=0`)**.

### Exact Algorithm (`tools/omnivoice_server/build_profiles.py`)
1. **Source Priority Discovery (`discover_sources`):**
   - Priority 1 (cleanest): `data/training_datasets/<lang>/<actor_id>/` — picks clip `>= 3.0s` closest to **`8.5s`**.
   - Priority 2: `data/omnivoice_profiles/raw_refs/<lang>/<actor_id>.wav`.
   - Priority 3: `data/voice_references/<lang>/<actor_id>.wav`.
2. **Audio Normalization (`prepare_24k_clip`):**
   - Resample to **`24000 Hz` mono**, clip to `[-1.0, 1.0]`, trim to `MAX_REF_DURATION_S = 11.5s`, write `PCM_16` WAV to `data/omnivoice_profiles/<lang>/<actor_id>.wav`.
3. **Auto-Transcription & Pre-Encoded `.pt` Prompt:**
   - Load `OmniVoice.from_pretrained("k2-fsa/OmniVoice", device_map="cuda:0", dtype=torch.float16, asr_device="cuda:0")`.
   - Call `prompt = model.create_voice_clone_prompt(ref_audio=str(wav_dst))` — internally runs CUDA Whisper ASR to get exact aligned `ref_text` and extracts reusable speaker conditioning tensors.
   - Save `data/omnivoice_profiles/<lang>/<actor_id>.pt`.
4. **Versioned Registry (`data/omnivoice_profiles/manifest.json`):**
   - Stores `{ version: "v1", engine: "k2-fsa/OmniVoice", profiles: { ru: { ... }, en: { ... } } }` with `wav_path`, `pt_path`, `ref_text`, `duration_s`.
   - Resumable: re-running skips already built profiles unless `--force` is passed.
5. **Runtime Serving (`tools/omnivoice_server/server.py`, default port `17427`):**
   - Loads `.pt` prompts directly into RAM cache (`_PROMPT_CACHE`) for zero-overhead synthesis (`POST /synthesize` & OpenAI-compatible `POST /v1/audio/speech`, default `speed: 1.28`, `OMNIVOICE_NUM_STEP=16`).

---

## 4. Path B (Optional Full GPU Fine-Tuning, M45–M49): Self-Contained `RVC v2` Trainer

Use this pipeline **only** if you want to convert generic Cloud TTS / OpenAI Realtime voices into exact game-actor timbres via Streaming RVC v2 (`tools/rvc_server/server.py`, `:17426`), or if a specific actor needs deeper timbre fine-tuning.

### Exact 4-Stage Training Algorithm (`tools/rvc_trainer/train_rvc.py`)
Runs natively on NVIDIA CUDA (e.g. RTX 4060, ~4–8 min per voice with FP16 AMP) OR in Docker (`docker compose --profile train-gpu` / `train-cpu`):

1. **Stage 1 — 48 kHz Peak-Normalized Slicing:**
   - Convert all clean WAVs in `data/training_datasets/<lang>/<actor_id>/` to **48 kHz mono**, peak-normalize, and slice into **`3.0s–3.7s`** segments (`HOP_LENGTH_48K = 480`, `N_FFT_48K = 2048`, `WIN_LENGTH_48K = 2048`, `SEGMENT_FRAMES = 32`).
   - Write paired **16 kHz** resampled copies for HuBERT/RMVPE extraction.
2. **Stage 2 — Pitch (F0) & Content Feature Extraction:**
   - Extract `F0` pitch contours via **RMVPE** (`rmvpe.pt` — far cleaner than Harvest/Crepe on expressive game acting).
   - Extract **768-dim HuBERT** features (`hubert_base.pt`), 2x upsampled to `100 Hz`.
3. **Stage 3 — Adversarial Fine-Tuning (RVC v2 48 kHz):**
   - Initialize `SynthesizerTrnMs768NSFsid` (Generator) + `MultiPeriodDiscriminatorV2` (Discriminator) from official pretrained base weights **`tools/rvc_trainer/assets/pretrained_v2/f0G48k.pth`** and **`f0D48k.pth`**.
   - Train with **FP16 AMP** (`--epochs 150`, `--batch-size 4`).
   - Export a clean `rvc_python`-compatible inference `.pth` with non-destructive filename revisioning (`_r2`, `_r3`...) so prior rollback checkpoints on disk are NEVER overwritten (`journal#862`).
4. **Stage 4 — FAISS `.index` Construction & Monotonic Registration:**
   - Build a **FAISS IVF-Flat `.index`** from the actor's 768-dim HuBERT features (used at runtime with `index_rate = 0.75`, `f0_up_key = 0`).
   - Register monotonically (`v1`, `v2`, ... preserving full rollback history in `versions_ru` / `versions_en`) into `data/rvc_models/manifest.json` with `source_repo: "local-bsa-trained"`, and auto-regenerate `data/rvc_models/CATALOG.md`.

### Resumable Overnight Batch Training (`tools/rvc_trainer/batch_train.py`)
```bash
python tools/rvc_trainer/batch_train.py \
  --queue all \
  --epochs 150 \
  --batch-size 4 \
  --fp16
```
- Automatically skips voices already registered as `local-bsa-trained` with valid `.pth` + `.index` unless `--force` is specified.
- Supports custom actor subsets: `--voices ru:sidorovich,ru:richter,ru:scar`.

---

## 5. Applying This to S.T.A.L.K.E.R. 2 (ZoneVoice)

1. Unpack S.T.A.L.K.E.R. 2 voice `.wem` files per character/archetype from UE5 `.pak` archives and decode to `.wav` with `vgmstream-cli`.
2. Apply the **Section 2 Clean-Dialogue Filter** (reject combat/pain/radio/guitar clips; pick calm `6–11s` studio dialogue).
3. Run **`tools/omnivoice_server/build_profiles.py`** to generate instant `.pt` profiles for all named Zone NPCs + procedural stalker voice archetypes — zero GPU training time, 1.94 GB VRAM, ~834 ms latency, and authentic Ukrainian/Russian/English Zone voices out of the box!
4. Keep **`tools/rvc_trainer/batch_train.py`** as an optional secondary path only if you ever want to wrap Cloud OpenAI Realtime audio with RVC v2.
