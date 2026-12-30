# Portable Docker image for Skyrim AI Voice Mod — XTTS-v2 Zero-Shot Voice Cloning Server
# Supports both NVIDIA CUDA GPUs and CPU / Unified-Memory Linux hosts (auto-detects CUDA -> CPU fallback).
FROM python:3.11-slim

ARG TORCH_INDEX_URL=https://download.pytorch.org/whl/cu124

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    COQUI_TOS_AGREED=1 \
    XTTS_HOST=0.0.0.0 \
    XTTS_PORT=17425

RUN apt-get update && apt-get install -y --no-install-recommends \
    ffmpeg \
    libsndfile1 \
    curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

RUN pip install --no-cache-dir --index-url ${TORCH_INDEX_URL} \
    torch==2.5.1 torchaudio==2.5.1 \
    && pip install --no-cache-dir \
    "coqui-tts>=0.25.0" fastapi uvicorn soundfile numpy "transformers<4.47"

COPY server.py /app/server.py

EXPOSE 17425

HEALTHCHECK --interval=30s --timeout=10s --start-period=120s --retries=5 \
    CMD curl -fsS http://127.0.0.1:17425/health || exit 1

CMD ["python", "/app/server.py"]
