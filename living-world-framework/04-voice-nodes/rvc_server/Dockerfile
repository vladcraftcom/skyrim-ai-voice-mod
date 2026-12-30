# Portable Docker image for Skyrim AI Voice Mod — Streaming RVC v2 Voice-to-Voice Server
# Supports both NVIDIA CUDA GPUs (RTX 4060) and CPU / Unified-Memory Linux hosts (48GB Linux).
# Uses Python 3.10 for full fairseq==0.12.2 / rvc-python compatibility.
FROM python:3.10-slim

ARG TORCH_INDEX_URL=https://download.pytorch.org/whl/cu124

ENV PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    RVC_HOST=0.0.0.0 \
    RVC_PORT=17426 \
    RVC_MODELS_DIR=/app/rvc_models \
    RVC_F0_METHOD=rmvpe

RUN apt-get update && apt-get install -y --no-install-recommends \
    ffmpeg \
    libsndfile1 \
    curl \
    build-essential \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

RUN pip install --no-cache-dir --index-url ${TORCH_INDEX_URL} \
    torch==2.5.1 torchaudio==2.5.1 \
    && pip install --no-cache-dir \
    rvc-python fastapi "uvicorn[standard]" soundfile numpy

COPY server.py /app/server.py

EXPOSE 17426

HEALTHCHECK --interval=30s --timeout=10s --start-period=90s --retries=5 \
    CMD curl -fsS http://127.0.0.1:17426/health || exit 1

CMD ["python", "/app/server.py"]
