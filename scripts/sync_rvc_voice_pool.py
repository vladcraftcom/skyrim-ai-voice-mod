"""Bulk Versioned RVC Voice Pool Sync & Provenance Cataloger (M44-2, journal#800, #801, #803).

Downloads all Russian dubbing actors & actresses from `niobures/RVC-Models/rvc-big-ru-voice-pack`
(`Актеры дублежа` + `Актрисы дублежа`), preserves all existing EN Skyrim RVC v2 models as `v1`,
assigns monotonic versions (`v1`, `v2`, `v3`, ...) per Skyrim `VoiceType` so duplicates NEVER
overwrite each other, and writes:
  - `data/rvc_models/manifest.json` (active + full `versions_en` / `versions_ru` with provenance)
  - `data/rvc_models/CATALOG.md`    (human-readable table of every model, version, actor, source URL)
"""

from __future__ import annotations

import concurrent.futures
import datetime
import json
import os
import re
import sys
import urllib.parse
import uuid
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import requests

ROOT = Path(__file__).resolve().parents[1]
MODELS_ROOT = ROOT / "data" / "rvc_models"
SOURCES_JSON = MODELS_ROOT / "sources.json"
MANIFEST_JSON = MODELS_ROOT / "manifest.json"
CATALOG_MD = MODELS_ROOT / "CATALOG.md"

HF_REPO = "niobures/RVC-Models"
HF_API_TREE = f"https://huggingface.co/api/models/{HF_REPO}/tree/main"
HF_RESOLVE = f"https://huggingface.co/{HF_REPO}/resolve/main"

# Deterministic Skyrim VoiceType buckets for Russian dubbing actors/actresses.
MALE_VOICE_TYPES = [
    "malenord",
    "maleguard",
    "maleeventoned",
    "malecommander",
    "maleoldgrumpy",
    "malebrute",
    "maleslycynical",
    "maleelfhaughty",
    "malekhajiit",
    "maleargonian",
    "malesoldier",
    "malecommoner",
]

FEMALE_VOICE_TYPES = [
    "femalenord",
    "femaleeventoned",
    "femalecommander",
    "femaleyoungeager",
    "femaleelfhaughty",
    "femalecommoner",
    "femaleoldgrumpy",
]

# Preferred first-slot (v1) Russian dubbing actor -> Skyrim VoiceType mappings.
PREFERRED_ACTOR_MAP = {
    "александр головчанский": "maleguard",
    "всеволод кузнецов": "malenord",
    "борис репетур": "maleslycynical",
    "владимир зайцев": "malecommander",
    "денис беспалый": "maleeventoned",
    "александр клюквин": "maleoldgrumpy",
    "виктор бохон": "malebrute",
    "андрей ярославцев": "maleelfhaughty",
    "дмитрий филимонов": "malekhajiit",
    "владимир ерёмин": "maleargonian",
    "ольга зубкова": "femalecommander",
    "елена шульман": "femalenord",
    "любовь германова": "femaleoldgrumpy",
    "татьяна телегина": "femaleeventoned",
    "светлана репетина": "femaleelfhaughty",
    "юлия романова": "femaleyoungeager",
}

CYR_TRANSLIT = {
    "а": "a", "б": "b", "в": "v", "г": "g", "д": "d", "е": "e", "ё": "yo", "ж": "zh",
    "з": "z", "и": "i", "й": "y", "к": "k", "л": "l", "м": "m", "н": "n", "о": "o",
    "п": "p", "р": "r", "с": "s", "т": "t", "у": "u", "ф": "f", "х": "kh", "ц": "ts",
    "ч": "ch", "ш": "sh", "щ": "shch", "ъ": "", "ы": "y", "ь": "", "э": "e", "ю": "yu", "я": "ya",
}


def slugify(name: str) -> str:
    out = []
    for ch in name.strip().lower():
        if ch in CYR_TRANSLIT:
            out.append(CYR_TRANSLIT[ch])
        elif ch.isascii() and (ch.isalnum() or ch in ("_", "-")):
            out.append(ch)
        else:
            out.append("_")
    s = re.sub(r"_+", "_", "".join(out)).strip("_")
    return s or "actor"


def hf_encode_path(path: str) -> str:
    return "/".join(urllib.parse.quote(part, safe="") for part in path.split("/"))


def hf_list_tree(subpath: str) -> List[Dict[str, Any]]:
    url = f"{HF_API_TREE}/{hf_encode_path(subpath)}"
    r = requests.get(url, timeout=30)
    r.raise_for_status()
    return r.json()


def download_file(url: str, dest: Path, expected_size: int = 0) -> bool:
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists() and dest.stat().st_size > 1024:
        if expected_size <= 0 or abs(dest.stat().st_size - expected_size) < 4096:
            return True
    tmp = dest.with_suffix(dest.suffix + ".part")
    for attempt in range(3):
        try:
            with requests.get(url, stream=True, timeout=60) as resp:
                resp.raise_for_status()
                with open(tmp, "wb") as f:
                    for chunk in resp.iter_content(chunk_size=1024 * 256):
                        if chunk:
                            f.write(chunk)
            if tmp.stat().st_size > 1024:
                tmp.replace(dest)
                return True
        except Exception as exc:
            if attempt == 2:
                print(f"[WARN] failed {url}: {exc}", flush=True)
    if tmp.exists():
        tmp.unlink(missing_ok=True)
    return False


def collect_existing_en_models(now_iso: str) -> Tuple[Dict[str, Any], Dict[str, List[Any]]]:
    sources_by_vt: Dict[str, Dict[str, Any]] = {}
    if SOURCES_JSON.exists():
        raw = json.loads(SOURCES_JSON.read_text(encoding="utf-8-sig"))
        for m in raw.get("models", []):
            sources_by_vt[m["voice_type"].lower()] = m

    en_active: Dict[str, Any] = {}
    versions_en: Dict[str, List[Any]] = {}
    en_root = MODELS_ROOT / "en"
    if not en_root.exists():
        return en_active, versions_en

    for item in sorted(en_root.iterdir()):
        if not item.is_dir():
            continue
        vt = item.name.lower()
        pths = sorted(item.glob("*.pth"))
        if not pths:
            continue
        idxs = sorted(item.glob("*.index"))
        src = sources_by_vt.get(vt, {})
        entry = {
            "voice_type": vt,
            "lang": "en",
            "version": "v1",
            "model_name": pths[0].stem,
            "display_name": src.get("display_name", f"Skyrim EN {vt}"),
            "actor_name": src.get("display_name", vt),
            "source_repo": src.get("repo", "huggingface"),
            "source_url": src.get("url", ""),
            "downloaded_at_utc": now_iso,
            "pth_path": str(pths[0]),
            "f0_up_key": 0,
            "index_rate": 0.65,
        }
        if idxs:
            entry["index_path"] = str(idxs[0])
        en_active[vt] = entry
        versions_en[vt] = [entry]
    return en_active, versions_en


def discover_ru_dubbing_actors() -> List[Tuple[str, str, str]]:
    """Returns list of `(gender, actor_name, hf_dir_path)`."""
    jobs: List[Tuple[str, str, str]] = []
    categories = [
        ("male", "rvc-big-ru-voice-pack/Актеры дублежа"),
        ("female", "rvc-big-ru-voice-pack/Актрисы дублежа"),
    ]
    for gender, cat_path in categories:
        items = hf_list_tree(cat_path)
        for it in items:
            if it.get("type") != "directory":
                continue
            full_path = it["path"]
            actor_name = full_path.rsplit("/", 1)[-1].strip()
            if not actor_name:
                continue
            jobs.append((gender, actor_name, full_path))
    return jobs


def assign_voice_type(gender: str, actor_name: str, rr_idx: int) -> str:
    lower = actor_name.strip().lower()
    if lower in PREFERRED_ACTOR_MAP:
        return PREFERRED_ACTOR_MAP[lower]
    pool = MALE_VOICE_TYPES if gender == "male" else FEMALE_VOICE_TYPES
    return pool[rr_idx % len(pool)]


def process_actor_job(
    job: Tuple[str, str, str, str, str],
    now_iso: str,
) -> Optional[Dict[str, Any]]:
    gender, actor_name, hf_dir_path, voice_type, version = job
    slug = slugify(actor_name)
    try:
        files = hf_list_tree(hf_dir_path)
    except Exception as exc:
        print(f"[WARN] tree failed for {actor_name}: {exc}", flush=True)
        return None

    pth_item = next((f for f in files if f.get("type") == "file" and f["path"].lower().endswith(".pth")), None)
    idx_item = next((f for f in files if f.get("type") == "file" and f["path"].lower().endswith(".index")), None)
    if not pth_item:
        print(f"[SKIP] no .pth in {hf_dir_path}", flush=True)
        return None

    dest_dir = MODELS_ROOT / "ru" / voice_type / f"{version}_{slug}"
    pth_url = f"{HF_RESOLVE}/{hf_encode_path(pth_item['path'])}"
    pth_dest = dest_dir / f"{slug}.pth"
    ok_pth = download_file(pth_url, pth_dest, int(pth_item.get("size", 0)))
    if not ok_pth:
        return None

    idx_dest: Optional[Path] = None
    if idx_item:
        idx_url = f"{HF_RESOLVE}/{hf_encode_path(idx_item['path'])}"
        cand_idx = dest_dir / f"{slug}.index"
        if download_file(idx_url, cand_idx, int(idx_item.get("size", 0))):
            idx_dest = cand_idx

    entry: Dict[str, Any] = {
        "voice_type": voice_type,
        "lang": "ru",
        "version": version,
        "model_name": slug,
        "display_name": f"RU Dubbing ({gender}): {actor_name}",
        "actor_name": actor_name,
        "source_repo": HF_REPO,
        "source_url": pth_url,
        "downloaded_at_utc": now_iso,
        "pth_path": str(pth_dest),
        "f0_up_key": 0,
        "index_rate": 0.65,
    }
    if idx_dest:
        entry["index_path"] = str(idx_dest)
    print(f"[OK] {voice_type}@{version} <- {actor_name} ({pth_dest.stat().st_size // 1048576}MB)", flush=True)
    return entry


def write_catalog_md(manifest: Dict[str, Any]) -> None:
    lines = [
        "# Skyrim AI Voice Mod — Versioned RVC Voice Model Catalog",
        "",
        "Generated automatically by `scripts/sync_rvc_voice_pool.py`.",
        "",
        "| Lang | VoiceType | Version | Active | Actor / Model Name | Source Repo | Source URL |",
        "|---|---|---|---|---|---|---|",
    ]
    for lang, active_key, versions_key in [("en", "en", "versions_en"), ("ru", "ru", "versions_ru")]:
        active_map = manifest.get(active_key, {})
        ver_map = manifest.get(versions_key, {})
        for vt in sorted(ver_map.keys()):
            active_ver = active_map.get(vt, {}).get("version", "")
            for e in ver_map[vt]:
                is_act = "YES" if e.get("version") == active_ver else ""
                actor = e.get("actor_name") or e.get("model_name") or ""
                repo = e.get("source_repo") or ""
                url = e.get("source_url") or ""
                lines.append(f"| {lang} | `{vt}` | `{e.get('version','v1')}` | {is_act} | {actor} | `{repo}` | {url} |")
    CATALOG_MD.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    now_iso = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    en_active, versions_en = collect_existing_en_models(now_iso)

    actors = discover_ru_dubbing_actors()
    print(f"Discovered {len(actors)} Russian dubbing actor/actress directories in {HF_REPO}", flush=True)

    # Sort so preferred actors get v1 first on their target VoiceType!
    def sort_key(item: Tuple[str, str, str]) -> Tuple[int, str, str]:
        g, name, _ = item
        is_pref = 0 if name.strip().lower() in PREFERRED_ACTOR_MAP else 1
        return (is_pref, g, name.lower())

    actors.sort(key=sort_key)

    vt_counters: Dict[str, int] = {}
    planned_jobs: List[Tuple[str, str, str, str, str]] = []
    male_rr = 0
    female_rr = 0
    for gender, actor_name, hf_dir in actors:
        rr = male_rr if gender == "male" else female_rr
        vt = assign_voice_type(gender, actor_name, rr)
        if gender == "male":
            male_rr += 1
        else:
            female_rr += 1
        n = vt_counters.get(vt, 0) + 1
        vt_counters[vt] = n
        version = f"v{n}"
        planned_jobs.append((gender, actor_name, hf_dir, vt, version))

    ru_entries: List[Dict[str, Any]] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        for res in pool.map(lambda j: process_actor_job(j, now_iso), planned_jobs):
            if res is not None:
                ru_entries.append(res)

    ru_active: Dict[str, Any] = {}
    versions_ru: Dict[str, List[Any]] = {}
    # Order by version number so v1 is active by default
    ru_entries.sort(key=lambda e: (e["voice_type"], int(e["version"].lstrip("v") or "1")))
    for e in ru_entries:
        vt = e["voice_type"]
        versions_ru.setdefault(vt, []).append(e)
        if vt not in ru_active:
            ru_active[vt] = e

    manifest = {
        "en": en_active,
        "ru": ru_active,
        "versions_en": versions_en,
        "versions_ru": versions_ru,
    }
    MANIFEST_JSON.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    write_catalog_md(manifest)

    en_total = sum(len(v) for v in versions_en.values())
    ru_total = sum(len(v) for v in versions_ru.values())
    total = en_total + ru_total
    print(
        f"RVC_BULK_SYNC_COMPLETED: en_versions={en_total} ru_versions={ru_total} total={total} manifest={MANIFEST_JSON}",
        flush=True,
    )

    if os.environ.get("MULTITOOL_DEBUG_MODE") == "1" and os.environ.get("MULTITOOL_CALLBACK_URL"):
        try:
            requests.post(
                os.environ["MULTITOOL_CALLBACK_URL"],
                json={
                    "uuid": str(uuid.uuid4()),
                    "type": "notification",
                    "label": "voice:rvc_bulk_sync_completed",
                    "text": json.dumps(
                        {
                            "en_versions": en_total,
                            "ru_versions": ru_total,
                            "total_models": total,
                            "manifest_path": str(MANIFEST_JSON),
                        }
                    ),
                },
                timeout=5,
            )
        except Exception:
            pass

    return 0 if ru_total >= 50 else 1


if __name__ == "__main__":
    sys.exit(main())
