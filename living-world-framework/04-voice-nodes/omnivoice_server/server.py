"""Local CUDA/CPU k2-fsa/OmniVoice Zero-Shot Voice Cloning Microservice (M55-1, journal#959, #961).

Exposes:
  - GET  /health           -> { ok, ready, device, gpu, model_id, vram_allocated_mb, profiles_loaded, cached_prompts }
  - POST /synthesize       -> Skyrim AI Voice Mod native TTS contract (24 kHz mono WAV or raw s16le PCM)
  - POST /v1/audio/speech  -> OpenAI-compatible speech endpoint (response_format: wav | pcm)

Supports pre-encoded `.pt` VoiceClonePrompt files (from `data/omnivoice_profiles/manifest.json`)
for instant zero-overhead runtime synthesis, as well as on-the-fly `ref_audio` + `ref_text`.
"""

from __future__ import annotations

import io
import json
import os
import threading
import time
from pathlib import Path
from typing import Any, Dict, Optional

import numpy as np
import soundfile as sf
import torch
import uvicorn
from fastapi import FastAPI, HTTPException
from fastapi.responses import Response
from pydantic import BaseModel

app = FastAPI(title="Skyrim AI OmniVoice Zero-Shot Cloning Server")

_MODEL = None
_SYNTH_LOCK = threading.Lock()
_MODEL_ID = os.environ.get("OMNIVOICE_MODEL_ID", "k2-fsa/OmniVoice")
_DEVICE = "cuda:0" if torch.cuda.is_available() and os.environ.get("OMNIVOICE_DEVICE", "auto") != "cpu" else "cpu"
_DTYPE = torch.float16 if _DEVICE.startswith("cuda") else torch.float32
_DEFAULT_NUM_STEP = int(os.environ.get("OMNIVOICE_NUM_STEP", "16"))

_REPO_ROOT = Path(__file__).resolve().parents[2]
for _ff_cand in (_REPO_ROOT / "tools" / "ffmpeg" / "bin", _REPO_ROOT / "tools" / "ffmpeg"):
    if _ff_cand.is_dir():
        os.environ["PATH"] = str(_ff_cand) + os.pathsep + os.environ.get("PATH", "")
        break
_PROFILES_DIR = Path(
    os.environ.get("OMNIVOICE_PROFILES_DIR", str(_REPO_ROOT / "data" / "omnivoice_profiles"))
)
_REFS_DIR = Path(
    os.environ.get("OMNIVOICE_VOICE_REFS_DIR", str(_REPO_ROOT / "data" / "voice_references"))
)

_MANIFEST_CACHE: Dict[str, Dict[str, Any]] = {}
_MANIFEST_MTIME: float = 0.0
_PROMPT_CACHE: Dict[str, Any] = {}


class SynthesizeRequest(BaseModel):
    text: str
    lang: str = "ru"
    voice_type: str = "malenord"
    speed: float = 1.28
    num_step: Optional[int] = None
    ref_audio: Optional[str] = None
    ref_text: Optional[str] = None
    format: str = "wav"  # "wav" | "pcm"


class OpenAiSpeechRequest(BaseModel):
    model: str = "omnivoice"
    input: str
    voice: str = "ru/malenord"
    response_format: str = "wav"  # "wav" | "pcm"
    speed: float = 1.28


def _load_model():
    global _MODEL
    if _MODEL is not None:
        return _MODEL
    import importlib.util
    from omnivoice import OmniVoice

    has_triton = importlib.util.find_spec("triton") is not None
    # Try local HuggingFace cache first (zero network/ETag round-trips on startup);
    # fall back to online download only on a fresh machine where weights aren't cached yet.
    try:
        _MODEL = OmniVoice.from_pretrained(
            _MODEL_ID,
            device_map=_DEVICE,
            dtype=_DTYPE,
            asr_device=_DEVICE,
            use_kernels=has_triton,
            local_files_only=True,
        )
    except Exception:
        _MODEL = OmniVoice.from_pretrained(
            _MODEL_ID,
            device_map=_DEVICE,
            dtype=_DTYPE,
            asr_device=_DEVICE,
            use_kernels=has_triton,
        )
    return _MODEL


def _load_manifest() -> Dict[str, Dict[str, Any]]:
    global _MANIFEST_CACHE, _MANIFEST_MTIME
    manifest_path = _PROFILES_DIR / "manifest.json"
    if not manifest_path.exists():
        return _MANIFEST_CACHE
    mtime = manifest_path.stat().st_mtime
    if mtime != _MANIFEST_MTIME or not _MANIFEST_CACHE:
        try:
            raw = json.loads(manifest_path.read_text(encoding="utf-8"))
            profiles = raw.get("profiles", raw)
            if isinstance(profiles, dict):
                _MANIFEST_CACHE = profiles
                _MANIFEST_MTIME = mtime
        except Exception:
            pass
    return _MANIFEST_CACHE


def _resolve_profile(voice_type: str, lang: str) -> Optional[Dict[str, Any]]:
    manifest = _load_manifest()
    vt_clean = voice_type.strip().lower()
    lang_clean = "ru" if lang.strip().lower().startswith("ru") else "en"

    # Support explicit "ru/malenord" or "en/malenord" syntax
    if "/" in vt_clean:
        p_lang, p_vt = vt_clean.split("/", 1)
        lang_clean = p_lang.strip()
        vt_clean = p_vt.strip()

    for try_lang in (lang_clean, "ru", "en"):
        bucket = manifest.get(try_lang)
        if isinstance(bucket, dict) and vt_clean in bucket:
            return bucket[vt_clean]
        key = f"{try_lang}/{vt_clean}"
        if key in manifest and isinstance(manifest[key], dict):
            return manifest[key]
    return None


def _resolve_fallback_ref_wav(voice_type: str, lang: str) -> Optional[str]:
    vt_clean = voice_type.strip().lower()
    lang_clean = "ru" if lang.strip().lower().startswith("ru") else "en"
    if "/" in vt_clean:
        lang_clean, vt_clean = vt_clean.split("/", 1)
    for try_lang in (lang_clean, "ru", "en"):
        cand = _REFS_DIR / try_lang / f"{vt_clean}.wav"
        if cand.exists():
            return str(cand)
    return None


def _get_or_load_prompt(model, prompt_path: str):
    if prompt_path in _PROMPT_CACHE:
        return _PROMPT_CACHE[prompt_path]
    from omnivoice import VoiceClonePrompt

    prompt = VoiceClonePrompt.load(prompt_path)
    _PROMPT_CACHE[prompt_path] = prompt
    return prompt


def _generate_audio(
    text: str,
    voice_type: str,
    lang: str,
    speed: float,
    num_step: int,
    ref_audio: Optional[str],
    ref_text: Optional[str],
) -> tuple[np.ndarray, int, str]:
    # Serialize GPU inference strictly (1 at a time) so concurrent banter + player TTS
    # never double VRAM usage, spill into shared RAM, or starve Skyrim's GPU frame budget.
    with _SYNTH_LOCK, torch.inference_mode():
        try:
            return _generate_audio_locked(
                text, voice_type, lang, speed, num_step, ref_audio, ref_text
            )
        finally:
            if _DEVICE.startswith("cuda") and torch.cuda.is_available():
                torch.cuda.empty_cache()


def _generate_audio_locked(
    text: str,
    voice_type: str,
    lang: str,
    speed: float,
    num_step: int,
    ref_audio: Optional[str],
    ref_text: Optional[str],
) -> tuple[np.ndarray, int, str]:
    model = _load_model()
    clean_speed = max(0.65, min(1.6, float(speed or 1.0)))
    clean_steps = max(8, min(64, int(num_step or _DEFAULT_NUM_STEP)))
    lang_code = "ru" if lang.strip().lower().startswith("ru") else "en"

    # 1. Explicit ref_audio passed in request
    if ref_audio and os.path.exists(ref_audio):
        cache_key = f"ref::{os.path.abspath(ref_audio)}::{ref_text or ''}"
        if cache_key in _PROMPT_CACHE:
            prompt = _PROMPT_CACHE[cache_key]
        else:
            kwargs = {"ref_audio": ref_audio}
            if ref_text and ref_text.strip():
                kwargs["ref_text"] = ref_text.strip()
            prompt = model.create_voice_clone_prompt(**kwargs)
            _PROMPT_CACHE[cache_key] = prompt
        audio = model.generate(
            text=text,
            voice_clone_prompt=prompt,
            num_step=clean_steps,
            speed=clean_speed,
            language=lang_code,
        )
        return np.asarray(audio[0], dtype=np.float32), 24000, f"ref:{Path(ref_audio).name}"

    # 2. Pre-encoded profile from data/omnivoice_profiles/manifest.json
    profile = _resolve_profile(voice_type, lang_code)
    if profile:
        pt_path = profile.get("prompt_pt")
        if pt_path:
            full_pt = Path(pt_path)
            if not full_pt.is_absolute():
                full_pt = _REPO_ROOT / full_pt
            if full_pt.exists():
                prompt = _get_or_load_prompt(model, str(full_pt))
                audio = model.generate(
                    text=text,
                    voice_clone_prompt=prompt,
                    num_step=clean_steps,
                    speed=clean_speed,
                    language_id=lang_code,
                )
                return np.asarray(audio[0], dtype=np.float32), 24000, f"pt:{full_pt.name}"

        prof_ref = profile.get("ref_audio")
        if prof_ref:
            full_ref = Path(prof_ref)
            if not full_ref.is_absolute():
                full_ref = _REPO_ROOT / full_ref
            if full_ref.exists():
                p_text = (profile.get("ref_text") or "").strip()
                cache_key = f"ref::{full_ref}::{p_text}"
                if cache_key in _PROMPT_CACHE:
                    prompt = _PROMPT_CACHE[cache_key]
                else:
                    kwargs = {"ref_audio": str(full_ref)}
                    if p_text:
                        kwargs["ref_text"] = p_text
                    prompt = model.create_voice_clone_prompt(**kwargs)
                    _PROMPT_CACHE[cache_key] = prompt
                audio = model.generate(
                    text=text,
                    voice_clone_prompt=prompt,
                    num_step=clean_steps,
                    speed=clean_speed,
                    language_id=lang_code,
                )
                return np.asarray(audio[0], dtype=np.float32), 24000, f"profile_wav:{full_ref.name}"

    # 3. Direct fallback to data/voice_references/{lang}/{voice_type}.wav
    fallback_wav = _resolve_fallback_ref_wav(voice_type, lang_code)
    if fallback_wav:
        cache_key = f"ref::{os.path.abspath(fallback_wav)}::"
        if cache_key in _PROMPT_CACHE:
            prompt = _PROMPT_CACHE[cache_key]
        else:
            prompt = model.create_voice_clone_prompt(ref_audio=fallback_wav)
            _PROMPT_CACHE[cache_key] = prompt
        audio = model.generate(
            text=text,
            voice_clone_prompt=prompt,
            num_step=clean_steps,
            speed=clean_speed,
            language=lang_code,
        )
        return np.asarray(audio[0], dtype=np.float32), 24000, f"fallback_wav:{Path(fallback_wav).name}"

    # 4. Auto voice fallback (no reference found)
    audio = model.generate(
        text=text,
        num_step=clean_steps,
        speed=clean_speed,
        language=lang_code,
    )
    return np.asarray(audio[0], dtype=np.float32), 24000, "auto_voice"


def _encode_audio(wav: np.ndarray, sr: int, fmt: str) -> tuple[bytes, str]:
    wav = np.clip(wav, -1.0, 1.0)
    if fmt.strip().lower() == "pcm":
        pcm16 = (wav * 32767.0).astype("<i2").tobytes()
        return pcm16, "audio/pcm"
    buf = io.BytesIO()
    sf.write(buf, wav, sr, format="WAV", subtype="PCM_16")
    return buf.getvalue(), "audio/wav"


@app.on_event("startup")
def _startup_preload():
    if os.environ.get("OMNIVOICE_PRELOAD", "1") != "0":
        _load_model()
        _load_manifest()


@app.get("/health")
def health():
    manifest = _load_manifest()
    profiles_count = 0
    for val in manifest.values():
        if isinstance(val, dict) and "ref_audio" not in val:
            profiles_count += len(val)
        else:
            profiles_count += 1
    gpu_name = torch.cuda.get_device_name(0) if torch.cuda.is_available() else "cpu"
    vram_mb = (
        round(torch.cuda.memory_allocated(0) / (1024 * 1024), 1)
        if _DEVICE.startswith("cuda") and torch.cuda.is_available()
        else 0.0
    )
    return {
        "ok": True,
        "ready": _MODEL is not None,
        "device": _DEVICE,
        "gpu": gpu_name,
        "model_id": _MODEL_ID,
        "vram_allocated_mb": vram_mb,
        "profiles_loaded": profiles_count,
        "cached_prompts": len(_PROMPT_CACHE),
    }


@app.post("/synthesize")
def synthesize(req: SynthesizeRequest):
    text = req.text.strip()
    if not text:
        raise HTTPException(status_code=400, detail="empty text")
    t0 = time.perf_counter()
    wav, sr, source = _generate_audio(
        text=text,
        voice_type=req.voice_type,
        lang=req.lang,
        speed=req.speed,
        num_step=req.num_step or _DEFAULT_NUM_STEP,
        ref_audio=req.ref_audio,
        ref_text=req.ref_text,
    )
    elapsed_s = max(time.perf_counter() - t0, 1e-4)
    audio_dur_s = len(wav) / float(sr)
    rtf = elapsed_s / max(audio_dur_s, 1e-4)
    payload, media_type = _encode_audio(wav, sr, req.format)
    return Response(
        content=payload,
        media_type=media_type,
        headers={
            "X-OmniVoice-Device": _DEVICE,
            "X-OmniVoice-Source": source,
            "X-OmniVoice-Elapsed-Ms": str(int(elapsed_s * 1000)),
            "X-OmniVoice-Audio-Sec": f"{audio_dur_s:.2f}",
            "X-OmniVoice-RTF": f"{rtf:.3f}",
        },
    )


@app.post("/v1/audio/speech")
def openai_audio_speech(req: OpenAiSpeechRequest):
    text = req.input.strip()
    if not text:
        raise HTTPException(status_code=400, detail="empty input")
    lang = "ru" if req.voice.lower().startswith("ru/") else "en"
    t0 = time.perf_counter()
    wav, sr, source = _generate_audio(
        text=text,
        voice_type=req.voice,
        lang=lang,
        speed=req.speed,
        num_step=_DEFAULT_NUM_STEP,
        ref_audio=None,
        ref_text=None,
    )
    elapsed_s = max(time.perf_counter() - t0, 1e-4)
    audio_dur_s = len(wav) / float(sr)
    rtf = elapsed_s / max(audio_dur_s, 1e-4)
    payload, media_type = _encode_audio(wav, sr, req.response_format)
    return Response(
        content=payload,
        media_type=media_type,
        headers={
            "X-OmniVoice-Device": _DEVICE,
            "X-OmniVoice-Source": source,
            "X-OmniVoice-Elapsed-Ms": str(int(elapsed_s * 1000)),
            "X-OmniVoice-RTF": f"{rtf:.3f}",
        },
    )


if __name__ == "__main__":
    host = os.environ.get("OMNIVOICE_HOST", "127.0.0.1")
    port = int(os.environ.get("OMNIVOICE_PORT", "8789"))
    uvicorn.run(app, host=host, port=port, log_level="info")
