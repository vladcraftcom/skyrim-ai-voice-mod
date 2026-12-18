"""Live RTX 4060 CUDA Proof for Self-Trained BSA RVC v2 Models (M47-4, journal#845).

Converts pitch-matched Russian speech through our freshly 150-epoch BSA-trained models:
  1. `ru/malenord@v5` — Денис Шведов (Ralof / Balgruuf / Alvor / Vilkas)
  2. `ru/femaleeventoned@v3` — Мария Овчинникова (Lydia / Arcadia)

Emits planned callback `voice:m47_self_trained_live_proof` when `MULTITOOL_CALLBACK_URL` is set.
"""

from __future__ import annotations

import io
import json
import math
import os
import struct
import subprocess
import sys
import time
import uuid
import wave
from pathlib import Path
from typing import Any, Dict, List, Optional

import requests

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[1]
MODELS_DIR = ROOT / "data" / "rvc_models"
MANIFEST_PATH = MODELS_DIR / "manifest.json"
SERVER_SCRIPT = ROOT / "tools" / "rvc_server" / "server.py"
PORT = 17426
BASE_URL = f"http://127.0.0.1:{PORT}"


def load_openai_key() -> Optional[str]:
    for k in ("OPENAI_API_KEY", "LLM_API_KEY"):
        val = os.environ.get(k, "").strip()
        if val.startswith("sk-"):
            return val
    env_file = ROOT / ".env"
    if env_file.exists():
        for line in env_file.read_text(encoding="utf-8", errors="ignore").splitlines():
            line = line.strip()
            for prefix in ("OPENAI_API_KEY=", "LLM_API_KEY="):
                if line.startswith(prefix):
                    v = line[len(prefix) :].strip().strip('"').strip("'")
                    if v.startswith("sk-"):
                        return v
    return None


def synthesize_source_wav(text: str, voice: str, dest: Path, fallback: Path) -> Path:
    api_key = load_openai_key()
    if api_key:
        try:
            resp = requests.post(
                "https://api.openai.com/v1/audio/speech",
                headers={"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"},
                json={"model": "gpt-4o-mini-tts", "voice": voice, "input": text, "response_format": "wav"},
                timeout=30,
            )
            if resp.status_code == 200 and len(resp.content) > 4096:
                dest.write_bytes(resp.content)
                print(f"  [TTS-SRC] {dest.name} ({len(resp.content)} bytes, voice={voice})", flush=True)
                return dest
        except Exception as exc:
            print(f"  [WARN] OpenAI TTS source failed ({exc}), using fallback {fallback.name}", flush=True)
    return fallback


def wav_rms(wav_bytes: bytes) -> float:
    with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
        frames = wf.readframes(wf.getnframes())
    if len(frames) < 2:
        return 0.0
    n = len(frames) // 2
    samples = struct.unpack("<" + "h" * n, frames[: n * 2])
    return math.sqrt(sum(s * s for s in samples) / float(n))


def wait_health(timeout_secs: int = 60) -> Dict[str, Any]:
    deadline = time.time() + timeout_secs
    while time.time() < deadline:
        try:
            r = requests.get(f"{BASE_URL}/health", timeout=2)
            if r.status_code == 200:
                return r.json()
        except Exception:
            pass
        time.sleep(0.5)
    raise RuntimeError("RVC server failed to become healthy within timeout")


def main() -> int:
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8-sig"))

    ru_male_src = synthesize_source_wav(
        "Эй, ты! Наконец-то очнулся. Добро пожаловать в Вайтран, друг — Драконий Предел всегда открыт для честного норда.",
        voice="echo",
        dest=MODELS_DIR / "smoke_m47_src_ru_malenord.wav",
        fallback=MODELS_DIR / "smoke_m46_src_ru_ulfric.wav",
    )
    ru_female_src = synthesize_source_wav(
        "Я твой хускарл, мой тан. Поклялась нести твоё бремя и защищать тебя на дорогах Скайрима, куда бы ты ни пошёл.",
        voice="coral",
        dest=MODELS_DIR / "smoke_m47_src_ru_femaleeventoned.wav",
        fallback=MODELS_DIR / "smoke_m45_ru_femalenord_shitova.wav",
    )

    targets = [
        ("ru", "malenord", ru_male_src, MODELS_DIR / "smoke_m47_ru_malenord_bsa_150e.wav"),
        ("ru", "femaleeventoned", ru_female_src, MODELS_DIR / "smoke_m47_ru_femaleeventoned_bsa_150e.wav"),
    ]

    proc = None
    log_f = None
    try:
        health = wait_health(timeout_secs=2)
        print("[M47-4] Reusing running RVC server:", health, flush=True)
    except Exception:
        print("[M47-4] Launching local RVC CUDA server on port 17426...", flush=True)
        env = os.environ.copy()
        env["RVC_PORT"] = str(PORT)
        env["RVC_MODELS_DIR"] = str(MODELS_DIR)
        log_f = open(MODELS_DIR / "smoke_m47_server.log", "wb")
        proc = subprocess.Popen(
            [sys.executable, str(SERVER_SCRIPT)],
            cwd=str(ROOT),
            env=env,
            stdout=log_f,
            stderr=subprocess.STDOUT,
        )
        health = wait_health(timeout_secs=60)
        print("[M47-4] RVC server healthy:", health, flush=True)

    results: List[Dict[str, Any]] = []
    try:
        for lang, vt, src_wav, out_wav in targets:
            entry = manifest[lang][vt]
            pth = entry["pth_path"]
            idx = entry.get("index_path", "")
            idx_rate = float(entry.get("index_rate", 0.75))
            assert entry.get("source_repo") == "local-bsa-trained", f"expected local-bsa-trained for {lang}/{vt}"
            assert Path(pth).exists(), f"missing pth: {pth}"
            assert idx and Path(idx).exists(), f"missing index: {idx}"

            wav_in = src_wav.read_bytes()
            t0 = time.perf_counter()
            resp = requests.post(
                f"{BASE_URL}/convert_wav",
                data=wav_in,
                headers={
                    "Content-Type": "audio/wav",
                    "X-Voice-Type": vt,
                    "X-Lang": lang,
                    "X-Pth-Path": pth,
                    "X-Index-Path": idx,
                    "X-F0-Up-Key": str(entry.get("f0_up_key", 0)),
                    "X-Index-Rate": f"{idx_rate:.2f}",
                },
                timeout=60,
            )
            elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            assert resp.status_code == 200, f"HTTP {resp.status_code} for {lang}/{vt}"
            passthrough = resp.headers.get("X-Passthrough", "true").lower() == "true"
            assert not passthrough, f"Expected real RVC conversion (passthrough=false) for {lang}/{vt}!"
            rms = round(wav_rms(resp.content), 1)
            assert rms > 500.0, f"Output audio too quiet (rms={rms}) for {lang}/{vt}"
            out_wav.write_bytes(resp.content)
            rec = {
                "voice": f"{lang}/{vt}",
                "version": entry.get("version"),
                "actor": entry.get("actor_name"),
                "index_rate": idx_rate,
                "ms": elapsed_ms,
                "bytes": len(resp.content),
                "rms": rms,
                "passthrough": passthrough,
                "out": str(out_wav),
            }
            results.append(rec)
            print("  [PASS]", json.dumps(rec, ensure_ascii=False), flush=True)
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except Exception:
                proc.kill()
        if log_f is not None:
            log_f.close()

    payload = {"health": health, "results": results}
    cb_url = os.environ.get("MULTITOOL_CALLBACK_URL", "").strip()
    if cb_url:
        requests.post(
            cb_url,
            json={
                "uuid": str(uuid.uuid4()),
                "type": "notification",
                "label": "voice:m47_self_trained_live_proof",
                "text": json.dumps(payload, ensure_ascii=False),
            },
            timeout=10,
        )
    print("\n[M47-4 LIVE PROOF OK]", json.dumps(payload, ensure_ascii=False), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
