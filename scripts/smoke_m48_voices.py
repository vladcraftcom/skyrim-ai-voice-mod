"""Live RTX 4060 CUDA RVC Proof Generator for M48 Clean BSA Self-Trained Voices (journal#857, #859).

Usage:
  python scripts/smoke_m48_voices.py --voices ru:malenord --callback-label voice:m48_malenord_clean_verified
  python scripts/smoke_m48_voices.py --voices ru:femalecommander,ru:malecommander,ru:femaledarkelf,ru:dlc2maledarkelfcommoner --callback-label voice:m48_ru_core_live_proof
"""

from __future__ import annotations

import argparse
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
from typing import Any, Dict, List, Optional, Tuple

import requests

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[1]
MODELS_DIR = ROOT / "data" / "rvc_models"
MANIFEST_PATH = MODELS_DIR / "manifest.json"
SERVER_SCRIPT = ROOT / "tools" / "rvc_server" / "server.py"
PORT = 17426
BASE_URL = f"http://127.0.0.1:{PORT}"

VOICE_PROMPTS: Dict[Tuple[str, str], Tuple[str, str, str]] = {
    (
        "ru",
        "malenord",
    ): (
        "echo",
        "Ярл Балгруф приветствует тебя в Драконьем Пределе, друг. Пока я правлю Вайтраном, в этих стенах чтут честь и слово норда.",
        "smoke_m48_ru_malenord_clean_v6.wav",
    ),
    (
        "ru",
        "femalecommander",
    ): (
        "sage",
        "Соратники не боятся ни холода, ни клинка. Если хочешь доказать свою доблесть, выходи на охоту вместе со мной.",
        "smoke_m48_ru_femalecommander_150e.wav",
    ),
    (
        "ru",
        "malecommander",
    ): (
        "ash",
        "Слушай приказ! Укрепить северные ворота и доложить о каждом отряде, который подойдёт к стенам города до рассвета.",
        "smoke_m48_ru_malecommander_150e.wav",
    ),
    (
        "ru",
        "femaledarkelf",
    ): (
        "coral",
        "Будь осторожен в Вайтране, чужеземец. Я лично отвечаю за безопасность ярла, и ни один клинок не пройдёт мимо меня незамеченным.",
        "smoke_m48_ru_femaledarkelf_150e.wav",
    ),
    (
        "ru",
        "dlc2maledarkelfcommoner",
    ): (
        "echo",
        "На Солстхейме пепел не утихает ни на день, но данмеры Вороньей Скалы привыкли выживать там, где другие сдаются.",
        "smoke_m48_ru_dlc2maledarkelfcommoner_150e.wav",
    ),
    (
        "ru",
        "maleuniquetullius",
    ): (
        "ash",
        "Легион держит порядок в Скайриме не речами, а дисциплиной. Ульфрик играет с огнём, но Империя закончит эту войну.",
        "smoke_m49_ru_tullius_150e.wav",
    ),
    (
        "ru",
        "dlc1seranavoice",
    ): (
        "coral",
        "Странно снова видеть солнце над Скайримом после стольких веков в склепе. Спасибо, что не оставил меня там.",
        "smoke_m49_ru_serana_150e.wav",
    ),
    (
        "ru",
        "cruniquepaarthurnax",
    ): (
        "ash",
        "Дрем йол лок, Довакин. Что лучше — родиться добрым, или преодолеть свою злую природу великим усилием воли?",
        "smoke_m49_ru_paarthurnax_150e.wav",
    ),
    (
        "en",
        "maleuniqueulfric",
    ): (
        "ash",
        "Skyrim belongs to the Nords! Stand with Windhelm, and we shall reclaim our honor and freedom from the Empire.",
        "smoke_m49_en_ulfric_150e.wav",
    ),
}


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


def synthesize_source_wav(text: str, voice: str, speed: float, dest: Path, fallback: Path) -> Path:
    if dest.exists() and dest.stat().st_size > 10_000:
        return dest
    api_key = load_openai_key()
    if api_key:
        try:
            resp = requests.post(
                "https://api.openai.com/v1/audio/speech",
                headers={"Authorization": f"Bearer {api_key}", "Content-Type": "application/json"},
                json={
                    "model": "gpt-4o-mini-tts",
                    "voice": voice,
                    "speed": speed,
                    "input": text,
                    "response_format": "wav",
                },
                timeout=30,
            )
            if resp.status_code == 200 and len(resp.content) > 4096:
                dest.write_bytes(resp.content)
                print(f"  [TTS-SRC] {dest.name} ({len(resp.content)} bytes, voice={voice}, speed={speed:.2f}x)", flush=True)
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
    ap = argparse.ArgumentParser(description="Live RTX 4060 RVC Proof Runner (M48/M49)")
    ap.add_argument("--voices", required=True, help="Comma-separated lang:voice_type list")
    ap.add_argument("--callback-label", required=True, help="Callback label to emit")
    ap.add_argument("--speed", type=float, default=1.28, help="OpenAI TTS speaking speed (0.25..=1.50)")
    args = ap.parse_args()
    speed = max(0.25, min(1.50, float(args.speed)))
    speed_tag = int(round(speed * 100))

    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8-sig"))
    targets = []
    for item in [s.strip() for s in args.voices.split(",") if s.strip()]:
        lang, vt = item.split(":", 1)
        lang, vt = lang.strip().lower(), vt.strip().lower()
        base_voice, prompt_text, out_name = VOICE_PROMPTS.get(
            (lang, vt),
            ("echo", "Скайрим для нордов, друг. Времена нынче неспокойные.", f"smoke_m49_{lang}_{vt}.wav"),
        )
        if speed_tag != 100:
            stem = Path(out_name).stem
            out_name = f"{stem}_s{speed_tag}.wav"
        src_dest = MODELS_DIR / f"smoke_m49_src_{lang}_{vt}_s{speed_tag}.wav"
        fallback = MODELS_DIR / "smoke_m47_src_ru_malenord.wav"
        src_wav = synthesize_source_wav(prompt_text, base_voice, speed, src_dest, fallback)
        targets.append((lang, vt, src_wav, MODELS_DIR / out_name))

    proc = None
    log_f = None
    try:
        health = wait_health(timeout_secs=2)
        print("[M48-PROOF] Reusing running RVC server:", health, flush=True)
    except Exception:
        print("[M48-PROOF] Launching local RVC CUDA server on port 17426...", flush=True)
        env = os.environ.copy()
        env["RVC_PORT"] = str(PORT)
        env["RVC_MODELS_DIR"] = str(MODELS_DIR)
        log_f = open(MODELS_DIR / "smoke_m48_server.log", "wb")
        proc = subprocess.Popen(
            [sys.executable, str(SERVER_SCRIPT)],
            cwd=str(ROOT),
            env=env,
            stdout=log_f,
            stderr=subprocess.STDOUT,
        )
        health = wait_health(timeout_secs=60)
        print("[M48-PROOF] RVC server healthy:", health, flush=True)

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
                "label": args.callback_label,
                "text": json.dumps(payload, ensure_ascii=False),
            },
            timeout=10,
        )
    print("\n[M48-PROOF OK]", json.dumps(payload, ensure_ascii=False), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
