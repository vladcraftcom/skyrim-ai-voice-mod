"""Contract & Docker Compose validation tests for tools/rvc_server (M42-2)."""

from __future__ import annotations

import os
import sys
import tempfile
from pathlib import Path

import yaml
from fastapi.testclient import TestClient

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import server  # noqa: E402


def test_rvc_server_http_ws_and_container_resolution():
    client = TestClient(server.app)

    # 1. /health
    resp = client.get("/health")
    assert resp.status_code == 200
    body = resp.json()
    assert body["ok"] is True
    assert "device" in body

    # 2. Container path resolution (RVC_MODELS_DIR)
    with tempfile.TemporaryDirectory() as td:
        en_dir = Path(td) / "en"
        en_dir.mkdir(parents=True)
        pth = en_dir / "maleguard.pth"
        idx = en_dir / "maleguard.index"
        pth.write_bytes(b"fake_pth")
        idx.write_bytes(b"fake_idx")
        old_dir = os.environ.get("RVC_MODELS_DIR")
        os.environ["RVC_MODELS_DIR"] = td
        try:
            r_pth, r_idx = server.resolve_rvc_model_paths(
                pth_path=r"C:\nonexistent\maleguard.pth",
                lang="ru",
                voice_type="MaleGuard",
            )
            assert r_pth == str(pth)
            assert r_idx == str(idx)
        finally:
            if old_dir is None:
                os.environ.pop("RVC_MODELS_DIR", None)
            else:
                os.environ["RVC_MODELS_DIR"] = old_dir

    # 3. /convert_pcm passthrough when model missing
    pcm_in = bytes([0x12, 0x34] * 120)
    r_pcm = client.post(
        "/convert_pcm",
        content=pcm_in,
        headers={"X-Voice-Type": "missing_voice", "X-Lang": "ru", "X-Sample-Rate": "24000"},
    )
    assert r_pcm.status_code == 200
    assert r_pcm.content == pcm_in
    assert r_pcm.headers["x-passthrough"] == "true"

    # 4. /convert_wav passthrough when model missing
    wav_in = server._pcm16_to_wav(pcm_in, 24000)
    r_wav = client.post(
        "/convert_wav",
        content=wav_in,
        headers={"X-Voice-Type": "missing_voice", "X-Lang": "en"},
    )
    assert r_wav.status_code == 200
    assert r_wav.content == wav_in
    assert r_wav.headers["x-passthrough"] == "true"

    # 5. /ws/convert binary streaming WebSocket round-trip
    with client.websocket_connect("/ws/convert?voice_type=missing_voice&lang=ru&sample_rate=24000") as ws:
        ws.send_bytes(pcm_in)
        out = ws.receive_bytes()
        assert out == pcm_in


def test_docker_compose_files_have_gpu_and_cpu_profiles():
    compose_files = [
        ROOT / "docker-compose.yml",
        ROOT / "tools" / "xtts_server" / "docker-compose.yml",
        ROOT / "tools" / "rvc_server" / "docker-compose.yml",
    ]
    for cf in compose_files:
        assert cf.exists(), f"Missing compose file: {cf}"
        parsed = yaml.safe_load(cf.read_text(encoding="utf-8"))
        services = parsed.get("services", {})
        profiles = set()
        for svc in services.values():
            for p in svc.get("profiles", []):
                profiles.add(p)
        assert "gpu" in profiles, f"{cf} must define gpu profile"
        assert "cpu" in profiles, f"{cf} must define cpu profile"

    for df in [ROOT / "tools" / "xtts_server" / "Dockerfile", ROOT / "tools" / "rvc_server" / "Dockerfile"]:
        assert df.exists(), f"Missing Dockerfile: {df}"
        text = df.read_text(encoding="utf-8")
        assert ("FROM python:3.11-slim" in text) or ("FROM python:3.10-slim" in text)
        assert "HEALTHCHECK" in text


if __name__ == "__main__":
    test_rvc_server_http_ws_and_container_resolution()
    test_docker_compose_files_have_gpu_and_cpu_profiles()
    print("RVC_SERVER_AND_DOCKER_CONTRACT_OK")
