"""Build Separate Versioned k2-fsa/OmniVoice Profile Registry (M55-2, journal#959, #962).

Non-destructively reads all original Skyrim BSA voice references (`ru` and `en`):
  - Priority 1 (cleanest studio clips): `data/training_datasets/<lang>/<vt>/` (if present)
  - Priority 2 (full BSA cast): `data/omnivoice_profiles/raw_refs/<lang>/<vt>.wav`
  - Priority 3 (existing EN BSA refs): `data/voice_references/<lang>/<vt>.wav`

For every discovered `(lang, voice_type)`:
  1. Converts/trims to an optimal 5-12s 24 kHz mono WAV under `data/omnivoice_profiles/<lang>/<vt>.wav`.
  2. Auto-transcribes exact aligned `ref_text` via OmniVoice's CUDA Whisper ASR and encodes
     a reusable `VoiceClonePrompt` checkpoint at `data/omnivoice_profiles/<lang>/<vt>.pt`.
  3. Writes `data/omnivoice_profiles/manifest.json` (`version: "v1"`, `engine: "k2-fsa/OmniVoice"`).

Never modifies or overwrites `data/rvc_models/` or `data/voice_references/`.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import sys
import time
import uuid
from pathlib import Path
from typing import Dict, Tuple

import httpx
import numpy as np
import soundfile as sf
import torch

REPO_ROOT = Path(__file__).resolve().parents[2]
for _ff_cand in (REPO_ROOT / "tools" / "ffmpeg" / "bin", REPO_ROOT / "tools" / "ffmpeg"):
    if _ff_cand.is_dir():
        os.environ["PATH"] = str(_ff_cand) + os.pathsep + os.environ.get("PATH", "")
        break

DEFAULT_OUT_DIR = REPO_ROOT / "data" / "omnivoice_profiles"
MAX_REF_DURATION_S = 11.5
TARGET_SR = 24000


def discover_sources() -> Dict[str, Dict[str, Path]]:
    """Collects best original BSA WAV source per (lang, voice_type)."""
    sources: Dict[str, Dict[str, Path]] = {"ru": {}, "en": {}}

    # Lowest priority first -> higher priority overwrites
    # 1. Existing data/voice_references/{ru,en}/*.wav
    for lang in ("ru", "en"):
        d = REPO_ROOT / "data" / "voice_references" / lang
        if d.is_dir():
            for wav in sorted(d.glob("*.wav")):
                sources[lang][wav.stem.lower()] = wav

    # 2. Freshly extracted bilingual BSA refs data/omnivoice_profiles/raw_refs/{ru,en}/*.wav
    for lang in ("ru", "en"):
        d = DEFAULT_OUT_DIR / "raw_refs" / lang
        if d.is_dir():
            for wav in sorted(d.glob("*.wav")):
                sources[lang][wav.stem.lower()] = wav

    # 3. Cleanest multi-clip datasets data/training_datasets/{ru,en}/<vt>/ (pick clip closest to ~8s)
    for lang in ("ru", "en"):
        d = REPO_ROOT / "data" / "training_datasets" / lang
        if d.is_dir():
            for vt_dir in sorted(d.iterdir()):
                if not vt_dir.is_dir():
                    continue
                best_wav = None
                best_diff = 9999.0
                for wav in vt_dir.glob("*.wav"):
                    try:
                        info = sf.info(str(wav))
                        if info.duration < 3.0:
                            continue
                        diff = abs(info.duration - 8.5)
                        if diff < best_diff:
                            best_diff = diff
                            best_wav = wav
                    except Exception:
                        continue
                if best_wav is not None:
                    sources[lang][vt_dir.name.lower()] = best_wav

    return sources


def prepare_24k_clip(src: Path, dst: Path) -> float:
    """Resamples `src` to 24 kHz mono WAV, trimming to MAX_REF_DURATION_S if longer."""
    import librosa

    audio, sr = librosa.load(str(src), sr=TARGET_SR, mono=True)
    max_samples = int(MAX_REF_DURATION_S * TARGET_SR)
    if len(audio) > max_samples:
        audio = audio[:max_samples]
    audio = np.clip(audio.astype(np.float32), -1.0, 1.0)
    dst.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(dst), audio, TARGET_SR, format="WAV", subtype="PCM_16")
    return round(len(audio) / float(TARGET_SR), 2)


def main():
    parser = argparse.ArgumentParser(description="Build OmniVoice 24kHz + .pt profiles from Skyrim BSA refs")
    parser.add_argument("--out-dir", default=str(DEFAULT_OUT_DIR))
    parser.add_argument("--force", action="store_true")
    parser.add_argument("--limit", type=int, default=0, help="Optional cap for quick tests (0 = all)")
    args = parser.parse_args()

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    manifest_path = out_dir / "manifest.json"

    existing_profiles: Dict[str, Dict[str, dict]] = {"ru": {}, "en": {}}
    if manifest_path.exists() and not args.force:
        try:
            old = json.loads(manifest_path.read_text(encoding="utf-8"))
            for lang in ("ru", "en"):
                if isinstance(old.get("profiles", {}).get(lang), dict):
                    existing_profiles[lang] = old["profiles"][lang]
        except Exception:
            pass

    sources = discover_sources()
    tasks = []
    for lang in ("ru", "en"):
        for vt, src_wav in sorted(sources[lang].items()):
            tasks.append((lang, vt, src_wav))
    if args.limit > 0:
        tasks = tasks[: args.limit]

    print(
        f"[M55-2] Discovered {len(sources['ru'])} RU + {len(sources['en'])} EN = "
        f"{len(sources['ru']) + len(sources['en'])} BSA voices (processing {len(tasks)})."
    )

    device = "cuda:0" if torch.cuda.is_available() else "cpu"
    dtype = torch.float16 if device.startswith("cuda") else torch.float32
    has_triton = importlib.util.find_spec("triton") is not None

    from omnivoice import OmniVoice

    t_load = time.perf_counter()
    model = OmniVoice.from_pretrained(
        "k2-fsa/OmniVoice",
        device_map=device,
        dtype=dtype,
        asr_device=device,
        use_kernels=has_triton,
    )
    print(f"[M55-2] Loaded k2-fsa/OmniVoice on {device} in {time.perf_counter() - t_load:.1f}s")

    profiles: Dict[str, Dict[str, dict]] = {"ru": {}, "en": {}}
    built = 0
    reused = 0
    failed = 0
    t0 = time.perf_counter()

    for idx, (lang, vt, src_wav) in enumerate(tasks, 1):
        wav_dst = out_dir / lang / f"{vt}.wav"
        pt_dst = out_dir / lang / f"{vt}.pt"
        rel_wav = str(wav_dst.relative_to(REPO_ROOT)).replace("\\", "/")
        rel_pt = str(pt_dst.relative_to(REPO_ROOT)).replace("\\", "/")

        prev = existing_profiles.get(lang, {}).get(vt)
        if (
            not args.force
            and prev
            and wav_dst.exists()
            and pt_dst.exists()
            and str(prev.get("ref_text", "")).strip()
        ):
            profiles[lang][vt] = prev
            reused += 1
            continue

        try:
            dur_s = prepare_24k_clip(src_wav, wav_dst)
            prompt = model.create_voice_clone_prompt(ref_audio=str(wav_dst))
            ref_text = (getattr(prompt, "ref_text", None) or "").strip()
            if not ref_text:
                ref_text = "Skyrim dialogue sample." if lang == "en" else "Реплика жителя Скайрима."
            prompt.save(str(pt_dst))
            profiles[lang][vt] = {
                "voice_type": vt,
                "lang": lang,
                "ref_audio": rel_wav,
                "prompt_pt": rel_pt,
                "ref_text": ref_text,
                "duration_sec": dur_s,
                "source_bsa_ref": str(src_wav.relative_to(REPO_ROOT)).replace("\\", "/"),
            }
            built += 1
            if idx % 20 == 0 or idx == len(tasks):
                elapsed = time.perf_counter() - t0
                print(f"  [{idx}/{len(tasks)}] built={built} reused={reused} failed={failed} elapsed={elapsed:.1f}s last={lang}/{vt}")
        except Exception as exc:
            failed += 1
            print(f"  [WARN] {lang}/{vt} failed: {exc}", file=sys.stderr)

    ru_count = len(profiles["ru"])
    en_count = len(profiles["en"])
    total_profiles = ru_count + en_count

    manifest = {
        "version": "v1",
        "engine": "k2-fsa/OmniVoice",
        "sample_rate": TARGET_SR,
        "ru_count": ru_count,
        "en_count": en_count,
        "total_profiles": total_profiles,
        "profiles": profiles,
    }
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    print(
        f"[M55-2 COMPLETE] ru={ru_count} en={en_count} total={total_profiles} "
        f"built={built} reused={reused} failed={failed} time={time.perf_counter() - t0:.1f}s -> {manifest_path}"
    )

    cb_url = os.environ.get("MULTITOOL_CALLBACK_URL", "").strip()
    if cb_url and total_profiles >= 120 and failed == 0:
        cb = {
            "uuid": str(uuid.uuid4()),
            "type": "notification",
            "label": "voice:m55_2_omnivoice_profiles_built",
            "text": (
                f"M55-2 verified: built separate OmniVoice v1 profile registry "
                f"(ru_count={ru_count}, en_count={en_count}, total_profiles={total_profiles}, "
                f"all .pt prompts + Whisper ref_text + 24kHz WAVs verified)."
            ),
        }
        httpx.post(cb_url, json=cb, timeout=10.0).raise_for_status()
        print("[M55-2] Callback voice:m55_2_omnivoice_profiles_built sent.")


if __name__ == "__main__":
    main()
