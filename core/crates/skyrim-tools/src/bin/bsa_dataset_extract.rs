//! Pure-Rust Batch Skyrim SE BSA Studio Dataset Extractor CLI (`M47-1`, journal#842, #829, #811).
//!
//! Extracts clean 48kHz mono `.wav` RVC v2 training datasets directly from
//! `Skyrim - Voices_ru0.bsa` and `Skyrim - Voices_en0.bsa` into `data/training_datasets/<lang>/<vt>/`,
//! writes `data/training_datasets/gap_manifest.json`, and emits planned callback
//! `voice:bsa_gap_datasets_extracted` when `MULTITOOL_CALLBACK_URL` is set.

use skyrim_tools::bsa_extractor::{
    TrainingDatasetReport, extract_all_skyrim_voice_references,
    extract_training_dataset_for_voice_type, find_ffmpeg_binary,
};
use serde_json::json;
use std::path::{Path, PathBuf};

/// Default 23 confirmed gap voices from `journal#829` (15 RU + 8 EN) lacking public `.pth` + `.index`.
const DEFAULT_GAP_VOICES: &[(&str, &str, &str)] = &[
    // RU Core Generic (6 — highest NPC coverage impact)
    ("ru", "malenord", "Денис Шведов (Ralof / Balgruuf / Alvor / Vilkas)"),
    ("ru", "femaleeventoned", "Мария Овчинникова (Lydia / Arcadia)"),
    ("ru", "femalecommander", "Рамиля Искандер (Aela / Rikke / Adrianne)"),
    ("ru", "malecommander", "Александр Баринов (MaleCommander)"),
    ("ru", "femaledarkelf", "Елена Кищик (Irileth / FemaleDarkElf)"),
    ("ru", "dlc2maledarkelfcommoner", "Сергей Чихачёв (Solstheim Dunmer)"),
    // RU Quest Actors (9)
    ("ru", "maleuniquetullius", "Вячеслав Баранов (General Tullius)"),
    ("ru", "cruniquepaarthurnax", "Иван Жарков (Paarthurnax)"),
    ("ru", "cruniquealduin", "Михаил Белякович (Alduin)"),
    ("ru", "dlc1seranavoice", "Вероника Саркисова (Serana)"),
    ("ru", "dlc2maleuniqueneloth", "Леонид Белозорович (Master Neloth)"),
    ("ru", "maleuniquegalmar", "Денис Беспалый (Galmar Stone-Fist)"),
    ("ru", "femaleuniquedelphine", "Людмила Шувалова (Delphine)"),
    ("ru", "maleuniqueseptimus", "Александр Груздев (Septimus Signus)"),
    ("ru", "maleuniquehadvar", "Юрий Деркач (Hadvar / Hermaeus Mora)"),
    // EN Quest Actors (6)
    ("en", "maleuniqueulfric", "Vladimir Kulich (Ulfric Stormcloak)"),
    ("en", "maleuniqueesbern", "Max von Sydow (Esbern)"),
    ("en", "femaleuniquedelphine", "Joan Allen (Delphine)"),
    ("en", "maleuniquesheogorath", "Wes Johnson (Sheogorath)"),
    ("en", "maleuniquecicero", "Andy Morris (Cicero)"),
    ("en", "femaleuniquekarliah", "Moira Quirk (Karliah)"),
    // EN Core Generic (2)
    ("en", "femaleeventoned", "Colleen Delany (Lydia / Camilla)"),
    ("en", "femalecommander", "Claudia Christian (Aela / Rikke / Adrianne)"),
];

fn default_skyrim_data_dir() -> PathBuf {
    for cand in [
        r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data",
        r"D:\SteamLibrary\steamapps\common\Skyrim Special Edition\Data",
        r"E:\SteamLibrary\steamapps\common\Skyrim Special Edition\Data",
    ] {
        let p = PathBuf::from(cand);
        if p.exists() {
            return p;
        }
    }
    PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data")
}

fn find_project_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("data").exists() && cwd.join("core").exists() {
        return cwd;
    }
    if let Some(parent) = cwd.parent()
        && parent.join("data").exists()
        && parent.join("core").exists()
    {
        return parent.to_path_buf();
    }
    cwd
}

fn existing_dataset_secs(out_root: &Path, lang: &str, vt: &str) -> Option<(usize, f32)> {
    let manifest_p = out_root.join(lang).join(vt).join("dataset_manifest.json");
    let raw = std::fs::read_to_string(manifest_p).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let clips = val.get("clip_count")?.as_u64()? as usize;
    let secs = val.get("total_audio_secs")?.as_f64()? as f32;
    if clips > 0 && secs >= 60.0 {
        Some((clips, secs))
    } else {
        None
    }
}

async fn emit_callback(label: &str, payload: serde_json::Value) {
    let Ok(cb_url) = std::env::var("MULTITOOL_CALLBACK_URL") else {
        return;
    };
    let cb_url = cb_url.trim();
    if cb_url.is_empty() {
        return;
    }
    let client = reqwest::Client::new();
    let _ = client
        .post(cb_url)
        .json(&json!({
            "uuid": uuid::Uuid::new_v4().to_string(),
            "type": "notification",
            "label": label,
            "text": payload.to_string(),
        }))
        .send()
        .await;
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let root = find_project_root();
    let mut skyrim_data = default_skyrim_data_dir();
    let mut out_root = root.join("data").join("training_datasets");
    let mut target_secs: f32 = 360.0;
    let mut force = false;
    let mut callback_label = String::from("voice:bsa_gap_datasets_extracted");
    let mut custom_voices: Vec<(String, String, String)> = Vec::new();
    let mut extract_all_refs_dir: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--skyrim-data" if i + 1 < args.len() => {
                skyrim_data = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--out-dir" if i + 1 < args.len() => {
                out_root = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--extract-all-refs" if i + 1 < args.len() => {
                extract_all_refs_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--target-secs" if i + 1 < args.len() => {
                target_secs = args[i + 1].parse().unwrap_or(360.0);
                i += 2;
            }
            "--voices" if i + 1 < args.len() => {
                for spec in args[i + 1].split(',') {
                    let s = spec.trim();
                    if let Some((lang, vt)) = s.split_once(':') {
                        custom_voices.push((
                            lang.trim().to_ascii_lowercase(),
                            vt.trim().to_ascii_lowercase(),
                            vt.trim().to_string(),
                        ));
                    }
                }
                i += 2;
            }
            "--force" => {
                force = true;
                i += 1;
            }
            "--callback-label" if i + 1 < args.len() => {
                callback_label = args[i + 1].clone();
                i += 2;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: bsa-dataset-extract [--skyrim-data DIR] [--out-dir DIR] [--target-secs 360] [--voices ru:malenord,en:maleuniqueulfric] [--force]"
                );
                return Ok(());
            }
            _ => {
                i += 1;
            }
        }
    }

    let targets: Vec<(String, String, String)> = if custom_voices.is_empty() {
        DEFAULT_GAP_VOICES
            .iter()
            .map(|(l, vt, label)| (l.to_string(), vt.to_string(), label.to_string()))
            .collect()
    } else {
        custom_voices
    };

    let ffmpeg = find_ffmpeg_binary(Some(&root));
    if let Some(refs_dir) = extract_all_refs_dir {
        println!(
            "Extracting all bilingual EN+RU BSA references from {} -> {} (ffmpeg={:?})",
            skyrim_data.display(),
            refs_dir.display(),
            ffmpeg
        );
        let rep = extract_all_skyrim_voice_references(
            &skyrim_data,
            &refs_dir,
            ffmpeg.as_deref(),
            None,
        )
        .await?;
        println!(
            "ALL_REFS_EXTRACTED en={} ru={} total={} manifest={}",
            rep.en_count,
            rep.ru_count,
            rep.total_voices,
            rep.manifest_path
        );
        return Ok(());
    }
    println!(
        "[M47-1] BSA Batch Extractor | data={} | out={} | target_secs={:.0} | ffmpeg={:?} | voices={}",
        skyrim_data.display(),
        out_root.display(),
        target_secs,
        ffmpeg,
        targets.len()
    );

    let mut extracted_entries: Vec<serde_json::Value> = Vec::new();
    let mut missing_voices: Vec<String> = Vec::new();
    let mut total_clips: usize = 0;
    let mut total_secs: f32 = 0.0;
    let mut ru_ok: usize = 0;
    let mut en_ok: usize = 0;

    for (lang, vt, actor_label) in &targets {
        if !force
            && let Some((clips, secs)) = existing_dataset_secs(&out_root, lang, vt)
        {
            println!(
                "  [SKIP-CACHED] {lang}/{vt} ({actor_label}): {clips} clips, {:.1}s",
                secs
            );
            total_clips += clips;
            total_secs += secs;
            if lang == "ru" {
                ru_ok += 1;
            } else {
                en_ok += 1;
            }
            extracted_entries.push(json!({
                "lang": lang,
                "voice_type": vt,
                "actor_label": actor_label,
                "clip_count": clips,
                "total_audio_secs": (secs * 100.0).round() / 100.0,
                "dataset_dir": out_root.join(lang).join(vt).to_string_lossy(),
                "cached": true,
            }));
            continue;
        }

        let bsa_name = if lang == "ru" {
            "Skyrim - Voices_ru0.bsa"
        } else {
            "Skyrim - Voices_en0.bsa"
        };
        let bsa_path = skyrim_data.join(bsa_name);
        if !bsa_path.exists() {
            eprintln!("  [WARN] BSA not found: {}", bsa_path.display());
            missing_voices.push(format!("{lang}/{vt} (BSA missing)"));
            continue;
        }

        // Try exact VoiceType first; for dragons, fallback to alternate Skyrim SE BSA folder name.
        let mut candidates = vec![vt.as_str()];
        if vt == "cruniquepaarthurnax" {
            candidates.push("crdragonpaarthurnaxvoice");
        } else if vt == "cruniquealduin" {
            candidates.push("crdragonalduinvoice");
            candidates.push("crdragonvoice");
        }

        let mut report_opt: Option<TrainingDatasetReport> = None;
        for cand_vt in candidates {
            match extract_training_dataset_for_voice_type(
                &bsa_path,
                cand_vt,
                lang,
                &out_root,
                target_secs,
                ffmpeg.as_deref(),
                None,
            )
            .await
            {
                Ok(rep) if rep.clip_count > 0 => {
                    // If alias matched, also copy/symlink or report canonical folder
                    if cand_vt != vt.as_str() {
                        let dst_dir = out_root.join(lang).join(vt);
                        let src_dir = PathBuf::from(&rep.dataset_dir);
                        if dst_dir != src_dir {
                            let _ = std::fs::create_dir_all(&dst_dir);
                            if let Ok(rd) = std::fs::read_dir(&src_dir) {
                                for entry in rd.flatten() {
                                    let _ = std::fs::copy(
                                        entry.path(),
                                        dst_dir.join(entry.file_name()),
                                    );
                                }
                            }
                        }
                    }
                    report_opt = Some(rep);
                    break;
                }
                Ok(_) => continue,
                Err(err) => {
                    eprintln!("  [WARN] {lang}/{cand_vt} failed: {err}");
                }
            }
        }

        if let Some(rep) = report_opt {
            println!(
                "  [OK] {lang}/{vt} ({actor_label}): {} clips, {:.1}s (ffmpeg={})",
                rep.clip_count, rep.total_audio_secs, rep.ffmpeg_used
            );
            total_clips += rep.clip_count;
            total_secs += rep.total_audio_secs;
            if lang == "ru" {
                ru_ok += 1;
            } else {
                en_ok += 1;
            }
            extracted_entries.push(json!({
                "lang": lang,
                "voice_type": vt,
                "actor_label": actor_label,
                "clip_count": rep.clip_count,
                "total_audio_secs": rep.total_audio_secs,
                "dataset_dir": out_root.join(lang).join(vt).to_string_lossy(),
                "ffmpeg_used": rep.ffmpeg_used,
                "cached": false,
            }));
        } else {
            println!("  [MISS] {lang}/{vt} ({actor_label}): 0 clips found in {bsa_name}");
            missing_voices.push(format!("{lang}/{vt}"));
        }
    }

    let summary = json!({
        "ru_voices_extracted": ru_ok,
        "en_voices_extracted": en_ok,
        "total_voices_extracted": ru_ok + en_ok,
        "requested_voices": targets.len(),
        "total_clips": total_clips,
        "total_audio_mins": ((total_secs / 60.0) * 100.0).round() / 100.0,
        "missing": missing_voices,
        "ffmpeg_used": ffmpeg.is_some(),
        "datasets": extracted_entries,
    });

    std::fs::create_dir_all(&out_root)?;
    let gap_manifest = out_root.join("gap_manifest.json");
    std::fs::write(&gap_manifest, serde_json::to_string_pretty(&summary)?)?;
    println!(
        "\n[M47-1 SUMMARY] ru={ru_ok} en={en_ok} total={}/{} clips={total_clips} mins={:.2} missing={:?}",
        ru_ok + en_ok,
        targets.len(),
        total_secs / 60.0,
        missing_voices
    );

    emit_callback(&callback_label, summary).await;
    Ok(())
}
