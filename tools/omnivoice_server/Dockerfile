# Portable k2-fsa/OmniVoice Zero-Shot Voice Cloning Microservice (M55-1, journal#772, #961)
# Supports both NVIDIA CUDA (RTX 4060/4090) and CPU/Unified-Memory Linux deployments.
ARG BASE_IMAGE=pytorch/pytorch:2.8.0-cuda12.8-cudnn9-runtime
FROM ${BASE_IMAGE}

ENV DEBIAN_FRONTEND=noninteractive \
    PYTHONUNBUFFERED=1 \
    OMNIVOICE_HOST=0.0.0.0 \
    OMNIVOICE_PORT=8789 \
    OMNIVOICE_PROFILES_DIR=/app/data/omnivoice_profiles \
    OMNIVOICE_VOICE_REFS_DIR=/app/data/voice_references

RUN apt-get update && apt-get install -y --no-install-recommends \
    ffmpeg libsndfile1 git curl && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app/tools/omnivoice_server
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt

COPY server.py build_profiles.py* ./

EXPOSE 8789
HEALTHCHECK --interval=20s --timeout=5s --retries=5 \
  CMD curl -fsS http://127.0.0.1:8789/health || exit 1

CMD ["python", "server.py"]
