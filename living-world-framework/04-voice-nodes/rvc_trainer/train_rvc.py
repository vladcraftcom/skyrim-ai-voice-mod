"""Portable Self-Contained RVC v2 Training Pipeline & Versioned Auto-Registrar (M45-3 / M46-3, journal#811, #817, #832).

Runs natively on Windows RTX 4060 CUDA (via `tools/rvc_server/.venv`) or inside Docker
(`docker compose --profile train-gpu` / `train-cpu`, honoring journal#772):
  Stage 1: 48kHz mono peak-normalized slicing into 3.0s–3.7s training segments + 16kHz resampled copies.
  Stage 2: RMVPE F0 extraction + 768-dim HuBERT feature extraction (2x upsampled to 100Hz).
  Stage 3: Real RVC v2 (`SynthesizerTrnMs768NSFsid` + `MultiPeriodDiscriminatorV2`) adversarial
           fine-tuning initialized from `pretrained_v2/f0G48k.pth` & `f0D48k.pth`, exporting a
           standard `rvc_python`-compatible inference `.pth`.
  Stage 4: FAISS IVF-Flat `.index` construction from 768-dim HuBERT features + monotonic versioned
           registration (`vN`) into `data/rvc_models/manifest.json` (`source_repo: "local-bsa-trained"`).
"""

from __future__ import annotations

import argparse
import datetime
import inspect
import json
import math
import os
import shutil
import sys
import time
import uuid
import wave
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import numpy as np

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_MODELS_DIR = Path(os.environ.get("RVC_MODELS_DIR", str(ROOT / "data" / "rvc_models")))
DEFAULT_DATASETS_DIR = Path(os.environ.get("RVC_DATASETS_DIR", str(ROOT / "data" / "training_datasets")))
DEFAULT_PRETRAIN_DIR = Path(
    os.environ.get("RVC_PRETRAIN_DIR", str(Path(__file__).resolve().parent / "assets" / "pretrained_v2"))
)

# Exact RVC v2 48kHz architecture configuration matching `rvc_python` inference
RVC_V2_48K_CONFIG: List[Any] = [
    1025,
    32,
    192,
    192,
    768,
    2,
    6,
    3,
    0,
    "1",
    [3, 7, 11],
    [[1, 3, 5], [1, 3, 5], [1, 3, 5]],
    [12, 10, 2, 2],
    512,
    [24, 20, 4, 4],
    109,
    256,
    48000,
]
HOP_LENGTH_48K = 480
N_FFT_48K = 2048
WIN_LENGTH_48K = 2048
SEGMENT_FRAMES = 32  # 32 * 480 = 15360 samples = 0.32s


def inspect_wav_dataset(dataset_dir: Path) -> Dict[str, Any]:
    wavs = sorted(dataset_dir.glob("*.wav"))
    total_secs = 0.0
    sample_rates = set()
    valid_files: List[str] = []
    for w in wavs:
        try:
            with wave.open(str(w), "rb") as wf:
                frames = wf.getnframes()
                sr = wf.getframerate()
                if sr > 0 and frames > 0:
                    total_secs += frames / float(sr)
                    sample_rates.add(sr)
                    valid_files.append(w.name)
        except Exception:
            continue
    return {
        "dataset_dir": str(dataset_dir),
        "clip_count": len(valid_files),
        "total_audio_secs": round(total_secs, 2),
        "sample_rates": sorted(sample_rates),
        "recommended_min_secs": 180.0,
        "ready_for_rvc_v2": len(valid_files) >= 1 and total_secs >= 10.0,
    }


def register_trained_model(
    manifest_path: Path,
    voice_type: str,
    lang: str,
    pth_path: Path,
    index_path: Optional[Path],
    actor_name: Optional[str] = None,
    epochs: int = 200,
) -> Dict[str, Any]:
    vt = voice_type.strip().lower()
    lang_key = "ru" if lang.strip().lower().startswith("ru") else "en"
    if manifest_path.exists():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    else:
        manifest = {"en": {}, "ru": {}, "versions_en": {}, "versions_ru": {}}

    manifest.setdefault("en", {})
    manifest.setdefault("ru", {})
    manifest.setdefault("versions_en", {})
    manifest.setdefault("versions_ru", {})

    active_map = manifest[lang_key]
    versions_map = manifest[f"versions_{lang_key}"]
    vlist: List[Dict[str, Any]] = versions_map.setdefault(vt, [])

    taken = {e.get("version", "") for e in vlist}
    n = len(vlist) + 1
    while f"v{n}" in taken:
        n += 1
    ver = f"v{n}"

    now_iso = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    entry: Dict[str, Any] = {
        "voice_type": vt,
        "lang": lang_key,
        "version": ver,
        "model_name": pth_path.stem,
        "display_name": f"Skyrim {lang_key.upper()} {vt} (Local BSA-Trained RVC v2 {epochs}e)",
        "actor_name": actor_name or f"{vt} (BSA-Trained {epochs}e)",
        "source_repo": "local-bsa-trained",
        "source_url": f"local://bsa/{lang_key}/{vt}/{ver}",
        "downloaded_at_utc": now_iso,
        "pth_path": str(pth_path),
        "f0_up_key": 0,
        "index_rate": 0.75 if (index_path is not None and index_path.exists()) else 0.0,
    }
    if index_path is not None and index_path.exists():
        entry["index_path"] = str(index_path)

    vlist.append(entry)
    active_map[vt] = entry
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return entry


def detect_device(requested: str) -> str:
    if requested in ("cuda", "cpu"):
        return requested
    try:
        import torch  # type: ignore

        return "cuda" if torch.cuda.is_available() else "cpu"
    except Exception:
        return "cpu"


def emit_callback(label: str, payload: Dict[str, Any]) -> None:
    cb_url = os.environ.get("MULTITOOL_CALLBACK_URL", "").strip()
    if not cb_url:
        return
    try:
        import urllib.request

        data = json.dumps(
            {
                "uuid": str(uuid.uuid4()),
                "type": "notification",
                "label": label,
                "text": json.dumps(payload, ensure_ascii=False),
            },
            ensure_ascii=False,
        ).encode("utf-8")
        req = urllib.request.Request(
            cb_url, data=data, headers={"Content-Type": "application/json"}, method="POST"
        )
        urllib.request.urlopen(req, timeout=10).read()
    except Exception as exc:
        print(f"[WARN] callback emit failed: {exc}", flush=True)


# ---------------------------------------------------------------------------
# Stage 1: 48kHz mono peak-normalized slicing + 16kHz companion clips
# ---------------------------------------------------------------------------
def preprocess_dataset(
    dataset_dir: Path,
    work_dir: Path,
    target_sr: int = 48000,
    seg_secs: float = 3.5,
    overlap_secs: float = 0.3,
) -> List[Tuple[Path, Path]]:
    import soundfile as sf  # type: ignore
    from scipy.signal import resample_poly  # type: ignore

    dir_48k = work_dir / "0_gt_wavs"
    dir_16k = work_dir / "1_16k_wavs"
    dir_48k.mkdir(parents=True, exist_ok=True)
    dir_16k.mkdir(parents=True, exist_ok=True)

    seg_len = int(seg_secs * target_sr)
    step_len = max(1, int((seg_secs - overlap_secs) * target_sr))
    min_len = int(1.0 * target_sr)  # >= 1.0s so 32-frame (0.32s) random slice always fits

    pairs: List[Tuple[Path, Path]] = []
    seg_idx = 0

    for wav_path in sorted(dataset_dir.glob("*.wav")):
        audio, sr = sf.read(str(wav_path), dtype="float32", always_2d=False)
        if audio.ndim > 1:
            audio = np.mean(audio, axis=1)
        if sr != target_sr:
            g = math.gcd(int(sr), int(target_sr))
            audio = resample_poly(audio, target_sr // g, sr // g).astype(np.float32)

        peak = float(np.max(np.abs(audio))) if len(audio) else 0.0
        if peak < 1e-4:
            continue
        audio = (audio / peak * 0.95).astype(np.float32)

        if len(audio) <= seg_len:
            chunks = [audio] if len(audio) >= min_len else []
        else:
            chunks = []
            start = 0
            while start < len(audio):
                chunk = audio[start : start + seg_len]
                if len(chunk) >= min_len:
                    chunks.append(chunk)
                if start + seg_len >= len(audio):
                    break
                start += step_len

        for ch in chunks:
            p48 = dir_48k / f"seg_{seg_idx:05d}.wav"
            p16 = dir_16k / f"seg_{seg_idx:05d}.wav"
            sf.write(str(p48), ch, target_sr, subtype="PCM_16")
            g16 = math.gcd(target_sr, 16000)
            ch16 = resample_poly(ch, 16000 // g16, target_sr // g16).astype(np.float32)
            sf.write(str(p16), ch16, 16000, subtype="PCM_16")
            pairs.append((p48, p16))
            seg_idx += 1

    return pairs


# ---------------------------------------------------------------------------
# Stage 2: RMVPE F0 + 768-dim HuBERT Feature Extraction
# ---------------------------------------------------------------------------
def f0_to_coarse(f0: np.ndarray, f0_min: float = 50.0, f0_max: float = 1100.0) -> np.ndarray:
    f0_mel_min = 1127.0 * np.log(1.0 + f0_min / 700.0)
    f0_mel_max = 1127.0 * np.log(1.0 + f0_max / 700.0)
    f0_mel = 1127.0 * np.log(1.0 + np.maximum(f0, 0.0) / 700.0)
    mask = f0_mel > 0
    f0_mel[mask] = (f0_mel[mask] - f0_mel_min) * 254.0 / (f0_mel_max - f0_mel_min) + 1.0
    f0_mel[f0_mel <= 1.0] = 1.0
    f0_mel[f0_mel > 255.0] = 255.0
    coarse = np.rint(f0_mel).astype(np.int64)
    coarse[~mask] = 1
    return coarse


def _find_rvc_base_models() -> Tuple[Path, Path]:
    import rvc_python  # type: ignore

    base_dir = Path(inspect.getfile(rvc_python)).parent / "base_model"
    hubert = base_dir / "hubert_base.pt"
    rmvpe = base_dir / "rmvpe.pt"
    if not hubert.exists() or not rmvpe.exists():
        raise FileNotFoundError(f"Missing hubert_base.pt or rmvpe.pt in {base_dir}")
    return hubert, rmvpe


def extract_features(
    pairs: List[Tuple[Path, Path]],
    work_dir: Path,
    device: str,
) -> List[Dict[str, Path]]:
    import fairseq  # type: ignore
    import soundfile as sf  # type: ignore
    import torch  # type: ignore
    import torch.nn.functional as F  # type: ignore
    from rvc_python.lib.rmvpe import RMVPE  # type: ignore

    hubert_path, rmvpe_path = _find_rvc_base_models()

    f0_dir = work_dir / "2a_f0"
    f0nsf_dir = work_dir / "2b_f0nsf"
    feat_dir = work_dir / "3_feature768"
    for d in (f0_dir, f0nsf_dir, feat_dir):
        d.mkdir(parents=True, exist_ok=True)

    is_half = device == "cuda"
    rmvpe = RMVPE(str(rmvpe_path), is_half=is_half, device=device)

    models, _, _ = fairseq.checkpoint_utils.load_model_ensemble_and_task([str(hubert_path)])
    hubert = models[0].to(device)
    if is_half:
        hubert = hubert.half()
    hubert.eval()

    items: List[Dict[str, Path]] = []
    for p48, p16 in pairs:
        stem = p48.stem
        wav16, _ = sf.read(str(p16), dtype="float32", always_2d=False)

        # 1. RMVPE F0 (100Hz = 160 samples @ 16kHz = 480 samples @ 48kHz)
        f0 = rmvpe.infer_from_audio(wav16, thred=0.03).astype(np.float32)
        coarse = f0_to_coarse(f0)

        # 2. HuBERT 768-dim features (50Hz -> 2x upsampled to 100Hz)
        feats_t = torch.from_numpy(wav16).float().to(device)
        if is_half:
            feats_t = feats_t.half()
        feats_t = feats_t.view(1, -1)
        padding_mask = torch.BoolTensor(feats_t.shape).fill_(False).to(device)
        with torch.no_grad():
            logits = hubert.extract_features(
                source=feats_t,
                padding_mask=padding_mask,
                output_layer=12,
            )
            feat = logits[0].squeeze(0).float()  # [T_50, 768]
            feat_2x = F.interpolate(
                feat.transpose(0, 1).unsqueeze(0), scale_factor=2, mode="nearest"
            ).squeeze(0).transpose(0, 1)  # [T_100, 768]
        feat_np = feat_2x.cpu().numpy().astype(np.float32)

        f0_p = f0_dir / f"{stem}.npy"
        f0nsf_p = f0nsf_dir / f"{stem}.npy"
        feat_p = feat_dir / f"{stem}.npy"
        np.save(str(f0_p), coarse)
        np.save(str(f0nsf_p), f0)
        np.save(str(feat_p), feat_np)
        items.append({"wav48": p48, "f0": f0_p, "f0nsf": f0nsf_p, "feat": feat_p})

    del hubert, rmvpe
    if device == "cuda":
        torch.cuda.empty_cache()
    return items


# ---------------------------------------------------------------------------
# Stage 3: Real RVC v2 Adversarial Fine-Tuning (`SynthesizerTrnMs768NSFsid`)
# ---------------------------------------------------------------------------
def _compute_spectrogram(audio_t: Any, hann_window: Any) -> Any:
    import torch  # type: ignore

    pad = int((N_FFT_48K - HOP_LENGTH_48K) / 2)
    y = torch.nn.functional.pad(audio_t.unsqueeze(1), (pad, pad), mode="reflect").squeeze(1)
    spec = torch.stft(
        y,
        n_fft=N_FFT_48K,
        hop_length=HOP_LENGTH_48K,
        win_length=WIN_LENGTH_48K,
        window=hann_window,
        center=False,
        pad_mode="reflect",
        normalized=False,
        onesided=True,
        return_complex=True,
    )
    return torch.sqrt(spec.real.pow(2) + spec.imag.pow(2) + 1e-6)


def _slice_audio_segments(x: Any, ids_str: Any, segment_size: int) -> Any:
    import torch  # type: ignore

    ret = torch.zeros_like(x[:, :, :segment_size])
    for i in range(x.size(0)):
        idx_str = int(ids_str[i].item())
        idx_end = idx_str + segment_size
        ret[i] = x[i, :, idx_str:idx_end]
    return ret


def _kl_loss(z_p: Any, logs_q: Any, m_p: Any, logs_p: Any, z_mask: Any) -> Any:
    import torch  # type: ignore

    z_p = z_p.float()
    logs_q = logs_q.float()
    m_p = m_p.float()
    logs_p = logs_p.float()
    z_mask = z_mask.float()
    kl = logs_p - logs_q - 0.5 + 0.5 * ((z_p - m_p) ** 2) * torch.exp(-2.0 * logs_p)
    kl = torch.sum(kl * z_mask)
    return kl / torch.sum(z_mask).clamp(min=1.0)


def _discriminator_loss(disc_real: List[Any], disc_gen: List[Any]) -> Any:
    import torch  # type: ignore

    loss = 0.0
    for dr, dg in zip(disc_real, disc_gen):
        loss = loss + torch.mean((1.0 - dr.float()) ** 2) + torch.mean(dg.float() ** 2)
    return loss


def _generator_loss(disc_gen: List[Any]) -> Any:
    import torch  # type: ignore

    loss = 0.0
    for dg in disc_gen:
        loss = loss + torch.mean((1.0 - dg.float()) ** 2)
    return loss


def _feature_loss(fmap_r: List[List[Any]], fmap_g: List[List[Any]]) -> Any:
    import torch  # type: ignore

    loss = 0.0
    for dr, dg in zip(fmap_r, fmap_g):
        for rl, gl in zip(dr, dg):
            loss = loss + torch.mean(torch.abs(rl.float().detach() - gl.float()))
    return loss * 2.0


def export_rvc_v2_checkpoint(
    net_g: Any,
    out_pth: Path,
    epochs: int,
    half: bool = True,
) -> Path:
    import torch  # type: ignore

    state = net_g.state_dict()
    opt_weight = {}
    for k, v in state.items():
        if k.startswith("enc_q"):
            continue
        t = v.detach().cpu()
        opt_weight[k] = t.half() if (half and t.is_floating_point()) else t
    payload = {
        "weight": opt_weight,
        "config": RVC_V2_48K_CONFIG,
        "info": f"{epochs}epoch",
        "sr": "48k",
        "f0": 1,
        "version": "v2",
    }
    out_pth.parent.mkdir(parents=True, exist_ok=True)
    torch.save(payload, str(out_pth))
    return out_pth


def train_v2_model(
    items: List[Dict[str, Path]],
    out_pth: Path,
    epochs: int,
    batch_size: int,
    device: str,
    pretrain_dir: Path,
    learning_rate: float = 1e-4,
    use_amp: bool = True,
    save_every: int = 0,
    max_segments: int = 0,
) -> Dict[str, Any]:
    import soundfile as sf  # type: ignore
    import torch  # type: ignore
    import torch.nn.functional as F  # type: ignore
    from librosa.filters import mel as librosa_mel_fn  # type: ignore
    from rvc_python.lib.infer_pack.models import (  # type: ignore
        MultiPeriodDiscriminatorV2,
        SynthesizerTrnMs768NSFsid,
    )

    amp_enabled = bool(use_amp and device == "cuda" and torch.cuda.is_available())
    scaler_g = torch.amp.GradScaler("cuda", enabled=amp_enabled)
    scaler_d = torch.amp.GradScaler("cuda", enabled=amp_enabled)

    torch.manual_seed(1234)
    net_g = SynthesizerTrnMs768NSFsid(*RVC_V2_48K_CONFIG, is_half=False).to(device)
    net_d = MultiPeriodDiscriminatorV2(use_spectral_norm=False).to(device)

    pretrain_g = pretrain_dir / "f0G48k.pth"
    pretrain_d = pretrain_dir / "f0D48k.pth"
    loaded_pretrain_g = False
    loaded_pretrain_d = False
    if pretrain_g.exists():
        sd_g = torch.load(str(pretrain_g), map_location="cpu", weights_only=False)
        sd_g = sd_g.get("model", sd_g.get("weight", sd_g))
        net_g.load_state_dict(sd_g, strict=False)
        loaded_pretrain_g = True
    if pretrain_d.exists():
        sd_d = torch.load(str(pretrain_d), map_location="cpu", weights_only=False)
        sd_d = sd_d.get("model", sd_d.get("weight", sd_d))
        net_d.load_state_dict(sd_d, strict=False)
        loaded_pretrain_d = True

    optim_g = torch.optim.AdamW(net_g.parameters(), lr=learning_rate, betas=(0.8, 0.99), eps=1e-9)
    optim_d = torch.optim.AdamW(net_d.parameters(), lr=learning_rate, betas=(0.8, 0.99), eps=1e-9)

    hann_win = torch.hann_window(WIN_LENGTH_48K).to(device)
    mel_basis = torch.from_numpy(
        librosa_mel_fn(sr=48000, n_fft=N_FFT_48K, n_mels=128, fmin=0.0, fmax=None)
    ).float().to(device)

    def spec_to_mel(spec: Any) -> Any:
        return torch.log(torch.clamp(torch.matmul(mel_basis, spec), min=1e-5))

    # Preload tensors into RAM (5-15 min of Skyrim voice audio is < 150 MB)
    cached = []
    for it in items:
        wav48, _ = sf.read(str(it["wav48"]), dtype="float32", always_2d=False)
        feat = np.load(str(it["feat"]))
        f0 = np.load(str(it["f0"]))
        f0nsf = np.load(str(it["f0nsf"]))
        wav_t = torch.from_numpy(wav48).float()
        spec = _compute_spectrogram(wav_t.unsqueeze(0).to(device), hann_win).squeeze(0).cpu()  # [1025, T]
        t_min = min(spec.shape[1], feat.shape[0], f0.shape[0], f0nsf.shape[0])
        if t_min < SEGMENT_FRAMES + 2:
            continue
        cached.append(
            {
                "wav": wav_t[: t_min * HOP_LENGTH_48K],
                "spec": spec[:, :t_min],
                "feat": torch.from_numpy(feat[:t_min]).float(),
                "f0": torch.from_numpy(f0[:t_min]).long(),
                "f0nsf": torch.from_numpy(f0nsf[:t_min]).float(),
            }
        )

    if not cached:
        raise RuntimeError("No valid training segments >= 34 frames after feature extraction")
    if max_segments > 0 and len(cached) > max_segments:
        cached = cached[:max_segments]

    t0 = time.perf_counter()
    last_loss_g = 0.0
    last_loss_d = 0.0
    rng = np.random.default_rng(42)

    net_g.train()
    net_d.train()
    for ep in range(1, epochs + 1):
        order = rng.permutation(len(cached))
        ep_g, ep_d, steps = 0.0, 0.0, 0
        for b_start in range(0, len(order), batch_size):
            batch_idxs = order[b_start : b_start + batch_size]
            bsz = len(batch_idxs)
            max_t = max(cached[i]["spec"].shape[1] for i in batch_idxs)

            phone_b = torch.zeros(bsz, max_t, 768, device=device)
            pitch_b = torch.zeros(bsz, max_t, dtype=torch.long, device=device)
            pitchf_b = torch.zeros(bsz, max_t, device=device)
            spec_b = torch.zeros(bsz, 1025, max_t, device=device)
            wav_b = torch.zeros(bsz, 1, max_t * HOP_LENGTH_48K, device=device)
            lens_b = torch.zeros(bsz, dtype=torch.long, device=device)
            sid_b = torch.zeros(bsz, dtype=torch.long, device=device)

            for bi, idx in enumerate(batch_idxs):
                c = cached[idx]
                tl = c["spec"].shape[1]
                phone_b[bi, :tl] = c["feat"].to(device)
                pitch_b[bi, :tl] = c["f0"].to(device)
                pitchf_b[bi, :tl] = c["f0nsf"].to(device)
                spec_b[bi, :, :tl] = c["spec"].to(device)
                wav_b[bi, 0, : tl * HOP_LENGTH_48K] = c["wav"].to(device)
                lens_b[bi] = tl

            # Generator forward (AMP FP16 on CUDA for ~1.5-2x speedup, FP32 on CPU)
            with torch.amp.autocast("cuda", enabled=amp_enabled, dtype=torch.float16):
                y_hat, ids_slice, _, z_mask, (_, z_p, m_p, logs_p, _, logs_q) = net_g(
                    phone_b, lens_b, pitch_b, pitchf_b, spec_b, lens_b, sid_b
                )
            y_slice = _slice_audio_segments(
                wav_b, ids_slice * HOP_LENGTH_48K, SEGMENT_FRAMES * HOP_LENGTH_48K
            )

            # Discriminator step
            with torch.amp.autocast("cuda", enabled=amp_enabled, dtype=torch.float16):
                y_d_hat_r, y_d_hat_g, _, _ = net_d(y_slice, y_hat.detach())
                loss_d = _discriminator_loss(y_d_hat_r, y_d_hat_g)
            optim_d.zero_grad()
            scaler_d.scale(loss_d).backward()
            scaler_d.unscale_(optim_d)
            torch.nn.utils.clip_grad_norm_(net_d.parameters(), 10.0)
            scaler_d.step(optim_d)
            scaler_d.update()

            # Generator step (STFT/mel in FP32 for numerical stability)
            with torch.amp.autocast("cuda", enabled=amp_enabled, dtype=torch.float16):
                y_d_hat_r, y_d_hat_g, fmap_r, fmap_g = net_d(y_slice, y_hat)
            y_mel = spec_to_mel(_compute_spectrogram(y_slice.squeeze(1).float(), hann_win))
            y_hat_mel = spec_to_mel(_compute_spectrogram(y_hat.squeeze(1).float(), hann_win))
            t_mel = min(y_mel.shape[-1], y_hat_mel.shape[-1])
            loss_mel = F.l1_loss(y_mel[..., :t_mel], y_hat_mel[..., :t_mel]) * 45.0
            loss_kl = _kl_loss(z_p, logs_q, m_p, logs_p, z_mask)
            loss_fm = _feature_loss(fmap_r, fmap_g)
            loss_gen = _generator_loss(y_d_hat_g)
            loss_g = loss_gen + loss_fm + loss_mel + loss_kl

            optim_g.zero_grad()
            scaler_g.scale(loss_g).backward()
            scaler_g.unscale_(optim_g)
            torch.nn.utils.clip_grad_norm_(net_g.parameters(), 10.0)
            scaler_g.step(optim_g)
            scaler_g.update()

            ep_g += float(loss_g.item())
            ep_d += float(loss_d.item())
            steps += 1

        last_loss_g = ep_g / max(1, steps)
        last_loss_d = ep_d / max(1, steps)
        if ep == 1 or ep == epochs or ep % max(1, epochs // 5) == 0:
            print(
                f"  [EPOCH {ep}/{epochs}] loss_g={last_loss_g:.3f} loss_d={last_loss_d:.3f} amp={amp_enabled}",
                flush=True,
            )
        if save_every > 0 and ep < epochs and ep % save_every == 0:
            ckpt_pth = out_pth.with_name(f"{out_pth.stem}_ep{ep}.pth")
            export_rvc_v2_checkpoint(net_g, ckpt_pth, epochs=ep, half=(device == "cuda"))

    export_rvc_v2_checkpoint(net_g, out_pth, epochs=epochs, half=(device == "cuda"))
    elapsed = round(time.perf_counter() - t0, 2)
    return {
        "segments_trained": len(cached),
        "epochs": epochs,
        "amp_fp16": amp_enabled,
        "loaded_pretrain_g": loaded_pretrain_g,
        "loaded_pretrain_d": loaded_pretrain_d,
        "final_loss_g": round(last_loss_g, 4),
        "final_loss_d": round(last_loss_d, 4),
        "train_secs": elapsed,
    }


# ---------------------------------------------------------------------------
# Stage 4: FAISS `.index` Builder
# ---------------------------------------------------------------------------
def build_faiss_index(feat_paths: List[Path], out_index: Path) -> Dict[str, Any]:
    import faiss  # type: ignore

    arrays = [np.load(str(p)).astype(np.float32) for p in feat_paths]
    big_npy = np.concatenate(arrays, axis=0)
    n_vecs, dim = big_npy.shape
    n_ivf = max(1, min(int(16 * math.sqrt(n_vecs)), n_vecs // 39))
    index = faiss.index_factory(dim, f"IVF{n_ivf},Flat")
    index.train(big_npy)
    index.add(big_npy)
    out_index.parent.mkdir(parents=True, exist_ok=True)
    faiss.write_index(index, str(out_index))
    return {
        "index_path": str(out_index),
        "vectors": int(n_vecs),
        "dim": int(dim),
        "n_ivf": int(n_ivf),
        "size_bytes": out_index.stat().st_size,
    }


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Skyrim BSA -> Self-Contained RVC v2 Training Pipeline")
    ap.add_argument("--voice-type", required=True, help="Skyrim VoiceType (e.g. maleuniqueulfric)")
    ap.add_argument("--lang", default="en", choices=["en", "ru"], help="Language bucket")
    ap.add_argument("--dataset-dir", type=Path, default=None, help="Directory with clean 48kHz WAV clips")
    ap.add_argument("--models-dir", type=Path, default=DEFAULT_MODELS_DIR, help="Root RVC models dir")
    ap.add_argument("--pretrain-dir", type=Path, default=DEFAULT_PRETRAIN_DIR, help="RVC v2 pretrain dir")
    ap.add_argument("--work-dir", type=Path, default=None, help="Scratch working dir for preprocessed/features")
    ap.add_argument("--epochs", type=int, default=200, help="RVC v2 training epochs")
    ap.add_argument("--batch-size", type=int, default=4, help="Training batch size")
    ap.add_argument("--sample-rate", type=int, default=48000, choices=[48000])
    ap.add_argument("--f0-method", default="rmvpe", choices=["rmvpe"])
    ap.add_argument("--device", default=os.environ.get("RVC_TRAIN_DEVICE", "auto"))
    ap.add_argument("--fp16", dest="fp16", action="store_true", default=True, help="Enable CUDA AMP FP16 (default on CUDA)")
    ap.add_argument("--no-fp16", dest="fp16", action="store_false", help="Disable CUDA AMP FP16 (force FP32)")
    ap.add_argument("--save-every", type=int, default=0, help="Optional intermediate checkpoint epoch cadence")
    ap.add_argument("--max-segments", type=int, default=0, help="Optional cap on training segments (0 = all)")
    ap.add_argument("--actor-name", default=None, help="Optional human-readable actor label for manifest.json")
    ap.add_argument("--no-register", action="store_true", help="Do not modify data/rvc_models/manifest.json")
    ap.add_argument("--dry-run", action="store_true", help="Validate dataset & training plan without GPU training")
    args = ap.parse_args(argv)

    vt = args.voice_type.strip().lower()
    ds_dir = args.dataset_dir or (DEFAULT_DATASETS_DIR / args.lang / vt)
    if not ds_dir.exists():
        print(f"[ERROR] Dataset directory does not exist: {ds_dir}", file=sys.stderr)
        return 2

    stats = inspect_wav_dataset(ds_dir)
    if stats["clip_count"] == 0:
        print(f"[ERROR] No valid WAV files found in {ds_dir}", file=sys.stderr)
        return 3

    device = detect_device(args.device)
    amp_effective = bool(args.fp16 and device == "cuda")
    plan = {
        "voice_type": vt,
        "lang": args.lang,
        "device": device,
        "fp16": amp_effective,
        "epochs": args.epochs,
        "batch_size": args.batch_size,
        "sample_rate": args.sample_rate,
        "f0_method": args.f0_method,
        "dataset": stats,
        "dry_run": args.dry_run,
    }
    print("[RVC-TRAINER PLAN]", json.dumps(plan, ensure_ascii=False), flush=True)

    if args.dry_run:
        emit_callback("voice:rvc_trainer_contract_verified", plan)
        return 0

    exp_name = f"skyrim_{args.lang}_{vt}"
    work_dir = args.work_dir or (args.models_dir / "_train_work" / exp_name)
    if work_dir.exists():
        shutil.rmtree(work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)

    print(f"[STAGE 1/4] Preprocessing & slicing {stats['clip_count']} WAV clips to 48kHz/16kHz...", flush=True)
    pairs = preprocess_dataset(ds_dir, work_dir, target_sr=args.sample_rate)
    print(f"  -> {len(pairs)} training segments ready", flush=True)

    print(f"[STAGE 2/4] Extracting RMVPE F0 & 768-dim HuBERT features on {device}...", flush=True)
    items = extract_features(pairs, work_dir, device=device)
    print(f"  -> extracted features for {len(items)} segments", flush=True)

    out_dir = args.models_dir / args.lang / "trained" / vt
    out_dir.mkdir(parents=True, exist_ok=True)
    dst_pth = out_dir / f"{exp_name}_{args.epochs}e.pth"
    dst_idx = out_dir / f"added_IVF_Flat_nprobe_1_{exp_name}_v2.index"
    rev = 2
    while dst_pth.exists():
        dst_pth = out_dir / f"{exp_name}_{args.epochs}e_r{rev}.pth"
        dst_idx = out_dir / f"added_IVF_Flat_nprobe_1_{exp_name}_r{rev}_v2.index"
        rev += 1

    print(f"[STAGE 3/4] Training RVC v2 (48k) for {args.epochs} epochs on {device} (fp16={amp_effective})...", flush=True)
    train_stats = train_v2_model(
        items=items,
        out_pth=dst_pth,
        epochs=args.epochs,
        batch_size=args.batch_size,
        device=device,
        pretrain_dir=args.pretrain_dir,
        use_amp=amp_effective,
        save_every=args.save_every,
        max_segments=args.max_segments,
    )

    print("[STAGE 4/4] Building FAISS IVF-Flat .index...", flush=True)
    idx_stats = build_faiss_index([it["feat"] for it in items], dst_idx)

    # Self-verify exported .pth loads cleanly via torch.load
    import torch  # type: ignore

    ckpt = torch.load(str(dst_pth), map_location="cpu", weights_only=False)
    assert ckpt.get("version") == "v2" and ckpt.get("sr") == "48k" and "weight" in ckpt

    registered_entry = None
    if not args.no_register:
        registered_entry = register_trained_model(
            args.models_dir / "manifest.json",
            voice_type=vt,
            lang=args.lang,
            pth_path=dst_pth,
            index_path=dst_idx,
            actor_name=args.actor_name,
            epochs=args.epochs,
        )

    result = {
        "voice_type": vt,
        "lang": args.lang,
        "device": device,
        "pth_path": str(dst_pth),
        "pth_bytes": dst_pth.stat().st_size,
        "index_stats": idx_stats,
        "train_stats": train_stats,
        "registered": registered_entry is not None,
    }
    print("[RVC-TRAINER DONE]", json.dumps(result, ensure_ascii=False), flush=True)
    emit_callback("voice:rvc_real_trainer_smoke_passed", result)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
