"""Indexed RVC v2 Replacement Sync & Torch-Load Auditor (M46-1, journal#827, #828, #829, #830).

Downloads, extracts, verifies (both `.index` presence AND `torch.load` standard RVC v2 format),
and activates all 16 verified `.pth` + `.index` replacement models from journal#829:
- RU Quest Actors (6): Сергей Чонишвили (Ulfric 200e + backup Dom Toretto), Всеволод Кузнецов,
  Сергей Бурунов, Никита Прозоровский, Дмитрий Филимонов, Владислав Копп.
- RU Official Core Cast (4): Илья Исаев (Esbern/Odahviing), Пётр Гланц (Mehrunes Dagon/Lachance),
  Владимир Антоник (Emperor), Дарья Фролова (FemaleYoungEager).
- RU Generic Pool (2–3): Борис Репетур (300e), Руслан Габидуллин (150e), Владимир Зайцев (optional .rar).
- EN Skyrim Cast (3): Michael Gough / Jarl Balgruuf (fixes broken `en/malenord` Deckard Cain!),
  Christopher Plummer (Arngeir), Dwight Schultz (Neloth).

Preserves all existing versions monotonically (`v1..vN`) in `data/rvc_models/manifest.json`,
sets `index_rate: 0.75` for indexed entries, regenerates `data/rvc_models/CATALOG.md`,
and emits `voice:indexed_pool_upgraded` when `MULTITOOL_CALLBACK_URL` is set.
"""

from __future__ import annotations

import concurrent.futures
import datetime
import json
import os
import shutil
import subprocess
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


INDEXED_REPLACEMENTS: List[Dict[str, Any]] = [
    # --- RU QUEST ACTORS (6) ---
    {
        "lang": "ru",
        "voice_types": ["maleuniqueulfric", "maleuniquemalacath"],
        "slug": "ru_chonishvili_200e_idx",
        "actor_name": "Сергей Чонишвили (200e RMVPE + .index)",
        "display_name": "Skyrim RU Ульфрик Буревестник / Малакат — Сергей Чонишвили (200e RVC v2 + .index)",
        "source_repo": "hoffmaninai/Chonishvili",
        "urls": ["https://huggingface.co/hoffmaninai/Chonishvili/resolve/main/Chonoshvili.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniqueulfric"],
        "slug": "ru_chonishvili_toretto_550e_idx",
        "actor_name": "Сергей Чонишвили (Доминик Торетто 550e + .index)",
        "display_name": "Skyrim RU Ульфрик (Backup) — Сергей Чонишвили / Торетто (550e RVC v2 + .index)",
        "source_repo": "w1m1c/dominictoretto",
        "urls": ["https://huggingface.co/w1m1c/dominictoretto/resolve/main/dominictoretto.zip"],
        "set_active": False,  # keep 200e active, store 550e as versioned A/B backup
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniquebrynjolf"],
        "slug": "ru_kuznetsov_geralt_idx",
        "actor_name": "Всеволод Кузнецов (Геральт + .index)",
        "display_name": "Skyrim RU Бриньольф — Всеволод Кузнецов (Геральт RVC v2 + .index)",
        "source_repo": "w1m1c/vedmakgeralt",
        "urls": ["https://huggingface.co/w1m1c/vedmakgeralt/resolve/main/Geralt.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniquecicero"],
        "slug": "ru_burunov_idx",
        "actor_name": "Сергей Бурунов (RVC v2 + .index)",
        "display_name": "Skyrim RU Цицерон — Сергей Бурунов (RVC v2 + .index)",
        "source_repo": "pavel2306/Burunov",
        "urls": ["https://huggingface.co/pavel2306/Burunov/resolve/main/Burunov.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniquedelvinmallory"],
        "slug": "ru_prozorovsky_idx",
        "actor_name": "Никита Прозоровский (RVC v2 + .index)",
        "display_name": "Skyrim RU Делвин Меллори — Никита Прозоровский (RVC v2 + .index)",
        "source_repo": "Ivan679/Nikita_Prozorovsky",
        "urls": ["https://huggingface.co/Ivan679/Nikita_Prozorovsky/resolve/main/Nikita_Prozorovsky.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniqueclavicusvile"],
        "slug": "ru_filimonov_idx",
        "actor_name": "Дмитрий Филимонов (RVC v2 + .index)",
        "display_name": "Skyrim RU Клавикус Вайл — Дмитрий Филимонов (RVC v2 + .index)",
        "source_repo": "iamalexcaspian/DanielFenton-DannyPhantom-RusDub",
        "urls": [
            "https://huggingface.co/iamalexcaspian/DanielFenton-DannyPhantom-RusDub/resolve/main/DanielFenton-DannyPhantom-RusDub.zip"
        ],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maledarkelf"],
        "slug": "ru_kopp_idx",
        "actor_name": "Владислав Копп (RVC v2 + .index)",
        "display_name": "Skyrim RU MaleDarkElf — Владислав Копп (RVC v2 + .index)",
        "source_repo": "viva4o/vladislavkopp",
        "urls": ["https://huggingface.co/viva4o/vladislavkopp/resolve/main/vladislavkopp.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    # --- RU OFFICIAL CORE CAST (4 NEW ACTORS) ---
    {
        "lang": "ru",
        "voice_types": ["maleuniqueesbern", "cruniqueodahviing"],
        "slug": "ru_isaev_118e_idx",
        "actor_name": "Илья Исаев (Captain Price RU 118e + .index)",
        "display_name": "Skyrim RU Эсберн / Одавинг — Илья Исаев (118e RVC v2 + .index)",
        "source_repo": "Sergeantzero/COD_Black_Warfare",
        "urls": [
            "https://huggingface.co/Sergeantzero/COD_Black_Warfare/resolve/main/Captain%20Price%20(Modern%20Warfare%20II%202022%20Russian%20Dub).zip"
        ],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniquemehrunesdagon", "maleuniquedbspectrallachance"],
        "slug": "ru_glanz_snowie_idx",
        "actor_name": "Пётр Гланц / Иващенко (Snowie V3 + .index)",
        "display_name": "Skyrim RU Мерунес Дагон / Люсьен Лашанс — Пётр Гланц (RVC v2 + .index)",
        "source_repo": "Player1444/AI.models",
        "urls": [
            "https://huggingface.co/Player1444/AI.models/resolve/main/Peter%20Glantz%20(Trained%20on%20Snowie%20V3).zip"
        ],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["maleuniqueemperor"],
        "slug": "ru_antonik_300e_idx",
        "actor_name": "Владимир Антоник (300e + .index)",
        "display_name": "Skyrim RU Император Тит Мид II — Владимир Антоник (300e RVC v2 + .index)",
        "source_repo": "egroki/Antonik",
        "urls": ["https://huggingface.co/egroki/Antonik/resolve/main/Antonik.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["femaleyoungeager"],
        "slug": "ru_frolova_280e_idx",
        "actor_name": "Дарья Фролова (280e + .index)",
        "display_name": "Skyrim RU FemaleYoungEager (Элисиф / Изольда / Камилла) — Дарья Фролова (280e RVC v2 + .index)",
        "source_repo": "niobures/RVC-Models",
        "urls": [
            "https://huggingface.co/niobures/RVC-Models/resolve/main/rvc-big-ru-voice-pack/%D0%9F%D0%B5%D1%80%D1%81%D0%BE%D0%BD%D0%B0%D0%B6%D0%B8/%D0%9C%D0%B0%D1%80%D0%B8%D0%BD%D0%B5%D1%82/marinet_e280_s1680.pth",
            "https://huggingface.co/niobures/RVC-Models/resolve/main/rvc-big-ru-voice-pack/%D0%9F%D0%B5%D1%80%D1%81%D0%BE%D0%BD%D0%B0%D0%B6%D0%B8/%D0%9C%D0%B0%D1%80%D0%B8%D0%BD%D0%B5%D1%82/added_IVF224_Flat_nprobe_1_marinet_v2.index",
        ],
        "set_active": True,
        "index_rate": 0.75,
    },
    # --- RU GENERIC DUBBING POOL (2) ---
    {
        "lang": "ru",
        "voice_types": ["ru_dub_boris_repetur"],
        "slug": "ru_repetur_300e_idx",
        "actor_name": "Борис Репетур (300e + .index)",
        "display_name": "RU Dub — Борис Репетур (300e RVC v2 + .index)",
        "source_repo": "niobures/RVC-Models",
        "urls": [
            "https://huggingface.co/niobures/RVC-Models/resolve/main/rvc-big-ru-voice-pack/%D0%97%D0%B0%D0%B9%D1%87%D0%B8%D0%BA/tihonov/repetur_e300.pth",
            "https://huggingface.co/niobures/RVC-Models/resolve/main/rvc-big-ru-voice-pack/%D0%97%D0%B0%D0%B9%D1%87%D0%B8%D0%BA/tihonov/repetur_index.index",
        ],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "ru",
        "voice_types": ["ru_dub_ruslan_gabidullin"],
        "slug": "ru_gabidullin_150e_idx",
        "actor_name": "Руслан Габидуллин (150e + .index)",
        "display_name": "RU Dub — Руслан Габидуллин (150e RVC v2 + .index)",
        "source_repo": "Zirum/GabidullinRVC",
        "urls": ["https://huggingface.co/Zirum/GabidullinRVC/resolve/main/Gabidullin_v2_150e.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    # --- EN SKYRIM CAST (3, FIXING BROKEN en/malenord!) ---
    {
        "lang": "en",
        "voice_types": ["malenord"],
        "slug": "en_michael_gough_balgruuf_idx",
        "actor_name": "Michael Gough (Jarl Balgruuf / MaleNord + .index)",
        "display_name": "Skyrim EN MaleNord (Jarl Balgruuf / Ralof / Alvor / Vilkas) — Michael Gough (RVC v2 + .index)",
        "source_repo": "addiemum123/Jarl_Balgruff",
        "urls": ["https://huggingface.co/addiemum123/Jarl_Balgruff/resolve/main/jarl_balgruuf2.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "en",
        "voice_types": ["maleuniquearngeir"],
        "slug": "en_christopher_plummer_arngeir_300e_idx",
        "actor_name": "Christopher Plummer (Arngeir / Charles Muntz 300e + .index)",
        "display_name": "Skyrim EN Arngeir — Christopher Plummer (300e RVC v2 + .index)",
        "source_repo": "MrSneakyD/Other_Pixar_RVC_Models",
        "urls": ["https://huggingface.co/MrSneakyD/Other_Pixar_RVC_Models/resolve/main/CharlesMuntz.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
    {
        "lang": "en",
        "voice_types": ["dlc2maleuniqueneloth"],
        "slug": "en_dwight_schultz_neloth_250e_idx",
        "actor_name": "Dwight Schultz (Neloth / Ignitor 250e + .index)",
        "display_name": "Skyrim EN Neloth — Dwight Schultz (250e RVC v2 + .index)",
        "source_repo": "Coleereer/EGadd",
        "urls": ["https://huggingface.co/Coleereer/EGadd/resolve/main/Ignitor.zip"],
        "set_active": True,
        "index_rate": 0.75,
    },
]


def download_file(url: str, dest: Path) -> bool:
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists() and dest.stat().st_size > 10_000:
        return True
    try:
        with requests.get(url, stream=True, timeout=180, allow_redirects=True) as resp:
            if resp.status_code != 200:
                print(f"[WARN] HTTP {resp.status_code} for {url}", flush=True)
                return False
            tmp = dest.with_suffix(dest.suffix + ".part")
            with open(tmp, "wb") as f:
                for chunk in resp.iter_content(chunk_size=1024 * 256):
                    if chunk:
                        f.write(chunk)
            tmp.replace(dest)
        return True
    except Exception as exc:
        print(f"[WARN] download failed for {url}: {exc}", flush=True)
        return False


def find_pth_and_index(folder: Path) -> Tuple[Optional[Path], Optional[Path]]:
    pths = sorted(
        [p for p in folder.rglob("*.pth") if not p.name.startswith("G_") and not p.name.startswith("D_")],
        key=lambda p: p.stat().st_size,
        reverse=True,
    )
    if not pths:
        pths = sorted(folder.rglob("*.pth"), key=lambda p: p.stat().st_size, reverse=True)
    idxs = sorted(
        [p for p in folder.rglob("*.index") if p.stat().st_size > 1000],
        key=lambda p: (0 if "added" in p.name.lower() else 1, -p.stat().st_size),
    )
    return (pths[0] if pths else None, idxs[0] if idxs else None)


def verify_torch_load(pth_path: Path) -> Tuple[bool, str]:
    try:
        import torch  # type: ignore

        ckpt = torch.load(str(pth_path), map_location="cpu", weights_only=False)
        if not isinstance(ckpt, dict):
            return False, f"unexpected checkpoint type {type(ckpt)}"
        if "weight" not in ckpt or "config" not in ckpt:
            return False, f"missing weight/config keys: {list(ckpt.keys())[:8]}"
        ver = ckpt.get("version", "v1")
        sr = ckpt.get("sr", "?")
        info = ckpt.get("info", "")
        return True, f"version={ver} sr={sr} info={info}"
    except Exception as exc:
        return False, str(exc)


def fetch_and_verify(spec: Dict[str, Any], now_iso: str) -> Optional[Dict[str, Any]]:
    lang = spec["lang"]
    slug = spec["slug"]
    out_dir = MODELS_ROOT / lang / "indexed_pool" / slug
    out_dir.mkdir(parents=True, exist_ok=True)

    pth, idx = find_pth_and_index(out_dir)
    if pth is None or idx is None:
        for url in spec["urls"]:
            fname = urllib.parse.unquote(url.split("/")[-1])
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
                                    shutil.copyfileobj(src, dst)
                except Exception as exc:
                    print(f"[WARN] zip extract failed {dest}: {exc}", flush=True)
                    return None
        pth, idx = find_pth_and_index(out_dir)

    if pth is None:
        print(f"[ERR] no .pth found for {slug}", flush=True)
        return None
    if idx is None:
        print(f"[ERR] no .index found for {slug}", flush=True)
        return None

    ok, detail = verify_torch_load(pth)
    if not ok:
        print(f"[ERR] torch.load failed for {slug} ({pth.name}): {detail}", flush=True)
        return None

    return {
        "lang": lang,
        "slug": slug,
        "voice_types": spec["voice_types"],
        "actor_name": spec["actor_name"],
        "display_name": spec["display_name"],
        "source_repo": spec["source_repo"],
        "source_url": spec["urls"][0],
        "downloaded_at_utc": now_iso,
        "pth_path": str(pth),
        "index_path": str(idx),
        "model_name": pth.stem,
        "set_active": spec.get("set_active", True),
        "index_rate": spec.get("index_rate", 0.75),
        "torch_detail": detail,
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

    # Idempotent check by resolved pth_path
    for existing in vlist:
        if Path(existing["pth_path"]).resolve() == Path(entry_tpl["pth_path"]).resolve():
            existing["index_path"] = entry_tpl["index_path"]
            existing["index_rate"] = entry_tpl.get("index_rate", 0.75)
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
        "index_path": entry_tpl["index_path"],
        "f0_up_key": entry_tpl.get("f0_up_key", 0),
        "index_rate": entry_tpl.get("index_rate", 0.75),
    }
    vlist.append(entry)
    if set_active or vt not in active_map:
        active_map[vt] = entry
    return ver


def write_catalog(manifest: Dict[str, Any]) -> None:
    lines = [
        "# Skyrim AI Voice Mod — Versioned RVC Voice Model Catalog",
        "",
        "Generated automatically by `scripts/sync_indexed_rvc_replacements.py` (M46-1).",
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
                "label": "voice:indexed_pool_upgraded",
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

    print(
        f"[M46-1] Downloading & torch.load-verifying {len(INDEXED_REPLACEMENTS)} indexed RVC v2 packs...",
        flush=True,
    )
    ok_packs = 0
    failed: List[str] = []
    voice_types_upgraded: List[str] = []

    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        futs = {
            pool.submit(fetch_and_verify, spec, now_iso): spec for spec in INDEXED_REPLACEMENTS
        }
        for fut in concurrent.futures.as_completed(futs):
            spec = futs[fut]
            res = fut.result()
            if not res:
                failed.append(spec["slug"])
                continue
            ok_packs += 1
            for vt in res["voice_types"]:
                ver = register_version_entry(manifest, res["lang"], vt, res, res["set_active"])
                voice_types_upgraded.append(f"{res['lang']}/{vt}@{ver}")
                print(
                    f"  [OK] {res['lang']}/{vt}@{ver} <- {res['actor_name']} "
                    f"({res['torch_detail']}, idx={Path(res['index_path']).name})",
                    flush=True,
                )

    for k in ("en", "ru", "versions_en", "versions_ru"):
        manifest[k] = dict(sorted(manifest[k].items()))
    MANIFEST_JSON.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    write_catalog(manifest)

    en_indexed = sum(
        1 for e in manifest["en"].values() if e.get("index_path") and Path(e["index_path"]).exists()
    )
    ru_indexed = sum(
        1 for e in manifest["ru"].values() if e.get("index_path") and Path(e["index_path"]).exists()
    )
    summary = {
        "verified_packs": ok_packs,
        "total_packs": len(INDEXED_REPLACEMENTS),
        "failed": failed,
        "voice_types_upgraded": len(voice_types_upgraded),
        "en_active_total": len(manifest["en"]),
        "en_active_with_index": en_indexed,
        "ru_active_total": len(manifest["ru"]),
        "ru_active_with_index": ru_indexed,
        "total_versioned_entries": sum(len(v) for v in manifest["versions_en"].values())
        + sum(len(v) for v in manifest["versions_ru"].values()),
    }
    print("\n[M46-1 SUMMARY]", json.dumps(summary, ensure_ascii=False), flush=True)
    emit_callback(summary)
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
