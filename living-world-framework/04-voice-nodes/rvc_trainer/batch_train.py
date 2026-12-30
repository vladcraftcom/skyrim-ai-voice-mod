"""Resumable Batch RVC v2 Self-Training Orchestrator (M47-2, journal#843, #829, #772).

Trains missing Skyrim RU + EN gap voices sequentially from `data/training_datasets/<lang>/<vt>/`,
skipping voices already registered as `local-bsa-trained` (unless `--force`), preserving monotonic
`v1..vN` rollback history in `data/rvc_models/manifest.json`, and regenerating `CATALOG.md`.

Queues:
  - `ru_core`  (6): malenord, femaleeventoned, femalecommander, malecommander, femaledarkelf, dlc2maledarkelfcommoner
  - `ru_quest` (9): maleuniquetullius, cruniquepaarthurnax, cruniquealduin, dlc1seranavoice, dlc2maleuniqueneloth,
                    maleuniquegalmar, femaleuniquedelphine, maleuniqueseptimus, maleuniquehadvar
  - `en_quest` (6): maleuniqueulfric, maleuniqueesbern, femaleuniquedelphine, maleuniquesheogorath,
                    maleuniquecicero, femaleuniquekarliah
  - `en_core`  (2): femaleeventoned, femalecommander
  - `all`     (23): all four queues in priority order
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

sys.stdout.reconfigure(encoding="utf-8")
sys.path.insert(0, str(Path(__file__).resolve().parent))
import train_rvc  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_MODELS_DIR = Path(os.environ.get("RVC_MODELS_DIR", str(ROOT / "data" / "rvc_models")))
DEFAULT_DATASETS_DIR = Path(os.environ.get("RVC_DATASETS_DIR", str(ROOT / "data" / "training_datasets")))

QUEUES: Dict[str, List[Tuple[str, str, str]]] = {
    "ru_core": [
        ("ru", "malenord", "Денис Шведов (BSA-Trained RVC v2)"),
        ("ru", "femaleeventoned", "Мария Овчинникова (BSA-Trained RVC v2)"),
        ("ru", "femalecommander", "Рамиля Искандер (BSA-Trained RVC v2)"),
        ("ru", "malecommander", "Александр Баринов (BSA-Trained RVC v2)"),
        ("ru", "femaledarkelf", "Елена Кищик (BSA-Trained RVC v2)"),
        ("ru", "dlc2maledarkelfcommoner", "Сергей Чихачёв (BSA-Trained RVC v2)"),
    ],
    "ru_quest": [
        ("ru", "maleuniquetullius", "Вячеслав Баранов (BSA-Trained RVC v2)"),
        ("ru", "cruniquepaarthurnax", "Иван Жарков (BSA-Trained RVC v2)"),
        ("ru", "cruniquealduin", "Михаил Белякович (BSA-Trained RVC v2)"),
        ("ru", "dlc1seranavoice", "Вероника Саркисова (BSA-Trained RVC v2)"),
        ("ru", "dlc2maleuniqueneloth", "Леонид Белозорович (BSA-Trained RVC v2)"),
        ("ru", "maleuniquegalmar", "Денис Беспалый (BSA-Trained RVC v2)"),
        ("ru", "femaleuniquedelphine", "Людмила Шувалова (BSA-Trained RVC v2)"),
        ("ru", "maleuniqueseptimus", "Александр Груздев (BSA-Trained RVC v2)"),
        ("ru", "maleuniquehadvar", "Юрий Деркач (BSA-Trained RVC v2)"),
    ],
    "en_quest": [
        ("en", "maleuniqueulfric", "Vladimir Kulich (BSA-Trained RVC v2)"),
        ("en", "maleuniqueesbern", "Max von Sydow (BSA-Trained RVC v2)"),
        ("en", "femaleuniquedelphine", "Joan Allen (BSA-Trained RVC v2)"),
        ("en", "maleuniquesheogorath", "Wes Johnson (BSA-Trained RVC v2)"),
        ("en", "maleuniquecicero", "Andy Morris (BSA-Trained RVC v2)"),
        ("en", "femaleuniquekarliah", "Moira Quirk (BSA-Trained RVC v2)"),
    ],
    "en_core": [
        ("en", "femaleeventoned", "Colleen Delany (BSA-Trained RVC v2)"),
        ("en", "femalecommander", "Claudia Christian (BSA-Trained RVC v2)"),
    ],
}


def resolve_queue(queue_name: str, custom_voices: Optional[List[str]] = None) -> List[Tuple[str, str, str]]:
    if custom_voices:
        lookup = {
            (lang, vt): actor
            for items in QUEUES.values()
            for (lang, vt, actor) in items
        }
        out: List[Tuple[str, str, str]] = []
        for spec in custom_voices:
            spec = spec.strip()
            if ":" not in spec:
                continue
            lang, vt = spec.split(":", 1)
            lang = lang.strip().lower()
            vt = vt.strip().lower()
            out.append((lang, vt, lookup.get((lang, vt), f"{vt} (BSA-Trained RVC v2)")))
        return out
    if queue_name == "all":
        return QUEUES["ru_core"] + QUEUES["ru_quest"] + QUEUES["en_quest"] + QUEUES["en_core"]
    if queue_name not in QUEUES:
        raise ValueError(f"Unknown queue '{queue_name}'; choose from {list(QUEUES.keys()) + ['all']}")
    return list(QUEUES[queue_name])


def is_already_trained(manifest_path: Path, lang: str, voice_type: str) -> bool:
    if not manifest_path.exists():
        return False
    try:
        m = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    except Exception:
        return False
    active = m.get(lang, {}).get(voice_type)
    if not active:
        return False
    if active.get("source_repo") != "local-bsa-trained":
        return False
    pth = Path(active.get("pth_path", ""))
    idx = Path(active.get("index_path", "")) if active.get("index_path") else None
    return pth.exists() and (idx is not None and idx.exists())


def regenerate_catalog(models_dir: Path) -> None:
    manifest_path = models_dir / "manifest.json"
    if not manifest_path.exists():
        return
    manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    lines = [
        "# Skyrim AI Voice Mod — Versioned RVC Voice Model Catalog",
        "",
        "Generated automatically by `tools/rvc_trainer/batch_train.py` (preserving v1..vN rollback history).",
        "",
        "| Lang | VoiceType | Version | Active | Has `.index` | Actor / Model Name | Source Repo | Source URL |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for lang, vkey, akey in [("en", "versions_en", "en"), ("ru", "versions_ru", "ru")]:
        active_map = manifest.get(akey, {})
        versions_map = manifest.get(vkey, {})
        for vt in sorted(versions_map.keys()):
            active_ver = active_map.get(vt, {}).get("version")
            for e in versions_map[vt]:
                is_act = "YES" if e.get("version") == active_ver else ""
                has_idx = "YES" if e.get("index_path") and Path(e["index_path"]).exists() else "no"
                lines.append(
                    f"| {lang} | `{vt}` | `{e.get('version','v1')}` | {is_act} | {has_idx} | "
                    f"{e.get('actor_name') or e.get('model_name','')} | "
                    f"`{e.get('source_repo','')}` | {e.get('source_url','')} |"
                )
    (models_dir / "CATALOG.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(description="Resumable Batch Skyrim BSA -> RVC v2 Trainer")
    ap.add_argument("--queue", default="ru_core", choices=["ru_core", "ru_quest", "en_quest", "en_core", "all"])
    ap.add_argument("--voices", default="", help="Optional comma-separated overrides e.g. ru:malenord,ru:femaleeventoned")
    ap.add_argument("--datasets-dir", type=Path, default=DEFAULT_DATASETS_DIR)
    ap.add_argument("--models-dir", type=Path, default=DEFAULT_MODELS_DIR)
    ap.add_argument("--epochs", type=int, default=150)
    ap.add_argument("--batch-size", type=int, default=4)
    ap.add_argument("--device", default=os.environ.get("RVC_TRAIN_DEVICE", "auto"))
    ap.add_argument("--fp16", dest="fp16", action="store_true", default=True)
    ap.add_argument("--no-fp16", dest="fp16", action="store_false")
    ap.add_argument("--force", action="store_true", help="Retrain even if already local-bsa-trained")
    ap.add_argument("--dry-run", action="store_true", help="Validate queue & resume state without GPU training")
    ap.add_argument("--callback-label", default="", help="Optional completion callback label")
    args = ap.parse_args(argv)

    custom = [s.strip() for s in args.voices.split(",") if s.strip()] if args.voices else None
    targets = resolve_queue(args.queue, custom)
    manifest_path = args.models_dir / "manifest.json"

    planned: List[Dict[str, Any]] = []
    skipped: List[str] = []
    trained: List[str] = []
    failed: List[str] = []
    t0 = time.perf_counter()

    for lang, vt, actor_name in targets:
        ds_dir = args.datasets_dir / lang / vt
        if not args.force and is_already_trained(manifest_path, lang, vt):
            print(f"[SKIP-DONE] {lang}/{vt} ({actor_name}) already local-bsa-trained with .index", flush=True)
            skipped.append(f"{lang}/{vt}")
            continue
        if not ds_dir.exists():
            print(f"[SKIP-NODATA] {lang}/{vt} dataset dir missing: {ds_dir}", flush=True)
            failed.append(f"{lang}/{vt}:missing_dataset")
            continue

        planned.append({"lang": lang, "voice_type": vt, "actor_name": actor_name, "dataset_dir": str(ds_dir)})
        cli_args = [
            "--voice-type",
            vt,
            "--lang",
            lang,
            "--dataset-dir",
            str(ds_dir),
            "--models-dir",
            str(args.models_dir),
            "--epochs",
            str(args.epochs),
            "--batch-size",
            str(args.batch_size),
            "--device",
            args.device,
            "--actor-name",
            actor_name,
        ]
        if not args.fp16:
            cli_args.append("--no-fp16")
        if args.dry_run:
            cli_args.append("--dry-run")

        print(f"\n=== [BATCH] {lang}/{vt} ({actor_name}) epochs={args.epochs} dry_run={args.dry_run} ===", flush=True)
        rc = train_rvc.main(cli_args)
        if rc == 0:
            trained.append(f"{lang}/{vt}")
            if not args.dry_run:
                regenerate_catalog(args.models_dir)
        else:
            failed.append(f"{lang}/{vt}:rc={rc}")

    summary = {
        "queue": args.queue,
        "requested": len(targets),
        "planned": len(planned),
        "trained": trained,
        "skipped": skipped,
        "failed": failed,
        "epochs": args.epochs,
        "fp16": args.fp16,
        "dry_run": args.dry_run,
        "elapsed_secs": round(time.perf_counter() - t0, 2),
    }
    print("\n[BATCH-TRAIN SUMMARY]", json.dumps(summary, ensure_ascii=False), flush=True)

    cb_label = args.callback_label.strip() or (
        "voice:batch_trainer_contract_verified" if args.dry_run else "voice:bsa_self_trained_flagship_ready"
    )
    train_rvc.emit_callback(cb_label, summary)
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
