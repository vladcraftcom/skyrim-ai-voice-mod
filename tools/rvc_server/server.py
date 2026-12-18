"""Portable Streaming RVC v2 Voice-to-Voice Microservice for Skyrim AI Voice Mod (M42-2).

Supports both:
- NVIDIA CUDA GPUs (e.g. RTX 4060, ~90-250ms/chunk with RMVPE), and
- CPU / Unified-Memory Linux hosts (e.g. 48GB Linux box, auto CUDA -> CPU fallback).

Exposes:
- GET  /health       -> device, GPU name, loaded model cache status
- POST /convert_pcm  -> raw 16-bit LE mono PCM chunk -> converted 16-bit LE mono PCM
- POST /convert_wav  -> RIFF/WAVE bytes -> converted RIFF/WAVE bytes
- WS   /ws/convert   -> persistent binary PCM streaming WebSocket
"""

from __future__ import annotations

import collections
import io
import os
import tempfile
import time
import wave
from pathlib import Path
from typing import Any, Optional, Tuple

import numpy as np
import soundfile as sf
import uvicorn
from fastapi import FastAPI, Header, Request, WebSocket, WebSocketDisconnect
from fastapi.responses import Response

app = FastAPI(title="Skyrim AI Streaming RVC v2 Voice-to-Voice Server")

_MAX_CACHED_MODELS = int(os.environ.get("RVC_MAX_CACHED_MODELS", "8"))
_MODEL_CACHE: "collections.OrderedDict[str, Any]" = collections.OrderedDict()


def _detect_device() -> Tuple[str, str]:
    override = os.environ.get("RVC_DEVICE", "").strip().lower()
    try:
        import torch

        has_cuda = torch.cuda.is_available()
        gpu_name = torch.cuda.get_device_name(0) if has_cuda else "cpu"
        if override in ("cpu", "cuda", "cuda:0"):
            return override, gpu_name
        return ("cuda:0" if has_cuda else "cpu"), gpu_name
    except Exception:
        return (override or "cpu"), "cpu"


_DEVICE, _GPU_NAME = _detect_device()


def resolve_rvc_model_paths(
    pth_path: str = "",
    index_path: str = "",
    lang: str = "en",
    voice_type: str = "",
) -> Tuple[Optional[str], Optional[str]]:
    """Resolves `.pth` and optional `.index` on local host OR inside Docker `/app/rvc_models`."""
    candidates = []
    if pth_path:
        candidates.append((os.path.abspath(pth_path), os.path.abspath(index_path) if index_path else None))

    models_dir = os.environ.get("RVC_MODELS_DIR", "/app/rvc_models")
    if voice_type and os.path.isdir(models_dir):
        vt = voice_type.strip().lower()
        langs = [lang.lower()[:2], "en", "ru"] if lang else ["en", "ru"]
        seen = set()
        for l_try in langs:
            if l_try in seen:
                continue
            seen.add(l_try)
            flat_pth = os.path.join(models_dir, l_try, f"{vt}.pth")
            flat_idx = os.path.join(models_dir, l_try, f"{vt}.index")
            candidates.append((flat_pth, flat_idx if os.path.exists(flat_idx) else None))
            sub_dir = os.path.join(models_dir, l_try, vt)
            if os.path.isdir(sub_dir):
                found_pth = None
                found_idx = None
                for fn in sorted(os.listdir(sub_dir)):
                    fl = fn.lower()
                    if fl.endswith(".pth") and not found_pth:
                        found_pth = os.path.join(sub_dir, fn)
                    elif fl.endswith(".index") and not found_idx:
                        found_idx = os.path.join(sub_dir, fn)
                if found_pth:
                    candidates.append((found_pth, found_idx))

    for pth, idx in candidates:
        if pth and os.path.exists(pth):
            return pth, (idx if idx and os.path.exists(idx) else None)
    return None, None


def _get_rvc_instance(pth_path: str, index_path: Optional[str], f0_up_key: int, index_rate: float):
    """Loads & LRU-caches an RVCInference instance for `pth_path`."""
    if pth_path in _MODEL_CACHE:
        inst = _MODEL_CACHE.pop(pth_path)
        _MODEL_CACHE[pth_path] = inst
        return inst

    from rvc_python.infer import RVCInference

    rvc = RVCInference(device=_DEVICE)
    rvc.load_model(pth_path, index_path=index_path or "")
    rvc.set_params(
        f0method=os.environ.get("RVC_F0_METHOD", "rmvpe"),
        f0up_key=f0_up_key,
        index_rate=index_rate,
        filter_radius=3,
        resample_sr=0,
        rms_mix_rate=0.25,
        protect=0.33,
    )
    _MODEL_CACHE[pth_path] = rvc
    while len(_MODEL_CACHE) > _MAX_CACHED_MODELS:
        _MODEL_CACHE.popitem(last=False)
    return rvc


def _convert_wav_bytes(
    wav_bytes: bytes,
    pth_path: str,
    index_path: str,
    lang: str,
    voice_type: str,
    f0_up_key: int,
    index_rate: float,
) -> Tuple[bytes, bool]:
    """Returns `(output_wav_bytes, passthrough)`."""
    resolved_pth, resolved_idx = resolve_rvc_model_paths(pth_path, index_path, lang, voice_type)
    if not resolved_pth:
        return wav_bytes, True

    effective_index_rate = index_rate if resolved_idx else 0.0
    try:
        rvc = _get_rvc_instance(resolved_pth, resolved_idx, f0_up_key, effective_index_rate)
    except Exception:
        return wav_bytes, True

    with tempfile.TemporaryDirectory(prefix="skyrim_rvc_") as td:
        in_wav = os.path.join(td, "in.wav")
        out_wav = os.path.join(td, "out.wav")
        with open(in_wav, "wb") as f:
            f.write(wav_bytes)
        try:
            rvc.infer_file(in_wav, out_wav)
            if os.path.exists(out_wav) and os.path.getsize(out_wav) >= 44:
                with open(out_wav, "rb") as f:
                    return f.read(), False
        except Exception:
            pass
    return wav_bytes, True


def _pcm16_to_wav(pcm16_le: bytes, sample_rate: int) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm16_le)
    return buf.getvalue()


def _wav_to_pcm16(wav_bytes: bytes, target_sr: int) -> bytes:
    data, sr = sf.read(io.BytesIO(wav_bytes), dtype="float32", always_2d=False)
    if data.ndim > 1:
        data = np.mean(data, axis=1)
    if sr != target_sr and len(data) > 1:
        x_old = np.linspace(0.0, 1.0, len(data), endpoint=False)
        new_len = max(1, int(round(len(data) * (target_sr / float(sr)))))
        x_new = np.linspace(0.0, 1.0, new_len, endpoint=False)
        data = np.interp(x_new, x_old, data).astype(np.float32)
    pcm16 = np.clip(data * 32767.0, -32768.0, 32767.0).astype("<i2")
    return pcm16.tobytes()


@app.get("/health")
def health():
    return {
        "ok": True,
        "device": _DEVICE,
        "gpu": _GPU_NAME,
        "cached_models": len(_MODEL_CACHE),
        "models_dir": os.environ.get("RVC_MODELS_DIR", "/app/rvc_models"),
    }


@app.post("/convert_pcm")
async def convert_pcm(
    request: Request,
    x_voice_type: str = Header(default=""),
    x_lang: str = Header(default="en"),
    x_pth_path: str = Header(default=""),
    x_index_path: str = Header(default=""),
    x_sample_rate: int = Header(default=24000),
    x_f0_up_key: int = Header(default=0),
    x_index_rate: float = Header(default=0.75),
):
    t0 = time.perf_counter()
    pcm_in = await request.body()
    if not pcm_in:
        return Response(content=b"", media_type="application/octet-stream")
    wav_in = _pcm16_to_wav(pcm_in, x_sample_rate)
    wav_out, passthrough = _convert_wav_bytes(
        wav_in, x_pth_path, x_index_path, x_lang, x_voice_type, x_f0_up_key, x_index_rate
    )
    pcm_out = pcm_in if passthrough else _wav_to_pcm16(wav_out, x_sample_rate)
    elapsed_ms = int((time.perf_counter() - t0) * 1000)
    return Response(
        content=pcm_out,
        media_type="application/octet-stream",
        headers={
            "X-Voice-Type": x_voice_type,
            "X-Passthrough": "true" if passthrough else "false",
            "X-Latency-Ms": str(elapsed_ms),
            "X-Device": _DEVICE,
        },
    )


@app.post("/convert_wav")
async def convert_wav(
    request: Request,
    x_voice_type: str = Header(default=""),
    x_lang: str = Header(default="en"),
    x_pth_path: str = Header(default=""),
    x_index_path: str = Header(default=""),
    x_f0_up_key: int = Header(default=0),
    x_index_rate: float = Header(default=0.75),
):
    t0 = time.perf_counter()
    wav_in = await request.body()
    if len(wav_in) < 44:
        return Response(content=wav_in, media_type="audio/wav")
    wav_out, passthrough = _convert_wav_bytes(
        wav_in, x_pth_path, x_index_path, x_lang, x_voice_type, x_f0_up_key, x_index_rate
    )
    elapsed_ms = int((time.perf_counter() - t0) * 1000)
    return Response(
        content=wav_out,
        media_type="audio/wav",
        headers={
            "X-Voice-Type": x_voice_type,
            "X-Passthrough": "true" if passthrough else "false",
            "X-Latency-Ms": str(elapsed_ms),
            "X-Device": _DEVICE,
        },
    )


@app.websocket("/ws/convert")
async def ws_convert(ws: WebSocket):
    """Persistent binary PCM streaming WebSocket.
    Query params: `voice_type`, `lang`, `sample_rate`, `f0_up_key`, `index_rate`.
    Each incoming binary message is a 16-bit LE mono PCM chunk; server replies with converted PCM.
    """
    await ws.accept()
    qp = ws.query_params
    voice_type = qp.get("voice_type", "")
    lang = qp.get("lang", "en")
    sample_rate = int(qp.get("sample_rate", "24000"))
    f0_up_key = int(qp.get("f0_up_key", "0"))
    index_rate = float(qp.get("index_rate", "0.75"))
    try:
        while True:
            pcm_in = await ws.receive_bytes()
            if not pcm_in:
                continue
            wav_in = _pcm16_to_wav(pcm_in, sample_rate)
            wav_out, passthrough = _convert_wav_bytes(
                wav_in, "", "", lang, voice_type, f0_up_key, index_rate
            )
            pcm_out = pcm_in if passthrough else _wav_to_pcm16(wav_out, sample_rate)
            await ws.send_bytes(pcm_out)
    except WebSocketDisconnect:
        pass


if __name__ == "__main__":
    host = os.environ.get("RVC_HOST", "0.0.0.0")
    port = int(os.environ.get("RVC_PORT", "17426"))
    uvicorn.run(app, host=host, port=port, log_level="info")
