//! Pure-Rust Skyrim SE BSA (v105) + `.fuz` Bilingual Voice Reference Extractor (`M41-2`, journal#570, #758).
//!
//! Scans `Skyrim - Voices_en0.bsa` and `Skyrim - Voices_ru0.bsa` (plus custom override folders
//! `data/voice_references/en/` and `data/voice_references/ru/`) to extract one clean 6–14 second
//! reference audio clip per Skyrim `VoiceType` (~60 EN + ~60 RU = 120+ voice references),
//! writing `data/voice_references/manifest.json` for zero-shot voice cloning behind `TTSPort`.

use domain::{DebugCallbackPort, DomainError, DomainResult};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Parsed entry for a single Skyrim `VoiceType` reference clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceReferenceEntry {
    pub voice_type: String,
    pub lang: String,
    pub path: String,
    pub source_file: String,
    pub audio_bytes: usize,
    pub format: String,
}

/// Bilingual manifest (`data/voice_references/manifest.json`) mapping lowercase `VoiceType`
/// (e.g. `"malenord"`, `"maleguard"`, `"femalecommander"`) to extracted EN and RU reference clips.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VoiceReferenceManifest {
    pub en: BTreeMap<String, VoiceReferenceEntry>,
    pub ru: BTreeMap<String, VoiceReferenceEntry>,
}

impl VoiceReferenceManifest {
    pub fn load(path: &Path) -> DomainResult<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| DomainError::TtsError(format!("read manifest {}: {e}", path.display())))?;
        serde_json::from_str(&raw)
            .map_err(|e| DomainError::TtsError(format!("parse manifest {}: {e}", path.display())))
    }

    pub fn save(&self, path: &Path) -> DomainResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                DomainError::TtsError(format!("create manifest dir {}: {e}", parent.display()))
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| DomainError::TtsError(format!("serialize manifest: {e}")))?;
        std::fs::write(path, json)
            .map_err(|e| DomainError::TtsError(format!("write manifest {}: {e}", path.display())))
    }

    pub fn total_voices(&self) -> usize {
        self.en.len() + self.ru.len()
    }

    /// Resolves the best reference clip for `(voice_type, lang)` (e.g. `"ru"` or `"en"`):
    /// 1. Exact `(voice_type, lang)` match (preferring `.wav`/`.mp3` over `.xwm`).
    /// 2. Cross-lingual fallback (e.g. EN original Skyrim voice ref when RU BSA is absent —
    ///    XTTS-v2 synthesizes fluent Russian in the original actor's timbre!).
    /// 3. Archetype gender fallback (`malenord` / `femalenord` / `maleguard` / `femalecommander`).
    pub fn resolve<'a>(&'a self, voice_type: &str, lang: &str, is_female: bool) -> Option<&'a VoiceReferenceEntry> {
        let key = voice_type.trim().to_ascii_lowercase();
        let want_ru = lang.trim().to_ascii_lowercase().starts_with("ru");
        let (primary, secondary) = if want_ru {
            (&self.ru, &self.en)
        } else {
            (&self.en, &self.ru)
        };

        if !key.is_empty() {
            if let Some(e) = primary.get(&key) {
                return Some(e);
            }
            if let Some(e) = secondary.get(&key) {
                return Some(e);
            }
        }

        let fallbacks: &[&str] = if is_female {
            &["femalenord", "femaleeventoned", "femalecommander", "femaleyoungeager"]
        } else {
            &["malenord", "maleguard", "maleeventoned", "malebrute"]
        };
        for fb in fallbacks {
            if let Some(e) = primary.get(*fb) {
                return Some(e);
            }
            if let Some(e) = secondary.get(*fb) {
                return Some(e);
            }
        }
        primary.values().next().or_else(|| secondary.values().next())
    }
}

/// Summary of an extraction run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionReport {
    pub en_count: usize,
    pub ru_count: usize,
    pub total_voices: usize,
    pub manifest_path: String,
    pub ffmpeg_used: bool,
}

/// Strips the Bethesda `.fuz` v1 container (`"FUZE"` + `version: u32` + `lip_size: u32` + `.lip`)
/// and returns the raw `.xwm` (xWMA) audio slice.
pub fn strip_fuz_to_xwm(data: &[u8]) -> DomainResult<&[u8]> {
    if data.len() < 12 || &data[0..4] != b"FUZE" {
        return Err(DomainError::TtsError("not a valid FUZE container".into()));
    }
    let lip_size = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let audio_offset = 12usize.saturating_add(lip_size);
    if audio_offset >= data.len() {
        return Err(DomainError::TtsError("FUZE container has empty audio payload".into()));
    }
    Ok(&data[audio_offset..])
}

#[derive(Debug, Clone)]
pub struct BsaHeader {
    pub version: u32,
    pub archive_flags: u32,
    pub folder_count: u32,
    pub file_count: u32,
    pub total_folder_name_len: u32,
    pub total_file_name_len: u32,
}

impl BsaHeader {
    pub fn parse(buf: &[u8; 36]) -> DomainResult<Self> {
        if &buf[0..4] != b"BSA\0" {
            return Err(DomainError::TtsError("invalid BSA magic".into()));
        }
        let version = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        if version != 104 && version != 105 {
            return Err(DomainError::TtsError(format!("unsupported BSA version {version}")));
        }
        Ok(Self {
            version,
            archive_flags: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
            folder_count: u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
            file_count: u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
            total_folder_name_len: u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]),
            total_file_name_len: u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]),
        })
    }

    pub fn is_compressed(&self) -> bool {
        (self.archive_flags & 0x04) != 0
    }

    pub fn has_embedded_names(&self) -> bool {
        (self.archive_flags & 0x100) != 0
    }
}

#[derive(Debug, Clone)]
struct BsaFileLoc {
    voice_type: String,
    file_name: String,
    offset: u64,
    size: u32,
}

fn read_u32_le(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// Extracts the `VoiceType` folder name from a BSA folder path like
/// `sound\voice\skyrim.esm\malenord` -> `Some("malenord")`.
pub fn parse_voice_type_from_folder(folder: &str) -> Option<String> {
    let vt = parse_voice_type_from_folder_any(folder)?;
    if !vt.starts_with("cr") {
        Some(vt)
    } else {
        None
    }
}

/// Like [`parse_voice_type_from_folder`], but also includes unique creature/dragon folders
/// (e.g. `crdragonpaarthurnaxvoice`, `cruniquealduin`) for RVC v2 training dataset extraction.
pub fn parse_voice_type_from_folder_any(folder: &str) -> Option<String> {
    let norm = folder.replace('/', "\\").to_ascii_lowercase();
    let trimmed = norm.trim_matches('\\');
    let parts: Vec<&str> = trimmed.split('\\').collect();
    if parts.len() >= 4 && parts[0] == "sound" && parts[1] == "voice" {
        let vt = parts[3].trim();
        if !vt.is_empty() && vt != "shared" {
            return Some(vt.to_string());
        }
    }
    None
}

/// Finds `ffmpeg` binary (either bundled under `tools/ffmpeg/ffmpeg.exe` or on system `PATH`).
pub fn find_ffmpeg_binary(project_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = project_root {
        let bundled = root.join("tools").join("ffmpeg").join("ffmpeg.exe");
        if bundled.exists() {
            return Some(bundled);
        }
    }
    if Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Some(PathBuf::from("ffmpeg"));
    }
    None
}

/// Extracts one optimal 6–14s reference clip per `VoiceType` from an uncompressed Skyrim SE BSA v105 archive.
pub fn extract_voices_from_bsa(
    bsa_path: &Path,
    lang: &str,
    out_dir: &Path,
    ffmpeg_bin: Option<&Path>,
) -> DomainResult<BTreeMap<String, VoiceReferenceEntry>> {
    let mut f = File::open(bsa_path)
        .map_err(|e| DomainError::TtsError(format!("open BSA {}: {e}", bsa_path.display())))?;
    let mut hdr_bytes = [0u8; 36];
    f.read_exact(&mut hdr_bytes)
        .map_err(|e| DomainError::TtsError(format!("read BSA header: {e}")))?;
    let hdr = BsaHeader::parse(&hdr_bytes)?;
    if hdr.is_compressed() {
        return Err(DomainError::TtsError(format!(
            "BSA {} has archive-level compression enabled; uncompressed Voices BSA expected",
            bsa_path.display()
        )));
    }

    // 1. Read folder records (24 bytes each in SSE v105, 16 bytes in v104).
    let mut folder_counts = Vec::with_capacity(hdr.folder_count as usize);
    for _ in 0..hdr.folder_count {
        let _hash = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        let count = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        if hdr.version == 105 {
            let _pad = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let _offset = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        } else {
            let _offset = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        }
        folder_counts.push(count);
    }

    // 2. Read folder names + file records.
    let mut raw_records: Vec<(Option<String>, u32, u32)> = Vec::with_capacity(hdr.file_count as usize);
    for count in folder_counts {
        let mut len_buf = [0u8; 1];
        f.read_exact(&mut len_buf)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        let name_len = len_buf[0] as usize;
        let mut name_bytes = vec![0u8; name_len];
        f.read_exact(&mut name_bytes)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        if name_bytes.last() == Some(&0) {
            name_bytes.pop();
        }
        let folder_name = String::from_utf8_lossy(&name_bytes).to_string();
        let vt = parse_voice_type_from_folder(&folder_name);

        for _ in 0..count {
            let _fhash = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let raw_size = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let offset = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            raw_records.push((vt.clone(), raw_size, offset));
        }
    }

    // 3. Read file names block.
    let mut name_block = vec![0u8; hdr.total_file_name_len as usize];
    f.read_exact(&mut name_block)
        .map_err(|e| DomainError::TtsError(e.to_string()))?;
    let file_names: Vec<&str> = name_block
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| std::str::from_utf8(s).unwrap_or(""))
        .collect();

    // 4. Select best clean 6–14s `.fuz` clip per VoiceType (target ~75 KB; sweet spot 35..160 KB).
    let mut best_per_vt: HashMap<String, BsaFileLoc> = HashMap::new();
    const TARGET_BYTES: i64 = 75_000;
    for (idx, (vt_opt, raw_size, offset)) in raw_records.into_iter().enumerate() {
        let Some(vt) = vt_opt else { continue };
        let compressed_toggle = (raw_size & (1 << 30)) != 0;
        if compressed_toggle {
            continue;
        }
        let size = raw_size & !(1 << 30);
        if size < 18_000 || size > 350_000 {
            continue;
        }
        let fname = file_names.get(idx).copied().unwrap_or("");
        let lower_fname = fname.to_ascii_lowercase();
        if !lower_fname.ends_with(".fuz") && !lower_fname.ends_with(".xwm") {
            continue;
        }
        // Skip combat grunts/hit/death/powerattack lines when picking clean speech references.
        if lower_fname.contains("hit_")
            || lower_fname.contains("death_")
            || lower_fname.contains("attackpower")
            || lower_fname.contains("shout")
            || lower_fname.contains("combat")
        {
            continue;
        }
        let dist = (size as i64 - TARGET_BYTES).abs();
        let replace = match best_per_vt.get(&vt) {
            None => true,
            Some(prev) => dist < (prev.size as i64 - TARGET_BYTES).abs(),
        };
        if replace {
            best_per_vt.insert(
                vt.clone(),
                BsaFileLoc {
                    voice_type: vt,
                    file_name: fname.to_string(),
                    offset: offset as u64,
                    size,
                },
            );
        }
    }

    let lang_dir = out_dir.join(lang);
    std::fs::create_dir_all(&lang_dir)
        .map_err(|e| DomainError::TtsError(format!("create dir {}: {e}", lang_dir.display())))?;

    let mut extracted = BTreeMap::new();
    let mut vt_list: Vec<BsaFileLoc> = best_per_vt.into_values().collect();
    vt_list.sort_by(|a, b| a.voice_type.cmp(&b.voice_type));

    for loc in vt_list {
        f.seek(SeekFrom::Start(loc.offset))
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        let mut raw = vec![0u8; loc.size as usize];
        f.read_exact(&mut raw)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;

        let slice = if hdr.has_embedded_names() && !raw.is_empty() {
            let skip = 1 + raw[0] as usize;
            if skip < raw.len() { &raw[skip..] } else { &raw[..] }
        } else {
            &raw[..]
        };

        let xwm_bytes = if loc.file_name.to_ascii_lowercase().ends_with(".fuz") {
            match strip_fuz_to_xwm(slice) {
                Ok(b) => b,
                Err(_) => continue,
            }
        } else {
            slice
        };

        let xwm_path = lang_dir.join(format!("{}.xwm", loc.voice_type));
        std::fs::write(&xwm_path, xwm_bytes)
            .map_err(|e| DomainError::TtsError(format!("write {}: {e}", xwm_path.display())))?;

        let (final_path, format, final_bytes) = if let Some(ffmpeg) = ffmpeg_bin {
            let wav_path = lang_dir.join(format!("{}.wav", loc.voice_type));
            let ok = Command::new(ffmpeg)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&xwm_path)
                .args(["-ac", "1", "-ar", "22050", "-c:a", "pcm_s16le"])
                .arg(&wav_path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok && wav_path.exists() {
                let _ = std::fs::remove_file(&xwm_path);
                let sz = std::fs::metadata(&wav_path).map(|m| m.len() as usize).unwrap_or(0);
                (wav_path, "wav".to_string(), sz)
            } else {
                (xwm_path, "xwm".to_string(), xwm_bytes.len())
            }
        } else {
            (xwm_path, "xwm".to_string(), xwm_bytes.len())
        };

        extracted.insert(
            loc.voice_type.clone(),
            VoiceReferenceEntry {
                voice_type: loc.voice_type,
                lang: lang.to_string(),
                path: final_path.to_string_lossy().to_string(),
                source_file: loc.file_name,
                audio_bytes: final_bytes,
                format,
            },
        );
    }

    Ok(extracted)
}

/// Scans custom user-placed `.wav` / `.mp3` overrides in `out_dir/{lang}/` so users can drop
/// Russian dubbing clips (or custom voice clips) directly without needing a `.bsa`.
pub fn scan_custom_voice_folder(
    out_dir: &Path,
    lang: &str,
    map: &mut BTreeMap<String, VoiceReferenceEntry>,
) {
    let dir = out_dir.join(lang);
    let _ = std::fs::create_dir_all(&dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        if !matches!(ext.as_str(), "wav" | "mp3" | "xwm") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let vt = stem.trim().to_ascii_lowercase();
        if vt.is_empty() {
            continue;
        }
        // Prefer .wav over .xwm if both exist.
        if let Some(existing) = map.get(&vt) {
            if existing.format == "wav" && ext != "wav" {
                continue;
            }
        }
        let sz = std::fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
        map.insert(
            vt.clone(),
            VoiceReferenceEntry {
                voice_type: vt,
                lang: lang.to_string(),
                path: path.to_string_lossy().to_string(),
                source_file: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string(),
                audio_bytes: sz,
                format: ext,
            },
        );
    }
}

/// Full bilingual extraction pipeline: scans `Skyrim - Voices_en0.bsa` + `Skyrim - Voices_ru0.bsa`
/// in `skyrim_data_dir`, merges any user-placed clips in `out_dir/{en,ru}/`, writes `manifest.json`,
/// and emits planned callback `tts:voice_references_extracted`.
pub async fn extract_all_skyrim_voice_references(
    skyrim_data_dir: &Path,
    out_dir: &Path,
    ffmpeg_bin: Option<&Path>,
    debug_cb: Option<&dyn DebugCallbackPort>,
) -> DomainResult<ExtractionReport> {
    let mut manifest = VoiceReferenceManifest::default();

    let en_bsa = skyrim_data_dir.join("Skyrim - Voices_en0.bsa");
    if en_bsa.exists() {
        manifest.en = extract_voices_from_bsa(&en_bsa, "en", out_dir, ffmpeg_bin)?;
    }
    let ru_bsa = skyrim_data_dir.join("Skyrim - Voices_ru0.bsa");
    if ru_bsa.exists() {
        manifest.ru = extract_voices_from_bsa(&ru_bsa, "ru", out_dir, ffmpeg_bin)?;
    }

    scan_custom_voice_folder(out_dir, "en", &mut manifest.en);
    scan_custom_voice_folder(out_dir, "ru", &mut manifest.ru);

    let manifest_path = out_dir.join("manifest.json");
    manifest.save(&manifest_path)?;

    let report = ExtractionReport {
        en_count: manifest.en.len(),
        ru_count: manifest.ru.len(),
        total_voices: manifest.total_voices(),
        manifest_path: manifest_path.to_string_lossy().to_string(),
        ffmpeg_used: ffmpeg_bin.is_some(),
    };

    if let Some(cb) = debug_cb {
        cb.emit(
            "tts:voice_references_extracted",
            json!({
                "en_count": report.en_count,
                "ru_count": report.ru_count,
                "total_voices": report.total_voices,
                "manifest_path": report.manifest_path,
                "ffmpeg_used": report.ffmpeg_used,
            }),
        )
        .await;
    }

    Ok(report)
}

/// Report from extracting a multi-clip clean studio training dataset for a single Skyrim `VoiceType`
/// (`M45-3`, journal#811, #813, #817).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingDatasetReport {
    pub voice_type: String,
    pub lang: String,
    pub clip_count: usize,
    pub total_audio_secs: f32,
    pub dataset_dir: String,
    pub manifest_path: String,
    pub ffmpeg_used: bool,
}

/// Returns `true` if a Skyrim BSA `.fuz`/`.xwm` filename represents clean conversational dialogue
/// (rejecting bard songs, tavern drunk singing, shouts, screams, sermons, and combat grunts;
/// `M48-1`, journal#855, #856).
pub fn is_clean_dialogue_filename(lower_fname: &str) -> bool {
    const REJECT_PATTERNS: &[&str] = &[
        "bardsong",
        "song",
        "sing",
        "drunk",
        "shout",
        "voicepower",
        "scream",
        "yell",
        "taunt",
        "dialogueco_dcetidle",
        "heimskr",
        "hit_",
        "death_",
        "attackpower",
        "powerattack",
        "combat",
        "bash",
        "bleedout",
        "flee",
        "murder",
        "assault",
        "yield",
    ];
    !REJECT_PATTERNS.iter().any(|p| lower_fname.contains(p))
}

/// Ranking key for conversational dialogue preference (`M48-1`, journal#855):
/// prefers clean mid-length spoken lines (~40–85 KB xWMA, ~6–11s) over 15–20s sermons/songs.
pub fn dialogue_clip_rank(size: u32) -> (u8, u32) {
    const IDEAL_SIZE: u32 = 58_000;
    let tier = if (32_000..=92_000).contains(&size) {
        0 // sweet spot: clean 5–11s conversational lines
    } else if size > 92_000 && size <= 130_000 {
        1 // longer spoken monologues (fallback if needed)
    } else {
        2 // very short or extreme-length files (last resort)
    };
    (tier, size.abs_diff(IDEAL_SIZE))
}

/// Extracts multiple clean studio speech clips for a single Skyrim `VoiceType` (including `cr*`
/// dragons/unique creatures) from an uncompressed BSA v104/v105 archive into 48kHz mono `.wav`
/// files suitable for RVC v2 self-training, stopping once `target_total_secs` of clean audio is
/// reached. Emits planned callback `voice:bsa_dataset_extracted` when `debug_cb` is provided.
pub async fn extract_training_dataset_for_voice_type(
    bsa_path: &Path,
    target_voice_type: &str,
    lang: &str,
    out_root: &Path,
    target_total_secs: f32,
    ffmpeg_bin: Option<&Path>,
    debug_cb: Option<&dyn DebugCallbackPort>,
) -> DomainResult<TrainingDatasetReport> {
    let target_vt = target_voice_type.trim().to_ascii_lowercase();
    if target_vt.is_empty() {
        return Err(DomainError::TtsError("target_voice_type is empty".into()));
    }
    let mut f = File::open(bsa_path)
        .map_err(|e| DomainError::TtsError(format!("open BSA {}: {e}", bsa_path.display())))?;
    let mut hdr_bytes = [0u8; 36];
    f.read_exact(&mut hdr_bytes)
        .map_err(|e| DomainError::TtsError(format!("read BSA header: {e}")))?;
    let hdr = BsaHeader::parse(&hdr_bytes)?;
    if hdr.is_compressed() {
        return Err(DomainError::TtsError(format!(
            "BSA {} has archive-level compression enabled",
            bsa_path.display()
        )));
    }

    let mut folder_counts = Vec::with_capacity(hdr.folder_count as usize);
    for _ in 0..hdr.folder_count {
        let _hash = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        let count = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        if hdr.version == 105 {
            let _pad = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let _offset = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        } else {
            let _offset = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
        }
        folder_counts.push(count);
    }

    let mut raw_records: Vec<(Option<String>, u32, u32)> = Vec::with_capacity(hdr.file_count as usize);
    for count in folder_counts {
        let mut len_buf = [0u8; 1];
        f.read_exact(&mut len_buf)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        let name_len = len_buf[0] as usize;
        let mut name_bytes = vec![0u8; name_len];
        f.read_exact(&mut name_bytes)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        if name_bytes.last() == Some(&0) {
            name_bytes.pop();
        }
        let folder_name = String::from_utf8_lossy(&name_bytes).to_string();
        let vt = parse_voice_type_from_folder_any(&folder_name);

        for _ in 0..count {
            let _fhash = read_u64_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let raw_size = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            let offset = read_u32_le(&mut f).map_err(|e| DomainError::TtsError(e.to_string()))?;
            raw_records.push((vt.clone(), raw_size, offset));
        }
    }

    let mut name_block = vec![0u8; hdr.total_file_name_len as usize];
    f.read_exact(&mut name_block)
        .map_err(|e| DomainError::TtsError(e.to_string()))?;
    let file_names: Vec<&str> = name_block
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| std::str::from_utf8(s).unwrap_or(""))
        .collect();

    let mut candidates: Vec<BsaFileLoc> = Vec::new();
    for (idx, (vt_opt, raw_size, offset)) in raw_records.into_iter().enumerate() {
        let Some(vt) = vt_opt else { continue };
        if vt != target_vt {
            continue;
        }
        if (raw_size & (1 << 30)) != 0 {
            continue;
        }
        let size = raw_size & !(1 << 30);
        // Skip tiny combat grunts / empty files; allow longer studio monologues.
        if size < 14_000 || size > 2_000_000 {
            continue;
        }
        let fname = file_names.get(idx).copied().unwrap_or("");
        let lower_fname = fname.to_ascii_lowercase();
        if !lower_fname.ends_with(".fuz") && !lower_fname.ends_with(".xwm") {
            continue;
        }
        if !is_clean_dialogue_filename(&lower_fname) {
            continue;
        }
        candidates.push(BsaFileLoc {
            voice_type: vt,
            file_name: fname.to_string(),
            offset: offset as u64,
            size,
        });
    }

    // Prefer clean mid-length conversational dialogue (~6-11s) over 16s bard songs / screaming sermons
    candidates.sort_by_key(|c| dialogue_clip_rank(c.size));

    let dataset_dir = out_root.join(lang).join(&target_vt);
    std::fs::create_dir_all(&dataset_dir).map_err(|e| {
        DomainError::TtsError(format!("create dataset dir {}: {e}", dataset_dir.display()))
    })?;
    // Purge stale clip_*.wav / clip_*.xwm so re-extraction never retains polluted files
    if let Ok(rd) = std::fs::read_dir(&dataset_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let low = name.to_ascii_lowercase();
                if low.starts_with("clip_") && (low.ends_with(".wav") || low.ends_with(".xwm")) {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }

    let mut clips_meta: Vec<serde_json::Value> = Vec::new();
    let mut total_secs: f32 = 0.0;
    let mut clip_idx: usize = 0;

    for loc in candidates {
        if total_secs >= target_total_secs && clip_idx > 0 {
            break;
        }
        f.seek(SeekFrom::Start(loc.offset))
            .map_err(|e| DomainError::TtsError(e.to_string()))?;
        let mut raw = vec![0u8; loc.size as usize];
        f.read_exact(&mut raw)
            .map_err(|e| DomainError::TtsError(e.to_string()))?;

        let slice = if hdr.has_embedded_names() && !raw.is_empty() {
            let skip = 1 + raw[0] as usize;
            if skip < raw.len() { &raw[skip..] } else { &raw[..] }
        } else {
            &raw[..]
        };

        let xwm_bytes = if loc.file_name.to_ascii_lowercase().ends_with(".fuz") {
            match strip_fuz_to_xwm(slice) {
                Ok(b) => b,
                Err(_) => continue,
            }
        } else {
            slice
        };

        clip_idx += 1;
        let xwm_path = dataset_dir.join(format!("clip_{clip_idx:04}.xwm"));
        std::fs::write(&xwm_path, xwm_bytes)
            .map_err(|e| DomainError::TtsError(format!("write {}: {e}", xwm_path.display())))?;

        let (final_path, clip_secs) = if let Some(ffmpeg) = ffmpeg_bin {
            let wav_path = dataset_dir.join(format!("clip_{clip_idx:04}.wav"));
            let ok = Command::new(ffmpeg)
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(&xwm_path)
                .args(["-ac", "1", "-ar", "48000", "-c:a", "pcm_s16le"])
                .arg(&wav_path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok && wav_path.exists() {
                let _ = std::fs::remove_file(&xwm_path);
                let sz = std::fs::metadata(&wav_path).map(|m| m.len()).unwrap_or(0);
                // 48kHz * 2 bytes/sample mono PCM16 = 96,000 bytes/sec
                let secs = sz.saturating_sub(44) as f32 / 96_000.0;
                (wav_path, secs)
            } else {
                let est = xwm_bytes.len() as f32 / 6_000.0;
                (xwm_path, est)
            }
        } else {
            let est = xwm_bytes.len() as f32 / 6_000.0;
            (xwm_path, est)
        };

        total_secs += clip_secs;
        clips_meta.push(json!({
            "file": final_path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
            "source_fuz": loc.file_name,
            "duration_secs": (clip_secs * 100.0).round() / 100.0,
        }));
    }

    let manifest_path = dataset_dir.join("dataset_manifest.json");
    let manifest_doc = json!({
        "voice_type": target_vt,
        "lang": lang,
        "clip_count": clips_meta.len(),
        "total_audio_secs": (total_secs * 100.0).round() / 100.0,
        "ffmpeg_used": ffmpeg_bin.is_some(),
        "clips": clips_meta,
    });
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest_doc).unwrap_or_default(),
    )
    .map_err(|e| DomainError::TtsError(format!("write dataset manifest: {e}")))?;

    let report = TrainingDatasetReport {
        voice_type: target_vt,
        lang: lang.to_string(),
        clip_count: clips_meta.len(),
        total_audio_secs: (total_secs * 100.0).round() / 100.0,
        dataset_dir: dataset_dir.to_string_lossy().to_string(),
        manifest_path: manifest_path.to_string_lossy().to_string(),
        ffmpeg_used: ffmpeg_bin.is_some(),
    };

    if let Some(cb) = debug_cb {
        cb.emit(
            "voice:bsa_dataset_extracted",
            json!({
                "voice_type": report.voice_type,
                "lang": report.lang,
                "clip_count": report.clip_count,
                "total_audio_secs": report.total_audio_secs,
                "dataset_dir": report.dataset_dir,
                "ffmpeg_used": report.ffmpeg_used,
            }),
        )
        .await;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m41_2_fuz_strip_bsa_header_and_bilingual_manifest_resolution() {
        // 1. FUZE v1 container stripping
        let mut fuz = Vec::new();
        fuz.extend_from_slice(b"FUZE");
        fuz.extend_from_slice(&1u32.to_le_bytes());
        fuz.extend_from_slice(&4u32.to_le_bytes()); // lip_size = 4
        fuz.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]); // fake .lip
        fuz.extend_from_slice(b"RIFF_XWM_DATA");
        let xwm = strip_fuz_to_xwm(&fuz).expect("valid FUZE must strip cleanly");
        assert_eq!(xwm, b"RIFF_XWM_DATA");

        // 2. Folder -> VoiceType extraction
        assert_eq!(
            parse_voice_type_from_folder(r"sound\voice\skyrim.esm\MaleGuard"),
            Some("maleguard".to_string())
        );
        assert_eq!(
            parse_voice_type_from_folder(r"sound\voice\skyrim.esm\crDragonVoice"),
            None
        );

        // 3. Bilingual manifest resolution (EN + RU + cross-lingual fallback)
        let mut manifest = VoiceReferenceManifest::default();
        manifest.en.insert(
            "maleguard".into(),
            VoiceReferenceEntry {
                voice_type: "maleguard".into(),
                lang: "en".into(),
                path: "data/voice_references/en/maleguard.wav".into(),
                source_file: "guard_01.fuz".into(),
                audio_bytes: 72000,
                format: "wav".into(),
            },
        );
        manifest.ru.insert(
            "malenord".into(),
            VoiceReferenceEntry {
                voice_type: "malenord".into(),
                lang: "ru".into(),
                path: "data/voice_references/ru/malenord.wav".into(),
                source_file: "nord_ru_01.fuz".into(),
                audio_bytes: 68000,
                format: "wav".into(),
            },
        );

        // RU request for malenord -> native RU clip
        let ru_nord = manifest.resolve("MaleNord", "ru-RU", false).unwrap();
        assert_eq!(ru_nord.lang, "ru");
        assert!(ru_nord.path.ends_with("ru/malenord.wav"));

        // RU request for maleguard (not in RU map) -> cross-lingual fallback to EN maleguard!
        let ru_guard = manifest.resolve("MaleGuard", "ru-RU", false).unwrap();
        assert_eq!(ru_guard.lang, "en");
        assert!(ru_guard.path.ends_with("en/maleguard.wav"));
    }

    #[tokio::test]
    #[ignore = "scans installed Skyrim - Voices_en0.bsa on local machine"]
    async fn live_extract_installed_skyrim_bsa_voices() {
        let skyrim_data = PathBuf::from(
            r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data",
        );
        assert!(
            skyrim_data.join("Skyrim - Voices_en0.bsa").exists(),
            "Skyrim - Voices_en0.bsa must exist"
        );
        let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let out_dir = project_root.join("data").join("voice_references");
        let ffmpeg = find_ffmpeg_binary(Some(&project_root));
        let report = extract_all_skyrim_voice_references(
            &skyrim_data,
            &out_dir,
            ffmpeg.as_deref(),
            None,
        )
        .await
        .expect("live BSA extraction must succeed");
        println!(
            "LIVE_BSA_EXTRACTED: en={} ru={} total={} ffmpeg={} manifest={}",
            report.en_count,
            report.ru_count,
            report.total_voices,
            report.ffmpeg_used,
            report.manifest_path
        );
        assert!(
            report.en_count >= 50,
            "expected >= 50 authentic Skyrim VoiceTypes extracted from Voices_en0.bsa, got {}",
            report.en_count
        );
    }

    #[tokio::test]
    async fn m45_3_synthetic_bsa_multi_clip_dataset_extraction() {
        // Build a minimal valid uncompressed BSA v105 archive with 2 FUZE clips under MaleUniqueUlfric
        let folder_name = b"sound\\voice\\skyrim.esm\\maleuniqueulfric\0";
        let file_names = b"ulfric_01.fuz\0ulfric_02.fuz\0";
        let mut fuz1 = Vec::new();
        fuz1.extend_from_slice(b"FUZE");
        fuz1.extend_from_slice(&1u32.to_le_bytes());
        fuz1.extend_from_slice(&0u32.to_le_bytes());
        fuz1.extend_from_slice(&vec![0x5Au8; 18_000]);

        let mut fuz2 = Vec::new();
        fuz2.extend_from_slice(b"FUZE");
        fuz2.extend_from_slice(&1u32.to_le_bytes());
        fuz2.extend_from_slice(&0u32.to_le_bytes());
        fuz2.extend_from_slice(&vec![0x3Cu8; 20_000]);

        // Offsets: 36 (hdr) + 24 (1 folder rec) + (1 + folder_name.len() + 2*16) + file_names.len()
        let data_start = 36 + 24 + 1 + folder_name.len() + 32 + file_names.len();
        let off1 = data_start as u32;
        let off2 = (data_start + fuz1.len()) as u32;

        let mut bsa = Vec::new();
        bsa.extend_from_slice(b"BSA\0");
        bsa.extend_from_slice(&105u32.to_le_bytes()); // version
        bsa.extend_from_slice(&36u32.to_le_bytes()); // offset
        bsa.extend_from_slice(&0x03u32.to_le_bytes()); // flags (dir+file names, uncompressed)
        bsa.extend_from_slice(&1u32.to_le_bytes()); // folder_count
        bsa.extend_from_slice(&2u32.to_le_bytes()); // file_count
        bsa.extend_from_slice(&(folder_name.len() as u32).to_le_bytes());
        bsa.extend_from_slice(&(file_names.len() as u32).to_le_bytes());
        bsa.extend_from_slice(&0u32.to_le_bytes()); // file_flags
        // Folder record (24 bytes in v105)
        bsa.extend_from_slice(&0u64.to_le_bytes());
        bsa.extend_from_slice(&2u32.to_le_bytes());
        bsa.extend_from_slice(&0u32.to_le_bytes());
        bsa.extend_from_slice(&0u64.to_le_bytes());
        // Folder name + 2 file records
        bsa.push(folder_name.len() as u8);
        bsa.extend_from_slice(folder_name);
        bsa.extend_from_slice(&0u64.to_le_bytes());
        bsa.extend_from_slice(&(fuz1.len() as u32).to_le_bytes());
        bsa.extend_from_slice(&off1.to_le_bytes());
        bsa.extend_from_slice(&0u64.to_le_bytes());
        bsa.extend_from_slice(&(fuz2.len() as u32).to_le_bytes());
        bsa.extend_from_slice(&off2.to_le_bytes());
        // File names + payloads
        bsa.extend_from_slice(file_names);
        bsa.extend_from_slice(&fuz1);
        bsa.extend_from_slice(&fuz2);

        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_m45_3_bsa_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let bsa_path = tmp.join("test_voices.bsa");
        std::fs::write(&bsa_path, &bsa).unwrap();

        let report = extract_training_dataset_for_voice_type(
            &bsa_path,
            "MaleUniqueUlfric",
            "en",
            &tmp.join("datasets"),
            300.0,
            None,
            None,
        )
        .await
        .expect("synthetic BSA multi-clip extraction must succeed");

        assert_eq!(report.voice_type, "maleuniqueulfric");
        assert_eq!(report.clip_count, 2);
        assert!(report.total_audio_secs > 5.0);
        assert!(Path::new(&report.manifest_path).exists());
        assert_eq!(
            parse_voice_type_from_folder_any(r"sound\voice\skyrim.esm\CrDragonPaarthurnaxVoice"),
            Some("crdragonpaarthurnaxvoice".to_string())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn m48_1_clean_dialogue_filter_and_mid_length_ranking() {
        assert!(!is_clean_dialogue_filename("bardsongs__000749b1_1.fuz"));
        assert!(!is_clean_dialogue_filename("dialogueco_dcetidle_0009653f_1.fuz"));
        assert!(!is_clean_dialogue_filename("voicepowers_shout_0001.fuz"));
        assert!(!is_clean_dialogue_filename("combat_taunt_0002.fuz"));
        assert!(is_clean_dialogue_filename("mq101_ralof_0003a112_1.fuz"));
        assert!(is_clean_dialogue_filename("dialoguewhiterun_balgruuf_0002c104_1.fuz"));

        // Mid-length conversational clip (~60 KB) must rank ahead of 160 KB sermon/monologue
        assert!(dialogue_clip_rank(60_000) < dialogue_clip_rank(160_000));
        assert!(dialogue_clip_rank(55_000) < dialogue_clip_rank(18_000));
    }

    #[tokio::test]
    #[ignore = "scans installed Skyrim - Voices_en0.bsa to extract Ulfric Stormcloak training dataset"]
    async fn live_extract_ulfric_training_dataset_from_bsa() {
        let candidates = [
            PathBuf::from(r"D:\SteamLibrary\steamapps\common\Skyrim Special Edition\Data\Skyrim - Voices_en0.bsa"),
            PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\Skyrim - Voices_en0.bsa"),
        ];
        let bsa_path = candidates
            .iter()
            .find(|p| p.exists())
            .expect("Skyrim - Voices_en0.bsa must exist on disk");
        let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let out_root = project_root.join("data").join("training_datasets");
        let ffmpeg = find_ffmpeg_binary(Some(&project_root));
        let report = extract_training_dataset_for_voice_type(
            bsa_path,
            "MaleUniqueUlfric",
            "en",
            &out_root,
            300.0, // 5 minutes of clean studio Ulfric speech
            ffmpeg.as_deref(),
            None,
        )
        .await
        .expect("live Ulfric BSA dataset extraction must succeed");
        println!(
            "LIVE_ULFRIC_DATASET: clips={} total_secs={} ffmpeg={} dir={}",
            report.clip_count, report.total_audio_secs, report.ffmpeg_used, report.dataset_dir
        );
        assert!(report.clip_count >= 10, "expected >= 10 Ulfric clips");
        assert!(report.total_audio_secs >= 60.0, "expected >= 60s Ulfric speech");
    }
}
