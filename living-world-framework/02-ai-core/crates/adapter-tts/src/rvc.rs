//! Optional Streaming RVC (Retrieval-based Voice Conversion) Voice-to-Voice Adapter (`M42-1`, journal#771).
//!
//! Converts 24kHz PCM16 chunks (from `OpenAI Realtime`) or full WAV buffers (from `TTSPort`)
//! into authentic Skyrim NPC voices using pre-trained `.pth` + `.index` RVC v2 models hosted
//! on a local RTX GPU or a remote LAN Linux machine (`tools/rvc_server/server.py`, port `17426`).
//! Guarantees zero-stall passthrough fallback when a `VoiceType` has no model or the server is down.

use async_trait::async_trait;
use domain::{
    DebugCallbackPort, DomainError, DomainResult, NoopDebugCallback, VoiceConverterPort,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub const DEFAULT_RVC_SERVER_URL: &str = "http://127.0.0.1:17426";

/// Single Skyrim `VoiceType` RVC v2 model entry (`.pth` weights + optional `.index`)
/// with version & source provenance tracking (`M44-1`, journal#800, #802).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RvcModelEntry {
    pub voice_type: String,
    pub lang: String,
    /// Monotonic per-`VoiceType` version tag (`"v1"`, `"v2"`, `"v3"`, ...).
    #[serde(default = "default_model_version")]
    pub version: String,
    pub model_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_at_utc: Option<String>,
    pub pth_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_path: Option<String>,
    /// Pitch shift in semitones (`0` default; positive raises pitch, negative lowers pitch).
    #[serde(default)]
    pub f0_up_key: i32,
    /// Retrieval feature ratio (`0.0..=1.0`, default `0.65`).
    #[serde(default = "default_index_rate")]
    pub index_rate: f32,
}

fn default_model_version() -> String {
    "v1".to_string()
}

fn default_index_rate() -> f32 {
    0.75
}

impl RvcModelEntry {
    /// Returns the effective retrieval `index_rate` (`0.0` when no `.index` path is configured,
    /// otherwise `index_rate` clamped to `0.0..=1.0`; M46-2, journal#831).
    pub fn effective_index_rate(&self) -> f32 {
        match self.index_path.as_deref().map(str::trim) {
            Some(p) if !p.is_empty() => self.index_rate.clamp(0.0, 1.0),
            _ => 0.0,
        }
    }
}

/// Bilingual versioned manifest (`data/rvc_models/manifest.json`) mapping lowercase Skyrim `VoiceType`
/// (e.g. `"maleguard"`, `"malenord"`, `"malekhajiit"`) to active EN/RU models plus full version history
/// (`versions_en` / `versions_ru`) so duplicate models never overwrite each other (`M44-1`, journal#800).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RvcModelManifest {
    pub en: BTreeMap<String, RvcModelEntry>,
    pub ru: BTreeMap<String, RvcModelEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub versions_en: BTreeMap<String, Vec<RvcModelEntry>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub versions_ru: BTreeMap<String, Vec<RvcModelEntry>>,
}

impl RvcModelManifest {
    pub fn load(path: &Path) -> DomainResult<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| DomainError::TtsError(format!("read RVC manifest {}: {e}", path.display())))?;
        serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| DomainError::TtsError(format!("parse RVC manifest {}: {e}", path.display())))
    }

    pub fn save(&self, path: &Path) -> DomainResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                DomainError::TtsError(format!("create RVC manifest dir {}: {e}", parent.display()))
            })?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| DomainError::TtsError(format!("serialize RVC manifest: {e}")))?;
        std::fs::write(path, body)
            .map_err(|e| DomainError::TtsError(format!("write RVC manifest {}: {e}", path.display())))
    }

    pub fn total_models(&self) -> usize {
        self.en.len() + self.ru.len()
    }

    /// Total number of versioned candidate models across EN and RU (falling back to active maps if
    /// `versions_*` are empty for legacy manifests).
    pub fn total_versioned_models(&self) -> usize {
        let v_en: usize = self.versions_en.values().map(Vec::len).sum();
        let v_ru: usize = self.versions_ru.values().map(Vec::len).sum();
        if v_en + v_ru > 0 {
            v_en + v_ru
        } else {
            self.total_models()
        }
    }

    /// Registers a model candidate for `(entry.voice_type, entry.lang)` with an automatic
    /// monotonically incremented version (`v1`, `v2`, ...) if `entry.version` is empty or collides,
    /// never overwriting previous versions. Sets it as the active model if `set_active` or first.
    pub fn register_version(&mut self, mut entry: RvcModelEntry, set_active: bool) -> String {
        let vt = entry.voice_type.trim().to_ascii_lowercase();
        entry.voice_type = vt.clone();
        let is_ru = entry.lang.trim().to_ascii_lowercase().starts_with("ru");
        entry.lang = if is_ru { "ru".to_string() } else { "en".to_string() };

        let (active_map, versions_map) = if is_ru {
            (&mut self.ru, &mut self.versions_ru)
        } else {
            (&mut self.en, &mut self.versions_en)
        };

        let list = versions_map.entry(vt.clone()).or_default();
        let version_taken = |v: &str, items: &[RvcModelEntry]| items.iter().any(|e| e.version == v);
        if entry.version.trim().is_empty() || version_taken(&entry.version, list) {
            let mut n = list.len() + 1;
            while version_taken(&format!("v{n}"), list) {
                n += 1;
            }
            entry.version = format!("v{n}");
        }
        let assigned = entry.version.clone();
        list.push(entry.clone());
        if set_active || !active_map.contains_key(&vt) {
            active_map.insert(vt, entry);
        }
        assigned
    }

    /// Registers a versioned model and emits planned callback `voice:rvc_version_registered`.
    pub async fn register_version_with_callback(
        &mut self,
        entry: RvcModelEntry,
        set_active: bool,
        cb: &dyn DebugCallbackPort,
    ) -> String {
        let vt = entry.voice_type.trim().to_ascii_lowercase();
        let lang = if entry.lang.trim().to_ascii_lowercase().starts_with("ru") {
            "ru"
        } else {
            "en"
        };
        let actor_name = entry.actor_name.clone();
        let source_repo = entry.source_repo.clone();
        let version = self.register_version(entry, set_active);
        cb.emit(
            "voice:rvc_version_registered",
            json!({
                "voice_type": vt,
                "lang": lang,
                "version": version,
                "actor_name": actor_name,
                "source_repo": source_repo,
            }),
        )
        .await;
        version
    }

    /// Resolves either a specific `version` (e.g. `Some("v2")`) from `versions_*` or the active
    /// model via [`Self::resolve`].
    pub fn resolve_version(
        &self,
        voice_type: &str,
        lang: &str,
        version_opt: Option<&str>,
    ) -> Option<&RvcModelEntry> {
        let Some(ver) = version_opt.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.resolve(voice_type, lang);
        };
        let key = voice_type.trim().to_ascii_lowercase();
        let want_ru = lang.trim().to_ascii_lowercase().starts_with("ru");
        let (primary, secondary) = if want_ru {
            (&self.versions_ru, &self.versions_en)
        } else {
            (&self.versions_en, &self.versions_ru)
        };
        primary
            .get(&key)
            .and_then(|v| v.iter().find(|e| e.version == ver))
            .or_else(|| {
                secondary
                    .get(&key)
                    .and_then(|v| v.iter().find(|e| e.version == ver))
            })
    }

    /// Scans `root_dir/{en,ru}/` for `.pth` files (either `en/<voicetype>.pth` or
    /// `en/<voicetype>/*.pth` with matching `.index`) and builds a fresh [`RvcModelManifest`].
    pub fn scan_directory(root_dir: &Path) -> Self {
        let mut manifest = Self::default();
        for (lang, target_map) in [("en", &mut manifest.en), ("ru", &mut manifest.ru)] {
            let lang_dir = root_dir.join(lang);
            let Ok(entries) = std::fs::read_dir(&lang_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let is_pth = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("pth"));
                    if !is_pth {
                        continue;
                    }
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let vt = stem.trim().to_ascii_lowercase();
                    if vt.is_empty() {
                        continue;
                    }
                    let idx_candidate = lang_dir.join(format!("{stem}.index"));
                    let index_path = idx_candidate
                        .exists()
                        .then(|| idx_candidate.to_string_lossy().to_string());
                    target_map.insert(
                        vt.clone(),
                        RvcModelEntry {
                            voice_type: vt,
                            lang: lang.to_string(),
                            version: default_model_version(),
                            model_name: stem.to_string(),
                            display_name: None,
                            actor_name: None,
                            source_repo: None,
                            source_url: None,
                            downloaded_at_utc: None,
                            pth_path: path.to_string_lossy().to_string(),
                            index_path,
                            f0_up_key: 0,
                            index_rate: default_index_rate(),
                        },
                    );
                } else if path.is_dir() {
                    let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let vt = dir_name.trim().to_ascii_lowercase();
                    if vt.is_empty() {
                        continue;
                    }
                    let Ok(sub_entries) = std::fs::read_dir(&path) else {
                        continue;
                    };
                    let mut pth: Option<String> = None;
                    let mut idx: Option<String> = None;
                    let mut model_name = dir_name.to_string();
                    for sub in sub_entries.flatten() {
                        let sp = sub.path();
                        if !sp.is_file() {
                            continue;
                        }
                        if let Some(ext) = sp.extension().and_then(|e| e.to_str()) {
                            if ext.eq_ignore_ascii_case("pth") && pth.is_none() {
                                model_name = sp
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(dir_name)
                                    .to_string();
                                pth = Some(sp.to_string_lossy().to_string());
                            } else if ext.eq_ignore_ascii_case("index") && idx.is_none() {
                                idx = Some(sp.to_string_lossy().to_string());
                            }
                        }
                    }
                    if let Some(pth_path) = pth {
                        target_map.insert(
                            vt.clone(),
                            RvcModelEntry {
                                voice_type: vt,
                                lang: lang.to_string(),
                                version: default_model_version(),
                                model_name,
                                display_name: None,
                                actor_name: None,
                                source_repo: None,
                                source_url: None,
                                downloaded_at_utc: None,
                                pth_path,
                                index_path: idx,
                                f0_up_key: 0,
                                index_rate: default_index_rate(),
                            },
                        );
                    }
                }
            }
        }
        manifest
    }

    /// Resolves the best RVC model for `(voice_type, lang)` along with the resolution tier
    /// (`"exact"`, `"alias"`, `"cross_lingual"`, or `"archetype_fallback"`), strictly preserving
    /// speaker gender so female NPCs never fall back to male voices (`M45-1`, journal#812, #815).
    pub fn resolve_with_tier(
        &self,
        voice_type: &str,
        lang: &str,
    ) -> Option<(&RvcModelEntry, &'static str)> {
        let key = voice_type.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        let want_ru = lang.trim().to_ascii_lowercase().starts_with("ru");
        let (primary, secondary) = if want_ru {
            (&self.ru, &self.en)
        } else {
            (&self.en, &self.ru)
        };

        // 1. Exact (voice_type, lang) match
        if let Some(entry) = primary.get(&key) {
            return Some((entry, "exact"));
        }

        // 2. Canonical Skyrim VoiceType aliases in primary language
        let aliases: &[&str] = canonical_voice_type_aliases(&key);
        for alias in aliases {
            if let Some(entry) = primary.get(*alias) {
                return Some((entry, "alias"));
            }
        }

        // 3. Cross-lingual exact match (RVC converts speech language-agnostically)
        if let Some(entry) = secondary.get(&key) {
            return Some((entry, "cross_lingual"));
        }

        // 4. Canonical aliases in secondary language
        for alias in aliases {
            if let Some(entry) = secondary.get(*alias) {
                return Some((entry, "alias"));
            }
        }

        // 5. Strict gender-preserving archetype fallback (primary then secondary)
        let fallbacks = archetype_fallback_chain(&key);
        for fb in fallbacks {
            if let Some(entry) = primary.get(*fb) {
                return Some((entry, "archetype_fallback"));
            }
        }
        for fb in fallbacks {
            if let Some(entry) = secondary.get(*fb) {
                return Some((entry, "archetype_fallback"));
            }
        }

        None
    }

    /// Resolves the best RVC model for `(voice_type, lang)`.
    pub fn resolve(&self, voice_type: &str, lang: &str) -> Option<&RvcModelEntry> {
        self.resolve_with_tier(voice_type, lang).map(|(entry, _)| entry)
    }

    /// Audits coverage across a slice of Skyrim `VoiceType`s and emits planned callback
    /// `voice:rvc_resolve_coverage` (`M45-1`, journal#815).
    pub async fn audit_coverage_with_callback(
        &self,
        voice_types: &[String],
        lang: &str,
        cb: &dyn DebugCallbackPort,
    ) -> (usize, usize, usize, usize, usize) {
        let (mut exact, mut alias, mut cross, mut fallback, mut missing) = (0, 0, 0, 0, 0);
        for vt in voice_types {
            match self.resolve_with_tier(vt, lang) {
                Some((_, "exact")) => exact += 1,
                Some((_, "alias")) => alias += 1,
                Some((_, "cross_lingual")) => cross += 1,
                Some((_, "archetype_fallback")) => fallback += 1,
                Some(_) => fallback += 1,
                None => missing += 1,
            }
        }
        cb.emit(
            "voice:rvc_resolve_coverage",
            json!({
                "lang": lang,
                "total": voice_types.len(),
                "resolved": voice_types.len().saturating_sub(missing),
                "exact": exact,
                "alias": alias,
                "cross_lingual": cross,
                "archetype_fallback": fallback,
                "missing": missing,
            }),
        )
        .await;
        (exact, alias, cross, fallback, missing)
    }
}

fn canonical_voice_type_aliases(key: &str) -> &'static [&'static str] {
    match key {
        "crdragonpaarthurnaxvoice" => &["cruniquepaarthurnax", "crdragonpaarthurnaxvoice"],
        "cruniquepaarthurnax" => &["crdragonpaarthurnaxvoice", "cruniquepaarthurnax"],
        "dlc1seranavoice" | "serana" => &["dlc1seranavoice", "femalenord"],
        "femaleuniquemeridia" | "meridia" => &["femaleuniquemeridia", "femalecommander"],
        "skyrim_nord_male_ralof" | "ralof" => &["malenord"],
        "maleuniqueulfric" | "ulfric" => &["maleuniqueulfric", "malecommander", "malebrute"],
        "maleuniquetullius" | "tullius" => &["maleuniquetullius", "malecommander"],
        "maleuniquebrynjolf" | "brynjolf" => &["maleuniquebrynjolf", "malenord"],
        "maleuniquecicero" | "cicero" => &["maleuniquecicero", "maleeventoned"],
        "maleuniquearngeir" | "arngeir" => &["maleuniquearngeir", "maleoldgrumpy"],
        "maleuniquemercerfrey" => &["maleuniquemercerfrey", "maleeventoned"],
        "dlc2maleuniqueneloth" => &["dlc2maleuniqueneloth", "maleoldgrumpy"],
        "dlc2maleuniquemiraak" | "miraak" => &["dlc2maleuniquemiraak", "malecommander"],
        "dlc1maleuniqueharkon" | "harkon" => &["dlc1maleuniqueharkon", "malecommander"],
        "cruniquealduin" => &["cruniquealduin", "crdragonpaarthurnaxvoice", "malebrute"],
        "cruniqueodahviing" | "crdragonvoice" => &[
            "crdragonpaarthurnaxvoice",
            "cruniquepaarthurnax",
            "cruniquealduin",
            "malebrute",
        ],
        _ => &[],
    }
}

fn is_female_voice_type(key: &str) -> bool {
    key.contains("female")
        || key.contains("serana")
        || key.contains("meridia")
        || key.contains("delphine")
        || key.contains("astrid")
        || key.contains("karliah")
        || key.contains("maven")
        || key.contains("vex")
        || key.contains("azura")
        || key.contains("boethiah")
        || key.contains("elenwen")
        || key.contains("mephala")
        || key.contains("valerica")
        || key.contains("katria")
        || key.contains("frea")
        || key.contains("fura")
        || key.contains("nightmother")
        || key.contains("gormlaith")
        || key.contains("hagraven")
        || key.contains("wisp")
}

fn archetype_fallback_chain(key: &str) -> &'static [&'static str] {
    if is_female_voice_type(key) {
        if key.contains("darkelf") || key.contains("elf") {
            return &[
                "femaledarkelf",
                "femaleelfhaughty",
                "femalenord",
                "femaleeventoned",
                "femalecommander",
                "femaleyoungeager",
                "femalecommoner",
                "femaleoldgrumpy",
            ];
        }
        if key.contains("old") || key.contains("grumpy") || key.contains("kindly") || key.contains("hagraven") {
            return &[
                "femaleoldgrumpy",
                "femalecommander",
                "femaleeventoned",
                "femalenord",
                "femalecommoner",
                "femaleyoungeager",
                "femaleelfhaughty",
            ];
        }
        if key.contains("young") || key.contains("child") || key.contains("sultry") || key.contains("shrill") {
            return &[
                "femaleyoungeager",
                "femaleeventoned",
                "femalenord",
                "femalecommoner",
                "femalecommander",
                "femaleelfhaughty",
                "femaleoldgrumpy",
            ];
        }
        if key.contains("commander") || key.contains("orc") || key.contains("vampire") || key.contains("unique") {
            return &[
                "femalecommander",
                "femalenord",
                "femaleeventoned",
                "femaleyoungeager",
                "femalecommoner",
                "femaleoldgrumpy",
                "femaleelfhaughty",
            ];
        }
        return &[
            "femalenord",
            "femaleeventoned",
            "femalecommander",
            "femaleyoungeager",
            "femalecommoner",
            "femaleelfhaughty",
            "femaleoldgrumpy",
        ];
    }

    if key.contains("dragon") || key.contains("alduin") || key.contains("paarthurnax") || key.contains("odahviing") {
        return &[
            "crdragonpaarthurnaxvoice",
            "cruniquepaarthurnax",
            "cruniquealduin",
            "malebrute",
            "malecommander",
            "malenord",
        ];
    }
    if key.contains("khajiit") {
        return &["malekhajiit", "maleslycynical", "maleeventoned", "malenord", "maleguard"];
    }
    if key.contains("argonian") {
        return &["maleargonian", "maleslycynical", "maleeventoned", "malenord", "maleguard"];
    }
    if key.contains("darkelf") {
        return &["maledarkelf", "maleelfhaughty", "maleslycynical", "maleeventoned", "malenord"];
    }
    if key.contains("elf") {
        return &["maleelfhaughty", "maledarkelf", "maleeventoned", "malenord", "malecommander"];
    }
    if key.contains("old") || key.contains("grumpy") || key.contains("kindly") {
        return &["maleoldgrumpy", "malecommander", "malebrute", "malenord", "maleeventoned"];
    }
    if key.contains("orc") || key.contains("brute") || key.contains("bandit") || key.contains("forsworn") || key.contains("dremora") || key.contains("draugr") {
        return &["malebrute", "malecommander", "maleguard", "malenord", "malesoldier"];
    }
    if key.contains("guard") || key.contains("soldier") || key.contains("commander") {
        return &["maleguard", "malesoldier", "malecommander", "malenord", "maleeventoned"];
    }
    if key.contains("young") || key.contains("child") || key.contains("coward") || key.contains("drunk") || key.contains("commoner") {
        return &["maleyoungeager", "malecommoner", "maleeventoned", "malenord", "maleguard"];
    }
    if key.contains("sly") || key.contains("cynical") || key.contains("condescending") || key.contains("warlock") || key.contains("vampire") {
        return &["maleslycynical", "maleelfhaughty", "maleeventoned", "malecommander", "malenord"];
    }
    &[
        "malenord",
        "maleeventoned",
        "maleguard",
        "malecommander",
        "malecommoner",
        "malebrute",
        "malesoldier",
    ]
}

/// Streaming Voice-to-Voice RVC adapter behind [`VoiceConverterPort`].
pub struct RvcStreamingVoiceConverter {
    client: reqwest::Client,
    base_url: String,
    manifest: RwLock<RvcModelManifest>,
    debug_cb: Arc<dyn DebugCallbackPort>,
}

impl RvcStreamingVoiceConverter {
    pub fn new(base_url: impl Into<String>, manifest: RvcModelManifest) -> Self {
        Self::with_timeout(base_url, manifest, Duration::from_millis(1500))
    }

    pub fn with_timeout(
        base_url: impl Into<String>,
        manifest: RvcModelManifest,
        timeout: Duration,
    ) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            manifest: RwLock::new(manifest),
            debug_cb: Arc::new(NoopDebugCallback),
        }
    }

    pub fn with_debug_callback(mut self, cb: Arc<dyn DebugCallbackPort>) -> Self {
        self.debug_cb = cb;
        self
    }

    pub fn reload_manifest(&self, manifest: RvcModelManifest) {
        if let Ok(mut g) = self.manifest.write() {
            *g = manifest;
        }
    }

    fn resolve_model(&self, voice_type: &str, lang: &str) -> Option<RvcModelEntry> {
        let guard = self.manifest.read().ok()?;
        guard.resolve(voice_type, lang).cloned()
    }

    async fn emit_converted(
        &self,
        npc_id: &str,
        voice_type: &str,
        lang: &str,
        model_name: &str,
        bytes_in: usize,
        bytes_out: usize,
        latency_ms: u64,
        passthrough: bool,
    ) {
        self.debug_cb
            .emit(
                "voice:rvc_chunk_converted",
                json!({
                    "npc_id": npc_id,
                    "voice_type": voice_type,
                    "lang": lang,
                    "model_name": model_name,
                    "chunk_bytes_in": bytes_in,
                    "chunk_bytes_out": bytes_out,
                    "latency_ms": latency_ms,
                    "passthrough": passthrough,
                }),
            )
            .await;
    }
}

#[async_trait]
impl VoiceConverterPort for RvcStreamingVoiceConverter {
    fn is_enabled(&self) -> bool {
        true
    }

    fn endpoint_url(&self) -> Option<&str> {
        Some(&self.base_url)
    }

    async fn convert_pcm_chunk(
        &self,
        npc_id: &str,
        voice_type: &str,
        lang: &str,
        sample_rate: u32,
        pcm16_le: &[u8],
    ) -> DomainResult<Vec<u8>> {
        if pcm16_le.is_empty() {
            return Ok(Vec::new());
        }
        let started = Instant::now();
        let short_lang = if lang.trim().to_ascii_lowercase().starts_with("ru") {
            "ru"
        } else {
            "en"
        };
        let Some(model) = self.resolve_model(voice_type, short_lang) else {
            self.emit_converted(
                npc_id,
                voice_type,
                short_lang,
                "none",
                pcm16_le.len(),
                pcm16_le.len(),
                started.elapsed().as_millis() as u64,
                true,
            )
            .await;
            return Ok(pcm16_le.to_vec());
        };

        let url = format!("{}/convert_pcm", self.base_url);
        let req = self
            .client
            .post(&url)
            .header("Content-Type", "application/octet-stream")
            .header("X-Voice-Type", &model.voice_type)
            .header("X-Lang", short_lang)
            .header("X-Model-Name", &model.model_name)
            .header("X-Pth-Path", &model.pth_path)
            .header("X-Sample-Rate", sample_rate.to_string())
            .header("X-F0-Up-Key", model.f0_up_key.to_string())
            .header("X-Index-Rate", format!("{:.2}", model.effective_index_rate()))
            .body(pcm16_le.to_vec());
        let req = if let Some(idx) = &model.index_path {
            req.header("X-Index-Path", idx)
        } else {
            req
        };

        match req.send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(out) if !out.is_empty() => {
                    let vec = out.to_vec();
                    self.emit_converted(
                        npc_id,
                        &model.voice_type,
                        short_lang,
                        &model.model_name,
                        pcm16_le.len(),
                        vec.len(),
                        started.elapsed().as_millis() as u64,
                        false,
                    )
                    .await;
                    Ok(vec)
                }
                _ => {
                    self.emit_converted(
                        npc_id,
                        &model.voice_type,
                        short_lang,
                        &model.model_name,
                        pcm16_le.len(),
                        pcm16_le.len(),
                        started.elapsed().as_millis() as u64,
                        true,
                    )
                    .await;
                    Ok(pcm16_le.to_vec())
                }
            },
            Err(err) => {
                tracing::warn!(
                    npc_id = %npc_id,
                    voice_type = %model.voice_type,
                    url = %url,
                    error = %err,
                    "RVC convert_pcm unreachable/timed out; falling back to passthrough"
                );
                self.emit_converted(
                    npc_id,
                    &model.voice_type,
                    short_lang,
                    &model.model_name,
                    pcm16_le.len(),
                    pcm16_le.len(),
                    started.elapsed().as_millis() as u64,
                    true,
                )
                .await;
                Ok(pcm16_le.to_vec())
            }
            Ok(resp) => {
                tracing::warn!(
                    npc_id = %npc_id,
                    voice_type = %model.voice_type,
                    status = %resp.status(),
                    "RVC convert_pcm returned non-200; falling back to passthrough"
                );
                self.emit_converted(
                    npc_id,
                    &model.voice_type,
                    short_lang,
                    &model.model_name,
                    pcm16_le.len(),
                    pcm16_le.len(),
                    started.elapsed().as_millis() as u64,
                    true,
                )
                .await;
                Ok(pcm16_le.to_vec())
            }
        }
    }

    async fn convert_wav(
        &self,
        npc_id: &str,
        voice_type: &str,
        lang: &str,
        wav_bytes: &[u8],
    ) -> DomainResult<Vec<u8>> {
        if wav_bytes.len() < 44 {
            return Ok(wav_bytes.to_vec());
        }
        let started = Instant::now();
        let short_lang = if lang.trim().to_ascii_lowercase().starts_with("ru") {
            "ru"
        } else {
            "en"
        };
        let Some(model) = self.resolve_model(voice_type, short_lang) else {
            self.emit_converted(
                npc_id,
                voice_type,
                short_lang,
                "none",
                wav_bytes.len(),
                wav_bytes.len(),
                started.elapsed().as_millis() as u64,
                true,
            )
            .await;
            return Ok(wav_bytes.to_vec());
        };

        let url = format!("{}/convert_wav", self.base_url);
        let req = self
            .client
            .post(&url)
            .header("Content-Type", "audio/wav")
            .header("X-Voice-Type", &model.voice_type)
            .header("X-Lang", short_lang)
            .header("X-Model-Name", &model.model_name)
            .header("X-Pth-Path", &model.pth_path)
            .header("X-F0-Up-Key", model.f0_up_key.to_string())
            .header("X-Index-Rate", format!("{:.2}", model.effective_index_rate()))
            .body(wav_bytes.to_vec());
        let req = if let Some(idx) = &model.index_path {
            req.header("X-Index-Path", idx)
        } else {
            req
        };

        match req.send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(out) if out.len() >= 44 => {
                    let vec = out.to_vec();
                    self.emit_converted(
                        npc_id,
                        &model.voice_type,
                        short_lang,
                        &model.model_name,
                        wav_bytes.len(),
                        vec.len(),
                        started.elapsed().as_millis() as u64,
                        false,
                    )
                    .await;
                    Ok(vec)
                }
                _ => {
                    self.emit_converted(
                        npc_id,
                        &model.voice_type,
                        short_lang,
                        &model.model_name,
                        wav_bytes.len(),
                        wav_bytes.len(),
                        started.elapsed().as_millis() as u64,
                        true,
                    )
                    .await;
                    Ok(wav_bytes.to_vec())
                }
            },
            _ => {
                self.emit_converted(
                    npc_id,
                    &model.voice_type,
                    short_lang,
                    &model.model_name,
                    wav_bytes.len(),
                    wav_bytes.len(),
                    started.elapsed().as_millis() as u64,
                    true,
                )
                .await;
                Ok(wav_bytes.to_vec())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use uuid::Uuid;

    #[derive(Default)]
    struct CaptureCb(Mutex<Vec<(String, serde_json::Value)>>);

    #[async_trait]
    impl DebugCallbackPort for CaptureCb {
        async fn emit(&self, label: &str, payload: serde_json::Value) {
            self.0.lock().unwrap().push((label.to_string(), payload));
        }
    }

    #[tokio::test]
    async fn m42_1_rvc_manifest_scan_convert_pcm_wav_and_passthrough_fallback() {
        // 1. Scan directory with both flat file (en/maleguard.pth+.index) and subdir (ru/malenord/nord.pth)
        let tmp_dir = std::env::temp_dir().join(format!("skyrim_rvc_m42_1_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(tmp_dir.join("en")).unwrap();
        std::fs::create_dir_all(tmp_dir.join("ru").join("malenord")).unwrap();
        std::fs::write(tmp_dir.join("en").join("maleguard.pth"), b"fake_pth_guard").unwrap();
        std::fs::write(tmp_dir.join("en").join("maleguard.index"), b"fake_idx_guard").unwrap();
        std::fs::write(
            tmp_dir.join("ru").join("malenord").join("nord_ru_300e.pth"),
            b"fake_pth_nord_ru",
        )
        .unwrap();

        let manifest = RvcModelManifest::scan_directory(&tmp_dir);
        assert_eq!(manifest.en.len(), 1);
        assert_eq!(manifest.ru.len(), 1);
        assert_eq!(manifest.total_models(), 2);

        // Native RU lookup
        let ru_nord = manifest.resolve("MaleNord", "ru-RU").expect("RU malenord");
        assert_eq!(ru_nord.lang, "ru");
        assert_eq!(ru_nord.model_name, "nord_ru_300e");

        // Cross-lingual EN->RU fallback for MaleGuard
        let ru_guard = manifest.resolve("MaleGuard", "ru-RU").expect("fallback to EN maleguard");
        assert_eq!(ru_guard.lang, "en");
        assert!(ru_guard.index_path.is_some());

        // 2. Spin up local mock RVC HTTP server handling /convert_pcm and /convert_wav
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let body: Vec<u8> = if req.contains("POST /convert_pcm") {
                        assert!(req.to_ascii_lowercase().contains("x-voice-type: maleguard"));
                        vec![0x7Au8; 64]
                    } else {
                        assert!(req.contains("POST /convert_wav"));
                        let mut wav = vec![0u8; 64];
                        wav[0..4].copy_from_slice(b"RIFF");
                        wav[8..12].copy_from_slice(b"WAVE");
                        wav
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                }
            }
        });

        let cb = Arc::new(CaptureCb::default());
        let conv = RvcStreamingVoiceConverter::new(format!("http://{addr}"), manifest.clone())
            .with_debug_callback(cb.clone());

        // PCM chunk conversion
        let pcm_in = vec![0x11u8; 64];
        let pcm_out = conv
            .convert_pcm_chunk("whiterun_guard", "MaleGuard", "ru", 24_000, &pcm_in)
            .await
            .unwrap();
        assert_eq!(pcm_out, vec![0x7Au8; 64]);

        // WAV conversion
        let mut wav_in = vec![0u8; 64];
        wav_in[0..4].copy_from_slice(b"RIFF");
        wav_in[8..12].copy_from_slice(b"WAVE");
        let wav_out = conv
            .convert_wav("whiterun_guard", "MaleGuard", "en", &wav_in)
            .await
            .unwrap();
        assert_eq!(&wav_out[0..4], b"RIFF");
        let _ = server_task.await;

        // 3. Missing VoiceType -> zero-failure passthrough fallback
        let pass_missing = conv
            .convert_pcm_chunk("unknown_npc", "FemaleKhajiit", "ru", 24_000, &pcm_in)
            .await
            .unwrap();
        assert_eq!(pass_missing, pcm_in);

        // 4. Unreachable server -> zero-failure passthrough fallback
        let dead_conv = RvcStreamingVoiceConverter::with_timeout(
            "http://127.0.0.1:1",
            manifest,
            Duration::from_millis(150),
        )
        .with_debug_callback(cb.clone());
        let pass_err = dead_conv
            .convert_pcm_chunk("whiterun_guard", "MaleGuard", "ru", 24_000, &pcm_in)
            .await
            .unwrap();
        assert_eq!(pass_err, pcm_in);

        let events = cb.0.lock().unwrap();
        assert_eq!(events.len(), 4);
        assert!(events.iter().all(|(l, _)| l == "voice:rvc_chunk_converted"));
        assert_eq!(events[0].1["passthrough"], json!(false));
        assert_eq!(events[1].1["passthrough"], json!(false));
        assert_eq!(events[2].1["passthrough"], json!(true));
        assert_eq!(events[3].1["passthrough"], json!(true));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn m43_2_real_rvc_manifest_loads_and_resolves_skyrim_archetypes() {
        let manifest_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("data")
            .join("rvc_models")
            .join("manifest.json");
        let manifest = RvcModelManifest::load(&manifest_path)
            .expect("real data/rvc_models/manifest.json must load cleanly");
        assert!(
            manifest.total_models() >= 3,
            "expected >= 3 real Skyrim RVC models indexed, got {}",
            manifest.total_models()
        );
        for vt in ["MaleGuard", "MaleKhajiit", "FemaleCommander"] {
            let entry = manifest
                .resolve(vt, "ru-RU")
                .unwrap_or_else(|| panic!("expected {vt} to resolve for RU (cross-lingual)"));
            assert!(
                std::path::Path::new(&entry.pth_path).exists(),
                "pth must exist on disk: {}",
                entry.pth_path
            );
            if let Some(idx) = &entry.index_path {
                assert!(
                    std::path::Path::new(idx).exists(),
                    "index must exist on disk: {idx}"
                );
            }
        }
    }

    #[tokio::test]
    async fn m44_1_versioned_rvc_registry_provenance_and_active_switching() {
        let cb = Arc::new(CaptureCb::default());
        let mut manifest = RvcModelManifest::default();

        let mk = |actor: &str, repo: &str, url: &str, pth: &str| RvcModelEntry {
            voice_type: "MaleNord".into(),
            lang: "ru".into(),
            version: String::new(),
            model_name: actor.into(),
            display_name: Some(format!("RU Dubbing: {actor}")),
            actor_name: Some(actor.into()),
            source_repo: Some(repo.into()),
            source_url: Some(url.into()),
            downloaded_at_utc: Some("2026-12-17T19:35:00Z".into()),
            pth_path: pth.into(),
            index_path: None,
            f0_up_key: 0,
            index_rate: 0.65,
        };

        let v1 = manifest
            .register_version_with_callback(
                mk(
                    "Александр Головчанский",
                    "niobures/RVC-Models",
                    "https://huggingface.co/niobures/RVC-Models/resolve/main/golovchansky.pth",
                    "data/rvc_models/ru/malenord/v1/g.pth",
                ),
                true,
                cb.as_ref(),
            )
            .await;
        let v2 = manifest
            .register_version_with_callback(
                mk(
                    "Всеволод Кузнецов",
                    "niobures/RVC-Models",
                    "https://huggingface.co/niobures/RVC-Models/resolve/main/kuznetsov.pth",
                    "data/rvc_models/ru/malenord/v2/k.pth",
                ),
                false,
                cb.as_ref(),
            )
            .await;
        let v3 = manifest
            .register_version_with_callback(
                mk(
                    "Борис Репетур",
                    "niobures/RVC-Models",
                    "https://huggingface.co/niobures/RVC-Models/resolve/main/repetur.pth",
                    "data/rvc_models/ru/malenord/v3/r.pth",
                ),
                true,
                cb.as_ref(),
            )
            .await;

        assert_eq!(v1, "v1");
        assert_eq!(v2, "v2");
        assert_eq!(v3, "v3");
        assert_eq!(manifest.total_versioned_models(), 3);
        assert_eq!(
            manifest.resolve("MaleNord", "ru").unwrap().actor_name.as_deref(),
            Some("Борис Репетур")
        );
        assert_eq!(
            manifest
                .resolve_version("MaleNord", "ru", Some("v2"))
                .unwrap()
                .actor_name
                .as_deref(),
            Some("Всеволод Кузнецов")
        );

        // Round-trip JSON provenance preservation
        let serialized = serde_json::to_string_pretty(&manifest).unwrap();
        let reloaded: RvcModelManifest = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reloaded.versions_ru["malenord"].len(), 3);
        assert_eq!(
            reloaded.versions_ru["malenord"][0].source_repo.as_deref(),
            Some("niobures/RVC-Models")
        );

        let events = cb.0.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|(l, _)| l == "voice:rvc_version_registered"));
    }

    #[tokio::test]
    async fn m45_1_smart_resolver_achieves_100_percent_bsa_and_world_pack_coverage() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let rvc_manifest = RvcModelManifest::load(
            &root.join("data").join("rvc_models").join("manifest.json"),
        )
        .expect("real data/rvc_models/manifest.json must load");

        // 1. All 122 BSA VoiceTypes from data/voice_references/manifest.json
        let vr_raw = std::fs::read_to_string(
            root.join("data").join("voice_references").join("manifest.json"),
        )
        .expect("real voice_references/manifest.json must exist");
        let vr_json: serde_json::Value = serde_json::from_str(&vr_raw).unwrap();
        let bsa_vts: Vec<String> = vr_json["en"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert!(bsa_vts.len() >= 100, "expected 100+ BSA VoiceTypes, got {}", bsa_vts.len());

        let cb = Arc::new(CaptureCb::default());
        let (ru_ex, ru_al, ru_cr, ru_fb, ru_miss) = rvc_manifest
            .audit_coverage_with_callback(&bsa_vts, "ru", cb.as_ref())
            .await;
        assert_eq!(
            ru_miss, 0,
            "RU coverage must be 100% (0 missing), got exact={ru_ex} alias={ru_al} cross={ru_cr} fb={ru_fb} miss={ru_miss}"
        );
        let (en_ex, en_al, en_cr, en_fb, en_miss) = rvc_manifest
            .audit_coverage_with_callback(&bsa_vts, "en", cb.as_ref())
            .await;
        assert_eq!(
            en_miss, 0,
            "EN coverage must be 100% (0 missing), got exact={en_ex} alias={en_al} cross={en_cr} fb={en_fb} miss={en_miss}"
        );

        // 2. All 1,031 NPCs in worlds/skyrim/world_pack.json including fixed Ralof
        let wp_raw = std::fs::read_to_string(
            root.join("worlds").join("skyrim").join("world_pack.json"),
        )
        .expect("world_pack.json must exist");
        let wp_json: serde_json::Value = serde_json::from_str(&wp_raw).unwrap();
        let npcs = wp_json["npcs"].as_array().unwrap();
        assert!(npcs.len() >= 1000, "expected 1000+ NPCs");
        let mut ralof_checked = false;
        let mut npc_vts = Vec::with_capacity(npcs.len());
        for npc in npcs {
            let vid = npc["voice_profile"]["voice_id"]
                .as_str()
                .unwrap_or("malenord");
            if npc["id"].as_str() == Some("0x0002BF9E") {
                assert_eq!(vid, "malenord", "Ralof voice_id must be fixed to malenord");
                ralof_checked = true;
            }
            npc_vts.push(vid.to_string());
        }
        assert!(ralof_checked, "Ralof (0x0002BF9E) must be present in world_pack.json");
        let (_, _, _, _, wp_miss) = rvc_manifest
            .audit_coverage_with_callback(&npc_vts, "ru", cb.as_ref())
            .await;
        assert_eq!(wp_miss, 0, "all 1,031 world_pack NPCs must resolve with 0 passthroughs");

        // 3. Strict gender preservation check
        let (serana_entry, serana_tier) = rvc_manifest
            .resolve_with_tier("DLC1SeranaVoice", "en")
            .expect("Serana must resolve");
        assert!(
            serana_entry.voice_type.contains("female") || serana_entry.voice_type.contains("serana"),
            "Serana must resolve to female voice, got {} ({serana_tier})",
            serana_entry.voice_type
        );

        let events = cb.0.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|(l, _)| l == "voice:rvc_resolve_coverage"));
    }

    #[test]
    fn m46_2_effective_index_rate_defaults_to_075_with_index_and_0_without() {
        let with_idx: RvcModelEntry = serde_json::from_value(json!({
            "voice_type": "maleuniqueulfric",
            "lang": "ru",
            "model_name": "Chonoshvili",
            "pth_path": "Chonoshvili.pth",
            "index_path": "Chonoshvili.index"
        }))
        .unwrap();
        assert!((with_idx.index_rate - 0.75).abs() < 1e-6);
        assert!((with_idx.effective_index_rate() - 0.75).abs() < 1e-6);

        let without_idx: RvcModelEntry = serde_json::from_value(json!({
            "voice_type": "maleuniquetullius",
            "lang": "ru",
            "model_name": "Baranov",
            "pth_path": "Baranov.pth"
        }))
        .unwrap();
        assert_eq!(without_idx.effective_index_rate(), 0.0);
    }
}
