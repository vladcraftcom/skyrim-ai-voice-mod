"""Official Skyrim Actor-Name RVC v2 Pool Sync & Exact Cast Mapper (M45-2, journal#813, #814, #816).

1. Preserves all existing versioned EN/RU models in `data/rvc_models/manifest.json` (never overwrites).
2. Downloads 13 HTTP-200 verified EN Skyrim actor RVC v2 models + Татьяна Шитова (RU `femalenord`).
3. Maps all 16 already-downloaded official Skyrim RU voice actors onto their exact 23 official
   Skyrim `VoiceType` keys (Ulfric, Tullius, Paarthurnax, Alduin, Arngeir, Brynjolf, Cicero,
   Serana, Neloth, Delvin, Galmar, Clavicus Vile, DarkElf, Soldier, Fura, etc.) + EN Serana/Meridia.
4. Regenerates `data/rvc_models/manifest.json` (UTF-8 no BOM) and `data/rvc_models/CATALOG.md`.
5. Emits planned callback `voice:actor_pool_synced` when `MULTITOOL_CALLBACK_URL` is set.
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
import zipfile
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import requests

sys.stdout.reconfigure(encoding="utf-8")

ROOT = Path(__file__).resolve().parents[1]
MODELS_ROOT = ROOT / "data" / "rvc_models"
MANIFEST_JSON = MODELS_ROOT / "manifest.json"
CATALOG_MD = MODELS_ROOT / "CATALOG.md"


# Verified HTTP-200 HuggingFace actor downloads (journal#814)
EN_ACTOR_DOWNLOADS: List[Dict[str, Any]] = [
    {
        "voice_types": ["maleuniquetullius"],
        "slug": "michael_hogan_tullius",
        "actor_name": "Michael Hogan (General Tullius)",
        "display_name": "Skyrim General Tullius — Michael Hogan (RVC v2)",
        "source_repo": "Akitai/MiscModels",
        "files": ["GeneralTullius/GeneralTullius.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["maleuniquemercerfrey", "maleeventoned"],
        "slug": "stephen_russell_mercer_frey",
        "actor_name": "Stephen Russell (Mercer Frey / MaleEvenToned)",
        "display_name": "Skyrim Mercer Frey / Belethor — Stephen Russell (RVC v2 48k)",
        "source_repo": "RoyalAce/mercer_frey_rvc_v2_48k_350_epochs",
        "files": ["mercer_frey.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["maleuniquebrynjolf"],
        "slug": "robin_atkin_downes_brynjolf",
        "actor_name": "Robin Atkin Downes (Brynjolf)",
        "display_name": "Skyrim Brynjolf — Robin Atkin Downes (RVC v2 48k)",
        "source_repo": "RoyalAce/brynjolf_rvc_v2_48k_150_epochs_38.4k_steps",
        "files": ["brynjolf.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["maleargonian"],
        "slug": "tim_blaney_argonian",
        "actor_name": "Tim Blaney (Skyrim Male Argonian)",
        "display_name": "Skyrim Male Argonian — Tim Blaney (RVC v2)",
        "source_repo": "puro-changed/rvc_models",
        "files": ["skyrimargonianmalev8.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["malekhajiit"],
        "slug": "andre_sogliuzzo_khajiit_250e",
        "actor_name": "Andre Sogliuzzo (Skyrim Male Khajiit 250e)",
        "display_name": "Skyrim Male Khajiit v2 (250e) — Andre Sogliuzzo (RVC v2)",
        "source_repo": "Oyamanekosan/OyamanekosanRVC",
        "files": ["Skyrim-Khajiit-Male_v2_250e.zip"],
        "set_active": False,  # keep v1 active, add as v2 candidate
    },
    {
        "voice_types": ["maledarkelf"],
        "slug": "keith_szarabajka_darkelf",
        "actor_name": "Keith Szarabajka (MaleDarkElf / Erandur)",
        "display_name": "Skyrim MaleDarkElf — Keith Szarabajka (Joshua Graham 300e RVC v2)",
        "source_repo": "InductiveGrub/JoshuaGraham",
        "files": ["JoshuaGraham.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["maleyoungeager"],
        "slug": "jason_marsden_youngeager",
        "actor_name": "Jason Marsden (MaleYoungEager / Sven / Courier)",
        "display_name": "Skyrim MaleYoungEager — Jason Marsden (RVC v2)",
        "source_repo": "joeldabest638/MaxGoof",
        "files": ["maxgoof.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["malebrute"],
        "slug": "jim_cummings_brute",
        "actor_name": "Jim Cummings (MaleBrute / Vignar / Olfrid)",
        "display_name": "Skyrim MaleBrute — Jim Cummings (RVC v2)",
        "source_repo": "EvanTheToonGuy40/RVC_Models",
        "files": ["PeteJimCummings.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["malenord"],
        "slug": "michael_gough_nord",
        "actor_name": "Michael Gough (MaleNord / Ralof / Balgruuf)",
        "display_name": "Skyrim MaleNord — Michael Gough (RVC v2)",
        "source_repo": "lainlives/Deckard_Cain-RVC-32k-wavlm-plus-RefineGAN",
        "files": ["Deckard Cain2_205.pth", "Deckard Cain2.index"],
        "set_active": True,
    },
    {
        "voice_types": ["femaledarkelf", "femaleuniquenightmother"],
        "slug": "lani_minella_femaledarkelf",
        "actor_name": "Lani Minella (FemaleDarkElf / Night Mother)",
        "display_name": "Skyrim FemaleDarkElf — Lani Minella (RVC v2 150e)",
        "source_repo": "magnus-son/NancyDrew_LaniMinella_RVCv2_150e",
        "files": ["NancyDrew_RVCv2_150e.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["dlc2maleuniquemiraak"],
        "slug": "peter_jessop_miraak",
        "actor_name": "Peter Jessop (Miraak)",
        "display_name": "Skyrim Miraak — Peter Jessop (RVC v2 260e)",
        "source_repo": "tehepiclemon/Paladin_Danse",
        "files": ["Danse_e260_s28600.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["dlc1maleuniqueharkon"],
        "slug": "richard_epcar_harkon",
        "actor_name": "Richard Epcar (Lord Harkon)",
        "display_name": "Skyrim Lord Harkon — Richard Epcar (RVC v2)",
        "source_repo": "AuraBoiii/RandomModels",
        "files": ["RaidenMK.zip"],
        "set_active": True,
    },
    {
        "voice_types": ["femaleuniqueastrid"],
        "slug": "cindy_robinson_astrid",
        "actor_name": "Cindy Robinson (Astrid)",
        "display_name": "Skyrim Astrid — Cindy Robinson (RVC v2)",
        "source_repo": "EthanRhys/Amy-Rose-Cindy-Robinson",
        "files": ["Amy-Rose-Cindy-Robinson.zip"],
        "set_active": True,
    },
]

RU_ACTOR_DOWNLOADS: List[Dict[str, Any]] = [
    {
        "voice_types": ["femalenord"],
        "slug": "tatyana_shitova_femalenord",
        "actor_name": "Татьяна Шитова",
        "display_name": "Skyrim RU FemaleNord (Гердур / Мьол / Стражницы) — Татьяна Шитова (RVC v2)",
        "source_repo": "mbsoft/YandexAliceRVC",
        "files": ["YandexAlice.zip"],
        "set_active": True,
    },
]

# Official Skyrim RU cast mappings for the 16 actors ALREADY downloaded in data/rvc_models/ru/
# Maps substring of normalized actor_name -> list of official Skyrim VoiceTypes
OFFICIAL_RU_CAST_MAPPINGS: List[Tuple[str, List[str], str]] = [
    ("чонишвили", ["maleuniqueulfric", "maleuniquemalacath"], "Ульфрик Буревестник / Малакат"),
    ("вячеслав баранов", ["maleuniquetullius"], "Генерал Туллий"),
    ("иван жарков", ["cruniquepaarthurnax", "crdragonpaarthurnaxvoice"], "Партурнакс"),
    ("михаил белякович", ["cruniquealduin", "dlc1maleuniqueflorentius"], "Алдуин / Флоренций"),
    ("виктор бохон", ["maleuniquearngeir"], "Арнгейр"),
    ("всеволод кузнецов", ["maleuniquebrynjolf"], "Бриньольф"),
    ("никита прозоровский", ["maleuniquedelvinmallory"], "Делвин Меллори"),
    ("дмитрий филимонов", ["maleuniqueclavicusvile", "crhagravenvoice", "malewarlock"], "Клавикус Вайл / Маги"),
    ("сергей бурунов", ["maleuniquecicero", "maleuniquedbblackdoor", "maleuniqueghost"], "Цицерон / Чёрная Дверь"),
    ("денис беспалый", ["maleuniquegalmar", "maleuniquedbguardian"], "Галмар Каменный Кулак"),
    ("вероника саркисова", ["dlc1seranavoice"], "Серана (Dawnguard)"),
    ("елена шульман", ["dlc1femaleuniquefura"], "Фура Кровавый Рот (Dawnguard)"),
    ("леонид белозорович", ["dlc2maleuniqueneloth"], "Нелот (Dragonborn)"),
    ("сергей чихачев", ["dlc2maledarkelfcommoner"], "Данмеры Солстхейма (Dragonborn)"),
    ("владислав коп", ["maledarkelf", "dlc2rieklingvoice"], "Данмеры-мужчины / Риклинги"),
    ("кирилл радциг", ["malesoldier"], "Имперские солдаты / Гай Марон"),
]


def hf_encode(path: str) -> str:
    return "/".join(urllib.parse.quote(p, safe="") for p in path.split("/"))


def download_file(url: str, dest: Path) -> bool:
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists() and dest.stat().st_size > 1024:
        return True
    tmp = dest.with_suffix(dest.suffix + ".part")
    for attempt in range(3):
        try:
            with requests.get(url, stream=True, timeout=90) as r:
                r.raise_for_status()
                with open(tmp, "wb") as f:
                    for chunk in r.iter_content(chunk_size=256 * 1024):
                        if chunk:
                            f.write(chunk)
            if tmp.stat().st_size > 1024:
                tmp.replace(dest)
                return True
        except Exception as exc:
            if attempt == 2:
                print(f"[WARN] download failed {url}: {exc}", flush=True)
    if tmp.exists():
        tmp.unlink(missing_ok=True)
    return False


def find_pth_and_index(folder: Path) -> Tuple[Optional[Path], Optional[Path]]:
    pths = sorted(folder.rglob("*.pth"))
    idxs = sorted(folder.rglob("*.index"))
    # Prefer non-G_/D_ discriminator checkpoints if multiple pths exist
    best_pth = None
    for p in pths:
        name_l = p.name.lower()
        if not name_l.startswith("g_") and not name_l.startswith("d_"):
            best_pth = p
            break
    if best_pth is None and pths:
        best_pth = pths[0]
    best_idx = idxs[0] if idxs else None
    return best_pth, best_idx


def fetch_actor_pack(lang: str, spec: Dict[str, Any], now_iso: str) -> Optional[Dict[str, Any]]:
    repo = spec["source_repo"]
    slug = spec["slug"]
    out_dir = MODELS_ROOT / lang / "actors" / slug
    out_dir.mkdir(parents=True, exist_ok=True)

    # Check if already extracted
    pth, idx = find_pth_and_index(out_dir)
    first_url = f"https://huggingface.co/{repo}/resolve/main/{hf_encode(spec['files'][0])}"
    if pth is None:
        for rel in spec["files"]:
            url = f"https://huggingface.co/{repo}/resolve/main/{hf_encode(rel)}"
            fname = Path(rel).name
            dest = out_dir / fname
            if not download_file(url, dest):
                return None
            if dest.suffix.lower() == ".zip":
                try:
                    with zipfile.ZipFile(dest, "r") as zf:
                        for member in zf.namelist():
                            if member.endswith("/") or "__MACOSX" in member:
                                continue
                            low = member.lower()
                            if low.endswith(".pth") or low.endswith(".index"):
                                target = out_dir / Path(member).name
                                with zf.open(member) as src, open(target, "wb") as dst:
                                    dst.write(src.read())
                except Exception as exc:
                    print(f"[WARN] zip extract failed {dest}: {exc}", flush=True)
                    return None
        pth, idx = find_pth_and_index(out_dir)

    if pth is None:
        print(f"[WARN] no .pth found after extracting {repo}", flush=True)
        return None

    return {
        "lang": lang,
        "voice_types": spec["voice_types"],
        "actor_name": spec["actor_name"],
        "display_name": spec["display_name"],
        "source_repo": repo,
        "source_url": first_url,
        "downloaded_at_utc": now_iso,
        "pth_path": str(pth),
        "index_path": str(idx) if idx else None,
        "model_name": pth.stem,
        "set_active": spec.get("set_active", True),
    }


def register_version_entry(
    manifest: Dict[str, Any],
    lang: str,
    vt: str,
    entry_tpl: Dict[str, Any],
    set_active: bool,
) -> str:
    vt = vt.strip().lower()
    active_map = manifest["ru"] if lang == "ru" else manifest["en"]
    versions_map = manifest["versions_ru"] if lang == "ru" else manifest["versions_en"]
    vlist: List[Dict[str, Any]] = versions_map.setdefault(vt, [])

    # Deduplicate by pth_path so re-runs are idempotent
    for existing in vlist:
        if Path(existing["pth_path"]).resolve() == Path(entry_tpl["pth_path"]).resolve():
            if set_active:
                active_map[vt] = existing
            return existing["version"]

    taken = {e.get("version", "") for e in vlist}
    n = len(vlist) + 1
    while f"v{n}" in taken:
        n += 1
    ver = f"v{n}"

    entry = {
        "voice_type": vt,
        "lang": lang,
        "version": ver,
        "model_name": entry_tpl["model_name"],
        "display_name": entry_tpl["display_name"],
        "actor_name": entry_tpl["actor_name"],
        "source_repo": entry_tpl["source_repo"],
        "source_url": entry_tpl["source_url"],
        "downloaded_at_utc": entry_tpl["downloaded_at_utc"],
        "pth_path": entry_tpl["pth_path"],
        "f0_up_key": entry_tpl.get("f0_up_key", 0),
        "index_rate": entry_tpl.get("index_rate", 0.65),
    }
    if entry_tpl.get("index_path"):
        entry["index_path"] = entry_tpl["index_path"]

    vlist.append(entry)
    if set_active or vt not in active_map:
        active_map[vt] = entry
    return ver


def write_catalog(manifest: Dict[str, Any]) -> None:
    lines = [
        "# Skyrim AI Voice Mod — Versioned RVC Voice Model Catalog",
        "",
        "Generated automatically by `scripts/sync_actor_rvc_pool.py`.",
        "",
        "| Lang | VoiceType | Version | Active | Actor / Model Name | Source Repo | Source URL |",
        "|---|---|---|---|---|---|---|",
    ]
    for lang, vkey, akey in [("en", "versions_en", "en"), ("ru", "versions_ru", "ru")]:
        active_map = manifest.get(akey, {})
        versions_map = manifest.get(vkey, {})
        for vt in sorted(versions_map.keys()):
            active_ver = active_map.get(vt, {}).get("version")
            for e in versions_map[vt]:
                is_act = "YES" if e.get("version") == active_ver else ""
                lines.append(
                    f"| {lang} | `{vt}` | `{e.get('version','v1')}` | {is_act} | "
                    f"{e.get('actor_name') or e.get('model_name','')} | "
                    f"`{e.get('source_repo','')}` | {e.get('source_url','')} |"
                )
    CATALOG_MD.write_text("\n".join(lines) + "\n", encoding="utf-8")


def emit_callback(payload: Dict[str, Any]) -> None:
    cb_url = os.environ.get("MULTITOOL_CALLBACK_URL", "").strip()
    if not cb_url:
        return
    try:
        requests.post(
            cb_url,
            json={
                "uuid": str(uuid.uuid4()),
                "type": "notification",
                "label": "voice:actor_pool_synced",
                "text": json.dumps(payload, ensure_ascii=False),
            },
            timeout=10,
        )
    except Exception as exc:
        print(f"[WARN] callback failed: {exc}", flush=True)


def main() -> int:
    now_iso = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    manifest = json.loads(MANIFEST_JSON.read_text(encoding="utf-8-sig"))
    manifest.setdefault("en", {})
    manifest.setdefault("ru", {})
    manifest.setdefault("versions_en", {})
    manifest.setdefault("versions_ru", {})

    # 1. Parallel download of 13 EN actor models + 1 RU (Татьяна Шитова)
    tasks: List[Tuple[str, Dict[str, Any]]] = [("en", s) for s in EN_ACTOR_DOWNLOADS] + [
        ("ru", s) for s in RU_ACTOR_DOWNLOADS
    ]
    downloaded_en = 0
    downloaded_ru = 0
    failed: List[str] = []

    print(f"[M45-2] Downloading {len(tasks)} verified actor RVC v2 packs...", flush=True)
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        futs = {
            pool.submit(fetch_actor_pack, lang, spec, now_iso): (lang, spec)
            for lang, spec in tasks
        }
        for fut in concurrent.futures.as_completed(futs):
            lang, spec = futs[fut]
            res = fut.result()
            if not res:
                failed.append(f"{lang}:{spec['slug']}")
                continue
            for vt in res["voice_types"]:
                ver = register_version_entry(manifest, lang, vt, res, res["set_active"])
                print(f"  [OK] {lang}/{vt}@{ver} <- {res['actor_name']} ({res['source_repo']})", flush=True)
            if lang == "en":
                downloaded_en += 1
            else:
                downloaded_ru += 1

    # 2. Fix EN exact keys for existing Serana (femalenord) and Meridia (femalecommander)
    if "femalenord" in manifest["en"]:
        serana = dict(manifest["en"]["femalenord"])
        serana["actor_name"] = "Laura Bailey (Serana)"
        serana["display_name"] = "Skyrim Serana — Laura Bailey (RVC v2)"
        register_version_entry(manifest, "en", "dlc1seranavoice", serana, True)
    if "femalecommander" in manifest["en"]:
        meridia = dict(manifest["en"]["femalecommander"])
        meridia["actor_name"] = "Jean Gilpin (Meridia)"
        meridia["display_name"] = "Skyrim Meridia — Jean Gilpin (RVC v2)"
        register_version_entry(manifest, "en", "femaleuniquemeridia", meridia, True)

    # 3. Map all 16 already-downloaded official Skyrim RU actors onto their exact 23 VoiceTypes
    all_ru_entries: List[Dict[str, Any]] = []
    for vlist in manifest["versions_ru"].values():
        all_ru_entries.extend(vlist)

    ru_official_mapped = 0
    for needle, target_vts, role_label in OFFICIAL_RU_CAST_MAPPINGS:
        found = None
        for entry in all_ru_entries:
            an = (entry.get("actor_name") or "").lower().replace("ё", "е")
            if needle in an:
                found = entry
                break
        if not found:
            print(f"  [MISS-LOCAL] {needle} ({role_label})", flush=True)
            continue
        for vt in target_vts:
            tpl = dict(found)
            tpl["display_name"] = f"Skyrim RU {role_label} — {found['actor_name']} (RVC v2)"
            ver = register_version_entry(manifest, "ru", vt, tpl, True)
            ru_official_mapped += 1
            print(f"  [MAP-RU] ru/{vt}@{ver} <- {found['actor_name']} ({role_label})", flush=True)

    # Sort keys cleanly and save UTF-8 without BOM
    for k in ("en", "ru", "versions_en", "versions_ru"):
        manifest[k] = dict(sorted(manifest[k].items()))
    MANIFEST_JSON.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    write_catalog(manifest)

    total_en_active = len(manifest["en"])
    total_ru_active = len(manifest["ru"])
    total_versioned = sum(len(v) for v in manifest["versions_en"].values()) + sum(
        len(v) for v in manifest["versions_ru"].values()
    )
    summary = {
        "downloaded_en_packs": downloaded_en,
        "downloaded_ru_packs": downloaded_ru,
        "failed": failed,
        "ru_official_voice_types_mapped": ru_official_mapped,
        "en_active_voice_types": total_en_active,
        "ru_active_voice_types": total_ru_active,
        "total_versioned_entries": total_versioned,
    }
    print("\n[M45-2 SUMMARY]", json.dumps(summary, ensure_ascii=False), flush=True)
    emit_callback(summary)
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
