"""Local CUDA XTTS-v2 Zero-Shot Voice Cloning Microservice for Skyrim AI Voice Mod (M41-3).

Caches per-VoiceType speaker conditioning latents `(gpt_cond_latent, speaker_embedding)` in VRAM
so repeated lines for any Skyrim NPC synthesize in ~0.4-0.8s on an RTX 4060 (8GB VRAM).
"""

from __future__ import annotations

import io
import os
import time
from pathlib import Path
from typing import Dict, Tuple

import numpy as np
import soundfile as sf
import torch
import uvicorn
from fastapi import FastAPI, HTTPException
from fastapi.responses import Response
from pydantic import BaseModel

os.environ.setdefault("COQUI_TOS_AGREED", "1")

app = FastAPI(title="Skyrim AI XTTS-v2 CUDA Voice Clone Server")

_MODEL = None
_DEVICE = "cuda" if torch.cuda.is_available() else "cpu"
_LATENT_CACHE: Dict[str, Tuple[torch.Tensor, torch.Tensor]] = {}


class SynthesizeRequest(BaseModel):
    text: str
    lang: str = "ru"
    voice_type: str = "malenord"
    speaker_wav: str


def _load_model():
    global _MODEL
    if _MODEL is not None:
        return _MODEL
    from TTS.tts.configs.xtts_config import XttsConfig
    from TTS.tts.models.xtts import Xtts
    from TTS.utils.manage import ModelManager

    mgr = ModelManager()
    model_path, _, _ = mgr.download_model("tts_models/multilingual/multi-dataset/xtts_v2")
    config = XttsConfig()
    config.load_json(str(Path(model_path) / "config.json"))
    model = Xtts.init_from_config(config)
    model.load_checkpoint(config, checkpoint_dir=str(model_path), eval=True)
    model.to(_DEVICE)
    _MODEL = model
    return _MODEL


def _get_speaker_latents(
    model, speaker_wav: str, lang: str = "en", voice_type: str = ""
) -> Tuple[torch.Tensor, torch.Tensor]:
    candidates = [os.path.abspath(speaker_wav)] if speaker_wav else []
    refs_dir = os.environ.get("XTTS_VOICE_REFS_DIR", "/app/voice_references")
    if voice_type and os.path.isdir(refs_dir):
        vt = voice_type.strip().lower()
        for l_try in ([lang, "en", "ru"] if lang else ["en", "ru"]):
            for ext in ("wav", "mp3", "xwm"):
                candidates.append(os.path.join(refs_dir, l_try, f"{vt}.{ext}"))
    resolved = next((p for p in candidates if os.path.exists(p)), None)
    if not resolved:
        raise FileNotFoundError(f"Speaker reference not found: {speaker_wav} (checked {refs_dir})")
    if resolved in _LATENT_CACHE:
        return _LATENT_CACHE[resolved]
    gpt_cond_latent, speaker_embedding = model.get_conditioning_latents(audio_path=[resolved])
    _LATENT_CACHE[resolved] = (gpt_cond_latent, speaker_embedding)
    return gpt_cond_latent, speaker_embedding


@app.get("/health")
def health():
    gpu_name = torch.cuda.get_device_name(0) if torch.cuda.is_available() else "cpu"
    return {
        "ok": True,
        "device": _DEVICE,
        "gpu": gpu_name,
        "model_loaded": _MODEL is not None,
        "cached_voices": len(_LATENT_CACHE),
    }


@app.post("/synthesize")
def synthesize(req: SynthesizeRequest):
    text = req.text.strip()
    if not text:
        raise HTTPException(status_code=400, detail="empty text")
    t0 = time.perf_counter()
    model = _load_model()
    lang = "ru" if req.lang.lower().startswith("ru") else "en"
    try:
        gpt_cond_latent, speaker_embedding = _get_speaker_latents(
            model, req.speaker_wav, lang=lang, voice_type=req.voice_type
        )
    except FileNotFoundError as exc:
        raise HTTPException(status_code=404, detail=str(exc))

    out = model.inference(
        text=text,
        language=lang,
        gpt_cond_latent=gpt_cond_latent,
        speaker_embedding=speaker_embedding,
        temperature=0.65,
        speed=1.05,
        enable_text_splitting=True,
    )
    wav = np.asarray(out["wav"], dtype=np.float32)
    buf = io.BytesIO()
    sf.write(buf, wav, 24000, format="WAV", subtype="PCM_16")
    elapsed_ms = int((time.perf_counter() - t0) * 1000)
    return Response(
        content=buf.getvalue(),
        media_type="audio/wav",
        headers={
            "X-Voice-Type": req.voice_type,
            "X-Latency-Ms": str(elapsed_ms),
            "X-Device": _DEVICE,
        },
    )


if __name__ == "__main__":
    host = os.environ.get("XTTS_HOST", "127.0.0.1")
    port = int(os.environ.get("XTTS_PORT", "17425"))
    _load_model()
    uvicorn.run(app, host=host, port=port, log_level="info")
