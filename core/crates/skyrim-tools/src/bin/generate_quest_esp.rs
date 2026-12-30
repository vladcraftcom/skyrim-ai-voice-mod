//! Reproducible TES4/SSE ESL-flagged light plugin generator for `SkyrimAIVoiceMod.esp` (M24-5, #460).
//!
//! Generates a valid Skyrim SE Form Version 44 light plugin (`flags = 0x0200`) containing 16
//! reusable `QUST` slots (`SkyrimAI_QuestSlot_00`..`SkyrimAI_QuestSlot_15`, local FormIDs
//! `0x00000800..0x0000080F`), each with 7 stages (`10, 20, 30, 40, 50, 100, 200`),
//! 5 `QOBJ` objectives (`10..50`), and `RefAlias 0` ("TargetAlias").

use std::fs;
use std::path::PathBuf;

fn subrecord(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + data.len());
    out.extend_from_slice(tag);
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn zstr(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

fn record(tag: &[u8; 4], flags: u32, form_id: u32, subrecords: &[u8], form_version: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + subrecords.len());
    out.extend_from_slice(tag);
    out.extend_from_slice(&(subrecords.len() as u32).to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&form_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // timestamp / vc
    out.extend_from_slice(&form_version.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // internal version
    out.extend_from_slice(subrecords);
    out
}

fn build_quest_record(slot_idx: u32) -> Vec<u8> {
    // High byte MUST equal masterCount (0x01 for 1 master: Skyrim.esm) so Skyrim SE
    // registers these as new forms in SkyrimAIVoiceMod.esp rather than overrides of Skyrim.esm (journal#487).
    let form_id = 0x0100_0800 + slot_idx;
    let edid = format!("SkyrimAI_QuestSlot_{slot_idx:02}");
    let full = format!("Skyrim AI Quest {:02}", slot_idx + 1);

    let mut sub = Vec::new();
    sub.extend_from_slice(&subrecord(b"EDID", &zstr(&edid)));
    sub.extend_from_slice(&subrecord(b"FULL", &zstr(&full)));

    // DNAM (12 bytes): flags=0x0008 (AllowRepeatedStages), priority=60, type=7 (SideQuest), unk=0, event=0
    let mut dnam = Vec::with_capacity(12);
    dnam.extend_from_slice(&0x0008u16.to_le_bytes());
    dnam.push(60u8);
    dnam.push(7u8);
    dnam.extend_from_slice(&0u32.to_le_bytes());
    dnam.extend_from_slice(&0u32.to_le_bytes());
    sub.extend_from_slice(&subrecord(b"DNAM", &dnam));

    // ANAM: nextAliasID = 1
    sub.extend_from_slice(&subrecord(b"ANAM", &1u32.to_le_bytes()));

    // 7 stages: 10..50 active, 100 complete (0x02), 200 fail (0x04)
    let stages: &[(u16, u8, &str)] = &[
        (10, 0x00, "Quest started."),
        (20, 0x00, "Stage 2 active."),
        (30, 0x00, "Stage 3 active."),
        (40, 0x00, "Stage 4 active."),
        (50, 0x00, "Stage 5 active."),
        (100, 0x02, "Quest completed."),
        (200, 0x04, "Quest failed."),
    ];
    for &(stage_num, qsdt_flag, log_text) in stages {
        let mut indx = Vec::with_capacity(4);
        indx.extend_from_slice(&stage_num.to_le_bytes());
        indx.push(0u8);
        indx.push(0u8);
        sub.extend_from_slice(&subrecord(b"INDX", &indx));
        sub.extend_from_slice(&subrecord(b"QSDT", &[qsdt_flag]));
        sub.extend_from_slice(&subrecord(b"CNAM", &zstr(log_text)));
    }

    // 5 objectives: 10..50 linked to Alias 0
    for obj_idx in [10u16, 20, 30, 40, 50] {
        sub.extend_from_slice(&subrecord(b"QOBJ", &obj_idx.to_le_bytes()));
        sub.extend_from_slice(&subrecord(b"FNAM", &0u32.to_le_bytes()));
        sub.extend_from_slice(&subrecord(b"NNAM", &zstr(&format!("Objective {obj_idx}"))));
        let mut qsta = Vec::with_capacity(8);
        qsta.extend_from_slice(&0i32.to_le_bytes()); // aliasID = 0
        qsta.extend_from_slice(&0u32.to_le_bytes()); // flags = 0
        sub.extend_from_slice(&subrecord(b"QSTA", &qsta));
    }

    // Reference Alias 0 ("TargetAlias"), optional (0x02) + allow reuse (0x40) = 0x42
    sub.extend_from_slice(&subrecord(b"ALST", &0u32.to_le_bytes()));
    sub.extend_from_slice(&subrecord(b"ALID", &zstr("TargetAlias")));
    sub.extend_from_slice(&subrecord(b"FNAM", &0x0000_0042u32.to_le_bytes()));
    sub.extend_from_slice(&subrecord(b"ALED", &[]));

    record(b"QUST", 0, form_id, &sub, 44)
}

pub fn build_skyrim_ai_quest_esp_bytes() -> Vec<u8> {
    let mut qust_payload = Vec::new();
    for slot in 0..16u32 {
        qust_payload.extend_from_slice(&build_quest_record(slot));
    }

    // Top-level GRUP for QUST (24-byte header + payload)
    let mut grup = Vec::with_capacity(24 + qust_payload.len());
    grup.extend_from_slice(b"GRUP");
    grup.extend_from_slice(&((24 + qust_payload.len()) as u32).to_le_bytes());
    grup.extend_from_slice(b"QUST");
    grup.extend_from_slice(&0u32.to_le_bytes()); // groupType = Top
    grup.extend_from_slice(&0u32.to_le_bytes()); // stamp
    grup.extend_from_slice(&0u32.to_le_bytes()); // unknown
    grup.extend_from_slice(&qust_payload);

    // TES4 Header (ESL light plugin flag = 0x0200, SSE Form Version 44, Skyrim.esm master)
    let mut hedr = Vec::with_capacity(12);
    hedr.extend_from_slice(&1.70f32.to_le_bytes());
    hedr.extend_from_slice(&17u32.to_le_bytes()); // 1 GRUP + 16 QUST records
    hedr.extend_from_slice(&0x0000_0810u32.to_le_bytes());

    let mut tes4_sub = Vec::new();
    tes4_sub.extend_from_slice(&subrecord(b"HEDR", &hedr));
    tes4_sub.extend_from_slice(&subrecord(b"CNAM", &zstr("SkyrimAIVoiceMod")));
    tes4_sub.extend_from_slice(&subrecord(
        b"SNAM",
        &zstr("Reusable 16-slot native Skyrim quest journal pool for Skyrim AI Voice Mod"),
    ));
    tes4_sub.extend_from_slice(&subrecord(b"MAST", &zstr("Skyrim.esm")));
    tes4_sub.extend_from_slice(&subrecord(b"DATA", &0u64.to_le_bytes()));

    let mut out = record(b"TES4", 0x0000_0200, 0, &tes4_sub, 44);
    out.extend_from_slice(&grup);
    out
}

/// Structural binary validator for the generated TES4/ESL `.esp` plugin (M24-5).
pub fn validate_quest_esp_bytes(bytes: &[u8]) -> Result<usize, String> {
    if bytes.len() < 48 {
        return Err("ESP too small".into());
    }
    if &bytes[0..4] != b"TES4" {
        return Err("missing TES4 magic".into());
    }
    let tes4_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let tes4_flags = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let tes4_ver = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
    if (tes4_flags & 0x0200) == 0 {
        return Err(format!("missing ESL flag 0x0200 (got 0x{tes4_flags:08X})"));
    }
    if tes4_ver != 44 {
        return Err(format!("expected SSE form version 44, got {tes4_ver}"));
    }

    let grup_off = 24 + tes4_size;
    if bytes.len() < grup_off + 24 || &bytes[grup_off..grup_off + 4] != b"GRUP" {
        return Err("missing QUST GRUP".into());
    }
    let grup_size = u32::from_le_bytes(bytes[grup_off + 4..grup_off + 8].try_into().unwrap()) as usize;
    if &bytes[grup_off + 8..grup_off + 12] != b"QUST" {
        return Err("GRUP label is not QUST".into());
    }
    if grup_off + grup_size != bytes.len() {
        return Err(format!(
            "GRUP size mismatch: {} != {}",
            grup_off + grup_size,
            bytes.len()
        ));
    }

    let mut cursor = grup_off + 24;
    let mut qust_count = 0usize;
    while cursor < bytes.len() {
        if cursor + 24 > bytes.len() || &bytes[cursor..cursor + 4] != b"QUST" {
            return Err(format!("expected QUST record at offset {cursor}"));
        }
        let rec_size = u32::from_le_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
        let form_id = u32::from_le_bytes(bytes[cursor + 12..cursor + 16].try_into().unwrap());
        let expected_fid = 0x0100_0800 + qust_count as u32;
        if form_id != expected_fid {
            return Err(format!("expected FormID 0x{expected_fid:08X}, got 0x{form_id:08X}"));
        }
        let rec_end = cursor + 24 + rec_size;
        if rec_end > bytes.len() {
            return Err("QUST record exceeds file bounds".into());
        }
        // Scan subrecords to confirm EDID, INDX (7), QOBJ (5), ALST (1), ALED (1).
        let mut sub_cur = cursor + 24;
        let (mut indx_n, mut qobj_n, mut alst_n, mut aled_n) = (0, 0, 0, 0);
        while sub_cur + 6 <= rec_end {
            let tag = &bytes[sub_cur..sub_cur + 4];
            let sz = u16::from_le_bytes(bytes[sub_cur + 4..sub_cur + 6].try_into().unwrap()) as usize;
            match tag {
                b"INDX" => indx_n += 1,
                b"QOBJ" => qobj_n += 1,
                b"ALST" => alst_n += 1,
                b"ALED" => aled_n += 1,
                _ => {}
            }
            sub_cur += 6 + sz;
        }
        if indx_n != 7 || qobj_n != 5 || alst_n != 1 || aled_n != 1 {
            return Err(format!(
                "slot {qust_count} subrecord count mismatch: INDX={indx_n} QOBJ={qobj_n} ALST={alst_n} ALED={aled_n}"
            ));
        }
        qust_count += 1;
        cursor = rec_end;
    }

    if qust_count != 16 {
        return Err(format!("expected 16 QUST records, got {qust_count}"));
    }
    Ok(qust_count)
}

fn main() {
    let out_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("plugin/assets/SkyrimAIVoiceMod.esp"));
    let bytes = build_skyrim_ai_quest_esp_bytes();
    let count = validate_quest_esp_bytes(&bytes).expect("generated ESP failed self-validation");
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&out_path, &bytes).expect("write ESP");
    println!(
        "Generated & validated {} ({} bytes, ESL=0x0200, {} QUST slots 0x800..0x80F)",
        out_path.display(),
        bytes.len(),
        count
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m24_5_generated_esl_esp_binary_structure_is_valid() {
        let bytes = build_skyrim_ai_quest_esp_bytes();
        let count = validate_quest_esp_bytes(&bytes).expect("valid TES4/ESL 16-slot QUST ESP");
        assert_eq!(count, 16);
    }
}
