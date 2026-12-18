"""Unit & contract test suite for tools/rvc_trainer (M45-3 / M46-3, journal#817, #832)."""

from __future__ import annotations

import json
import struct
import sys
import tempfile
import unittest
import wave
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import train_rvc  # noqa: E402


def write_test_wav(path: Path, secs: float = 2.0, sr: int = 48000) -> None:
    n = int(secs * sr)
    t = np.arange(n, dtype=np.float32) / float(sr)
    sig = (np.sin(2.0 * np.pi * 220.0 * t) * 12000.0).astype(np.int16)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(sig.tobytes())


class TestRvcTrainer(unittest.TestCase):
    def test_dataset_inspect_dry_run_and_versioned_registration(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            ds = tmp / "dataset"
            ds.mkdir()
            for i in range(6):
                write_test_wav(ds / f"clip_{i:02d}.wav", secs=2.5, sr=48000)

            stats = train_rvc.inspect_wav_dataset(ds)
            self.assertEqual(stats["clip_count"], 6)
            self.assertAlmostEqual(stats["total_audio_secs"], 15.0, delta=0.1)
            self.assertTrue(stats["ready_for_rvc_v2"])

            rc = train_rvc.main(
                [
                    "--voice-type",
                    "maleuniqueulfric",
                    "--lang",
                    "en",
                    "--dataset-dir",
                    str(ds),
                    "--epochs",
                    "150",
                    "--dry-run",
                ]
            )
            self.assertEqual(rc, 0)

            manifest_path = tmp / "manifest.json"
            pth1 = tmp / "ulfric_v1.pth"
            pth2 = tmp / "ulfric_v2.pth"
            idx2 = tmp / "ulfric_v2.index"
            pth1.write_bytes(b"FAKE_PTH_1")
            pth2.write_bytes(b"FAKE_PTH_2")
            idx2.write_bytes(b"FAKE_IDX_2")

            e1 = train_rvc.register_trained_model(
                manifest_path, "MaleUniqueUlfric", "en", pth1, None, epochs=100
            )
            e2 = train_rvc.register_trained_model(
                manifest_path, "MaleUniqueUlfric", "en", pth2, idx2, epochs=200
            )
            self.assertEqual(e1["version"], "v1")
            self.assertEqual(e1["index_rate"], 0.0)
            self.assertEqual(e2["version"], "v2")
            self.assertEqual(e2["source_repo"], "local-bsa-trained")
            self.assertEqual(e2["index_path"], str(idx2))
            self.assertEqual(e2["index_rate"], 0.75)

            saved = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(len(saved["versions_en"]["maleuniqueulfric"]), 2)
            self.assertEqual(saved["en"]["maleuniqueulfric"]["version"], "v2")

    def test_stage1_preprocess_and_stage4_faiss_index_builder(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            ds = tmp / "ds"
            work = tmp / "work"
            ds.mkdir()
            write_test_wav(ds / "long_clip.wav", secs=5.0, sr=48000)

            pairs = train_rvc.preprocess_dataset(ds, work, target_sr=48000, seg_secs=3.0, overlap_secs=0.5)
            self.assertGreaterEqual(len(pairs), 2)
            for p48, p16 in pairs:
                self.assertTrue(p48.exists())
                self.assertTrue(p16.exists())

            # Coarse F0 conversion sanity
            coarse = train_rvc.f0_to_coarse(np.array([0.0, 110.0, 440.0], dtype=np.float32))
            self.assertEqual(int(coarse[0]), 1)
            self.assertGreater(int(coarse[2]), int(coarse[1]))

            # Stage 4 FAISS index build on synthetic 768-dim features
            rng = np.random.default_rng(7)
            f1 = tmp / "f1.npy"
            f2 = tmp / "f2.npy"
            np.save(str(f1), rng.standard_normal((120, 768)).astype(np.float32))
            np.save(str(f2), rng.standard_normal((120, 768)).astype(np.float32))
            out_idx = tmp / "test.index"
            idx_stats = train_rvc.build_faiss_index([f1, f2], out_idx)
            self.assertTrue(out_idx.exists())
            self.assertEqual(idx_stats["vectors"], 240)
            self.assertEqual(idx_stats["dim"], 768)
            self.assertGreater(idx_stats["size_bytes"], 1000)

    def test_docker_portability_contract(self) -> None:
        root = Path(__file__).resolve().parents[2]
        dockerfile = (root / "tools" / "rvc_trainer" / "Dockerfile").read_text(encoding="utf-8")
        compose = (root / "docker-compose.yml").read_text(encoding="utf-8")
        self.assertIn("FROM python:3.10-slim", dockerfile)
        self.assertIn("rvc-python==0.1.5", dockerfile)
        self.assertIn("rvc-trainer-gpu:", compose)
        self.assertIn("rvc-trainer-cpu:", compose)
        self.assertIn('profiles: ["train-gpu"]', compose)
        self.assertIn('profiles: ["train-cpu"]', compose)

    def test_batch_trainer_queue_resume_and_amp_flags(self) -> None:
        import batch_train  # noqa: E402

        all_q = batch_train.resolve_queue("all")
        self.assertEqual(len(all_q), 23)
        custom_q = batch_train.resolve_queue("ru_core", ["ru:malenord", "ru:femaleeventoned"])
        self.assertEqual(len(custom_q), 2)
        self.assertEqual(custom_q[0][1], "malenord")

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            ds_root = tmp / "datasets"
            models_root = tmp / "models"
            for vt in ("malenord", "femaleeventoned"):
                d = ds_root / "ru" / vt
                d.mkdir(parents=True)
                write_test_wav(d / "c1.wav", secs=3.0, sr=48000)

            # Pre-register malenord as already trained so batch resume skips it
            pth = models_root / "ru" / "trained" / "malenord" / "m.pth"
            idx = models_root / "ru" / "trained" / "malenord" / "m.index"
            pth.parent.mkdir(parents=True)
            pth.write_bytes(b"PTH")
            idx.write_bytes(b"IDX")
            train_rvc.register_trained_model(
                models_root / "manifest.json", "malenord", "ru", pth, idx, epochs=150
            )
            self.assertTrue(batch_train.is_already_trained(models_root / "manifest.json", "ru", "malenord"))
            self.assertFalse(batch_train.is_already_trained(models_root / "manifest.json", "ru", "femaleeventoned"))

            rc = batch_train.main(
                [
                    "--voices",
                    "ru:malenord,ru:femaleeventoned",
                    "--datasets-dir",
                    str(ds_root),
                    "--models-dir",
                    str(models_root),
                    "--epochs",
                    "150",
                    "--no-fp16",
                    "--dry-run",
                ]
            )
            self.assertEqual(rc, 0)


if __name__ == "__main__":
    unittest.main()
