#!/usr/bin/env python3
"""
Reproducible TES4/SSE ESL-flagged light plugin generator for SkyrimAIVoiceMod.esp (M24-5, #460).

Generates plugin/assets/SkyrimAIVoiceMod.esp with:
- TES4 header (version 1.70, Form Version 44, ESL flag 0x0200, master Skyrim.esm)
- 16 reusable QUST slots (SkyrimAI_QuestSlot_00 .. SkyrimAI_QuestSlot_15, local FormIDs 0x800..0x80F)
- 7 pre-defined stages per slot (10, 20, 30, 40, 50, 100 [complete], 200 [fail])
- 5 QOBJ objectives per slot (10, 20, 30, 40, 50) linked to RefAlias 0 ("TargetAlias")
"""

import os
import struct
import sys


def subrecord(tag: bytes, data: bytes) -> bytes:
    assert len(tag) == 4
    return tag + struct.pack("<H", len(data)) + data


def zstr(s: str) -> bytes:
    return s.encode("utf-8") + b"\x00"


def record(tag: bytes, flags: int, form_id: int, subrecords: bytes, form_version: int = 44) -> bytes:
    assert len(tag) == 4
    return (
        tag
        + struct.pack("<IIIIHH", len(subrecords), flags, form_id, 0, form_version, 0)
        + subrecords
    )


def build_quest_record(slot_idx: int) -> bytes:
    # High byte must equal masterCount (0x01 for 1 master: Skyrim.esm)
    form_id = 0x01000800 + slot_idx
    edid = f"SkyrimAI_QuestSlot_{slot_idx:02d}"
    full = f"Skyrim AI Quest {slot_idx + 1:02d}"

    parts = []
    parts.append(subrecord(b"EDID", zstr(edid)))
    parts.append(subrecord(b"FULL", zstr(full)))
    # DNAM: flags=0x0008 (AllowRepeatedStages), priority=60, type=7 (SideQuest), unknown=0, event=0
    parts.append(subrecord(b"DNAM", struct.pack("<HBBII", 0x0008, 60, 7, 0, 0)))
    # ANAM: nextAliasID = 1
    parts.append(subrecord(b"ANAM", struct.pack("<I", 1)))

    # 7 stages: 10..50 active, 100 complete (0x02), 200 fail (0x04)
    stages = [
        (10, 0x00, "Quest started."),
        (20, 0x00, "Stage 2 active."),
        (30, 0x00, "Stage 3 active."),
        (40, 0x00, "Stage 4 active."),
        (50, 0x00, "Stage 5 active."),
        (100, 0x02, "Quest completed."),
        (200, 0x04, "Quest failed."),
    ]
    for stage_num, qsdt_flag, log_text in stages:
        parts.append(subrecord(b"INDX", struct.pack("<HBB", stage_num, 0, 0)))
        parts.append(subrecord(b"QSDT", struct.pack("<B", qsdt_flag)))
        parts.append(subrecord(b"CNAM", zstr(log_text)))

    # 5 objectives: 10..50 linked to Alias 0
    for obj_idx in (10, 20, 30, 40, 50):
        parts.append(subrecord(b"QOBJ", struct.pack("<H", obj_idx)))
        parts.append(subrecord(b"FNAM", struct.pack("<I", 0)))
        parts.append(subrecord(b"NNAM", zstr(f"Objective {obj_idx}")))
        parts.append(subrecord(b"QSTA", struct.pack("<iI", 0, 0)))

    # Reference Alias 0 ("TargetAlias"), optional + allow reuse
    parts.append(subrecord(b"ALST", struct.pack("<I", 0)))
    parts.append(subrecord(b"ALID", zstr("TargetAlias")))
    parts.append(subrecord(b"FNAM", struct.pack("<I", 0x00000042)))
    parts.append(subrecord(b"ALED", b""))

    return record(b"QUST", 0x00000000, form_id, b"".join(parts), form_version=44)


def generate_esp(output_path: str) -> None:
    quest_records = [build_quest_record(i) for i in range(16)]
    qust_payload = b"".join(quest_records)
    # Top-level GRUP for QUST (24-byte header + payload)
    grup_qust = (
        b"GRUP"
        + struct.pack("<I4sIIII", 24 + len(qust_payload), b"QUST", 0, 0, 0, 0)
        + qust_payload
    )

    # TES4 Header (ESL light plugin flag = 0x0200)
    hedr = subrecord(b"HEDR", struct.pack("<fII", 1.70, 1 + len(quest_records), 0x00000810))
    cnam = subrecord(b"CNAM", zstr("SkyrimAIVoiceMod"))
    snam = subrecord(
        b"SNAM",
        zstr("Reusable 16-slot native Skyrim quest journal pool for Skyrim AI Voice Mod"),
    )
    mast = subrecord(b"MAST", zstr("Skyrim.esm"))
    data = subrecord(b"DATA", struct.pack("<Q", 0))
    tes4 = record(b"TES4", 0x00000200, 0, hedr + cnam + snam + mast + data, form_version=44)

    os.makedirs(os.path.dirname(os.path.abspath(output_path)), exist_ok=True)
    with open(output_path, "wb") as f:
        f.write(tes4 + grup_qust)

    print(
        f"Generated {output_path} ({len(tes4) + len(grup_qust)} bytes, ESL=0x0200, 16 QUST slots 0x800..0x80F)"
    )


if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join("plugin", "assets", "SkyrimAIVoiceMod.esp")
    generate_esp(out)
