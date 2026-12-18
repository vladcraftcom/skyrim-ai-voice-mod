# Portable RVC v2 Self-Training Container (Windows RTX CUDA & 48GB Linux CPU, M45-3 / M46-3, journal#772, #817, #832)
FROM python:3.10-slim

ARG TORCH_INDEX_URL=https://download.pytorch.org/whl/cu124

ENV PYTHONUNBUFFERED=1 \
    PIP_NO_CACHE_DIR=1 \
    RVC_TRAIN_DEVICE=auto \
    RVC_DATASETS_DIR=/app/training_datasets \
    RVC_MODELS_DIR=/app/rvc_models \
    RVC_PRETRAIN_DIR=/app/assets/pretrained_v2

RUN apt-get update && apt-get install -y --no-install-recommends \
    ffmpeg libsndfile1 git build-essential && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app

RUN pip install --upgrade pip && \
    pip install torch==2.5.1 torchaudio==2.5.1 --index-url ${TORCH_INDEX_URL} && \
    pip install numpy==1.26.4 scipy soundfile librosa faiss-cpu==1.7.3 \
                fairseq==0.12.2 rvc-python==0.1.5 requests

COPY train_rvc.py /app/train_rvc.py
COPY batch_train.py /app/batch_train.py

ENTRYPOINT ["python", "/app/train_rvc.py"]
CMD ["--help"]
