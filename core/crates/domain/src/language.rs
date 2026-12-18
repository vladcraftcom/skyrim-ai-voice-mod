use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// Indicates which tier of the 3-tier language resolver produced the active language
/// (Milestone 21, journal#404).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSource {
    /// Explicit override via Dashboard API or `SKYRIM_AI_LANGUAGE` env var.
    Override,
    /// Dynamically auto-detected from the player's spoken (Whisper STT) or typed input.
    DetectedFromPlayer,
    /// Startup fallback from `Skyrim.ini` (`sLanguage`) or OS/env locale.
    StartupFallback,
}

/// Snapshot of the session's active language configuration and resolution state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageState {
    pub override_code: Option<String>,
    pub detected_code: Option<String>,
    pub fallback_code: String,
    pub effective_code: String,
    pub display_name: String,
    pub source: LanguageSource,
}

/// Canonical ISO 639-1 code normalization and human-readable display name for LLM prompts.
pub fn normalize_language_code(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        return None;
    }
    let prefix = trimmed
        .split(['-', '_', '.'])
        .next()
        .unwrap_or(&trimmed)
        .trim();
    let canonical = match prefix {
        "ru" | "rus" | "russian" => "ru",
        "en" | "eng" | "english" => "en",
        "uk" | "ukr" | "ukrainian" => "uk",
        "de" | "deu" | "ger" | "german" => "de",
        "fr" | "fra" | "fre" | "french" => "fr",
        "es" | "spa" | "spanish" => "es",
        "it" | "ita" | "italian" => "it",
        "pl" | "pol" | "polish" => "pl",
        "pt" | "por" | "portuguese" => "pt",
        "ja" | "jpn" | "japanese" => "ja",
        "zh" | "zho" | "chi" | "chinese" => "zh",
        "ko" | "kor" | "korean" => "ko",
        "tr" | "tur" | "turkish" => "tr",
        other if other.len() >= 2 && other.len() <= 3 && other.chars().all(|c| c.is_ascii_alphabetic()) => {
            return Some(other.to_string());
        }
        _ => return None,
    };
    Some(canonical.to_string())
}

/// Maps a normalized ISO 639-1 language code to a human-readable English name for LLM directives.
pub fn language_display_name(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "ru" => "Russian",
        "en" => "English",
        "uk" => "Ukrainian",
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "ko" => "Korean",
        "tr" => "Turkish",
        "ar" => "Arabic",
        "cs" => "Czech",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "no" => "Norwegian",
        "da" => "Danish",
        "fi" => "Finnish",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "el" => "Greek",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "th" => "Thai",
        "vi" => "Vietnamese",
        "id" => "Indonesian",
        "sr" => "Serbian",
        "hr" => "Croatian",
        "sk" => "Slovak",
        "be" => "Belarusian",
        "kk" => "Kazakh",
        "ka" => "Georgian",
        other => return other.to_uppercase(),
    }
    .to_string()
}

/// Lightweight, zero-dependency script & diacritic language detector for player text utterances.
/// Returns `None` for empty/punctuation-only/ambiguous short inputs so we never flip language on noise.
pub fn detect_language_from_text(text: &str) -> Option<&'static str> {
    let mut cyrillic = 0usize;
    let mut ukrainian_markers = 0usize;
    let mut hiragana_katakana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    let mut latin = 0usize;
    let mut german_diacritics = 0usize;
    let mut french_diacritics = 0usize;
    let mut spanish_diacritics = 0usize;
    let mut polish_diacritics = 0usize;

    for ch in text.chars() {
        match ch {
            '\u{0400}'..='\u{04FF}' => {
                cyrillic += 1;
                if matches!(ch, 'і' | 'І' | 'ї' | 'Ї' | 'є' | 'Є' | 'ґ' | 'Ґ') {
                    ukrainian_markers += 1;
                }
            }
            '\u{3040}'..='\u{30FF}' => hiragana_katakana += 1,
            '\u{AC00}'..='\u{D7AF}' => hangul += 1,
            '\u{4E00}'..='\u{9FFF}' => han += 1,
            'a'..='z' | 'A'..='Z' => latin += 1,
            'ä' | 'ö' | 'ü' | 'ß' | 'Ä' | 'Ö' | 'Ü' => {
                latin += 1;
                german_diacritics += 1;
            }
            'é' | 'è' | 'ê' | 'ë' | 'ç' | 'à' | 'ù' | 'ô' | 'î' | 'œ' => {
                latin += 1;
                french_diacritics += 1;
            }
            'ñ' | 'Ñ' | '¡' | '¿' => {
                latin += 1;
                spanish_diacritics += 1;
            }
            'ą' | 'ć' | 'ę' | 'ł' | 'ń' | 'ś' | 'ź' | 'ż' => {
                latin += 1;
                polish_diacritics += 1;
            }
            _ => {}
        }
    }

    if cyrillic >= 2 {
        return if ukrainian_markers > 0 {
            Some("uk")
        } else {
            Some("ru")
        };
    }
    if hiragana_katakana >= 1 {
        return Some("ja");
    }
    if hangul >= 2 {
        return Some("ko");
    }
    if han >= 2 {
        return Some("zh");
    }
    if latin >= 3 {
        if german_diacritics > 0 {
            return Some("de");
        }
        if spanish_diacritics > 0 {
            return Some("es");
        }
        if polish_diacritics > 0 {
            return Some("pl");
        }
        if french_diacritics > 0 {
            return Some("fr");
        }
        let lower = text.to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|w| !w.is_empty())
            .collect();
        if words.iter().any(|w| matches!(*w, "ich" | "und" | "nicht" | "ist" | "hallo" | "danke")) {
            return Some("de");
        }
        if words.iter().any(|w| matches!(*w, "bonjour" | "merci" | "avec" | "pour" | "vous")) {
            return Some("fr");
        }
        if words.iter().any(|w| matches!(*w, "hola" | "gracias" | "como" | "donde" | "buenos")) {
            return Some("es");
        }
        return Some("en");
    }
    None
}

/// Parses `sLanguage=...` from a `Skyrim.ini` file if present.
pub fn parse_skyrim_ini_language(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim().eq_ignore_ascii_case("sLanguage")
        {
            return normalize_language_code(v);
        }
    }
    None
}

/// Detects startup fallback language from `Skyrim.ini` (`sLanguage`) and OS/env locale (`LANG`/`LC_ALL`),
/// defaulting cleanly to `"en"`.
pub fn detect_startup_fallback() -> String {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let ini_path = PathBuf::from(profile)
            .join("Documents")
            .join("My Games")
            .join("Skyrim Special Edition")
            .join("Skyrim.ini");
        if let Ok(raw) = std::fs::read_to_string(ini_path)
            && let Some(code) = parse_skyrim_ini_language(&raw)
        {
            // If Skyrim.ini is explicitly non-English (e.g. RUSSIAN, GERMAN), honor it immediately.
            if code != "en" {
                return code;
            }
        }
    }

    for env_key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(env_key)
            && let Some(code) = normalize_language_code(&val)
        {
            return code;
        }
    }

    "en".to_string()
}

struct LanguageInner {
    override_code: Option<String>,
    detected_code: Option<String>,
    fallback_code: String,
}

/// Thread-safe 3-tier player language tracker shared across all NPC agents, `LlmMemoryExtractor`,
/// `ConsequenceDirector`, and the Dashboard (Milestone 21, journal#404).
///
/// Priority:
/// 1. Explicit override (`SKYRIM_AI_LANGUAGE` env or Dashboard `POST /api/language`).
/// 2. Dynamic auto-detection from player speech (Whisper STT) or text input.
/// 3. Startup fallback (`Skyrim.ini` `sLanguage` / OS locale -> `"en"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedLanguagePrefs {
    #[serde(default)]
    override_code: Option<String>,
    #[serde(default)]
    detected_code: Option<String>,
}

pub struct LanguageTracker {
    inner: Mutex<LanguageInner>,
    persist_path: Option<std::path::PathBuf>,
}

impl Default for LanguageTracker {
    fn default() -> Self {
        Self::new(None, "en".to_string())
    }
}

impl LanguageTracker {
    pub fn new(override_code: Option<String>, fallback_code: String) -> Self {
        let norm_override = override_code
            .as_deref()
            .and_then(normalize_language_code);
        let norm_fallback =
            normalize_language_code(&fallback_code).unwrap_or_else(|| "en".to_string());
        Self {
            inner: Mutex::new(LanguageInner {
                override_code: norm_override,
                detected_code: None,
                fallback_code: norm_fallback,
            }),
            persist_path: None,
        }
    }

    /// Creates a `LanguageTracker` backed by a JSON file on disk so detected/overridden
    /// player language survives sidecar restarts and pre-speech save loads (journal#487).
    pub fn with_persistence_path(
        override_code: Option<String>,
        fallback_code: String,
        path: std::path::PathBuf,
    ) -> Self {
        let mut persisted_override = None;
        let mut persisted_detected = None;
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(prefs) = serde_json::from_str::<PersistedLanguagePrefs>(&raw)
        {
            persisted_override = prefs
                .override_code
                .as_deref()
                .and_then(normalize_language_code);
            persisted_detected = prefs
                .detected_code
                .as_deref()
                .and_then(normalize_language_code);
        }
        let norm_override = override_code
            .as_deref()
            .and_then(normalize_language_code)
            .or(persisted_override);
        let norm_fallback =
            normalize_language_code(&fallback_code).unwrap_or_else(|| "en".to_string());
        Self {
            inner: Mutex::new(LanguageInner {
                override_code: norm_override,
                detected_code: persisted_detected,
                fallback_code: norm_fallback,
            }),
            persist_path: Some(path),
        }
    }

    pub fn from_env() -> Self {
        let override_code = std::env::var("SKYRIM_AI_LANGUAGE")
            .ok()
            .and_then(|v| normalize_language_code(&v));
        let fallback_code = detect_startup_fallback();
        let persist_path = std::env::var("SKYRIM_AI_LANGUAGE_FILE")
            .ok()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("data/player_language.json"));
        Self::with_persistence_path(override_code, fallback_code, persist_path)
    }

    fn save_locked(&self, st: &LanguageInner) {
        let Some(ref path) = self.persist_path else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let prefs = PersistedLanguagePrefs {
            override_code: st.override_code.clone(),
            detected_code: st.detected_code.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&prefs) {
            let _ = std::fs::write(path, json);
        }
    }

    fn snapshot_locked(st: &LanguageInner) -> LanguageState {
        let (effective_code, source) = if let Some(ref ov) = st.override_code {
            (ov.clone(), LanguageSource::Override)
        } else if let Some(ref det) = st.detected_code {
            (det.clone(), LanguageSource::DetectedFromPlayer)
        } else {
            (st.fallback_code.clone(), LanguageSource::StartupFallback)
        };
        let display_name = language_display_name(&effective_code);
        LanguageState {
            override_code: st.override_code.clone(),
            detected_code: st.detected_code.clone(),
            fallback_code: st.fallback_code.clone(),
            effective_code,
            display_name,
            source,
        }
    }

    pub fn effective(&self) -> LanguageState {
        let st = self.inner.lock().unwrap();
        Self::snapshot_locked(&st)
    }

    /// Sets or clears (`None` / `"auto"`) the explicit language override.
    pub fn set_override(&self, raw: Option<&str>) -> LanguageState {
        let mut st = self.inner.lock().unwrap();
        st.override_code = raw.and_then(normalize_language_code);
        self.save_locked(&st);
        Self::snapshot_locked(&st)
    }

    /// Observes a player utterance (with optional Whisper STT language code) and updates
    /// `detected_code`. Returns `Some(new_state)` if the effective language changed.
    pub fn observe_player_input(
        &self,
        text: &str,
        explicit_stt_lang: Option<&str>,
    ) -> Option<LanguageState> {
        let detected = explicit_stt_lang
            .and_then(normalize_language_code)
            .or_else(|| detect_language_from_text(text).map(str::to_string))?;

        let mut st = self.inner.lock().unwrap();
        let before = Self::snapshot_locked(&st);
        st.detected_code = Some(detected);
        self.save_locked(&st);
        let after = Self::snapshot_locked(&st);
        if before.effective_code != after.effective_code || before.source != after.source {
            Some(after)
        } else {
            None
        }
    }

    /// Returns the universal LLM system instruction enforcing the active language across all agents.
    pub fn prompt_directive(&self) -> String {
        let st = self.effective();
        format!(
            "LANGUAGE REQUIREMENT: You MUST write ALL player-facing text (dialogue, inner thoughts, HUD notices, titles, courier letters, quest objectives, and item names/lore) in {} ({}). Never mix English prose into a {} response. If the player directly speaks another language, match the player's language.",
            st.display_name, st.effective_code, st.display_name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m21_1_detects_languages_from_text_accurately() {
        assert_eq!(detect_language_from_text("Привет, Амрен! Как дела в Вайтране?"), Some("ru"));
        assert_eq!(detect_language_from_text("Привіт, як справи в Києві?"), Some("uk"));
        assert_eq!(detect_language_from_text("Hello Amren, how is Whiterun today?"), Some("en"));
        assert_eq!(detect_language_from_text("こんにちは、元気ですか？"), Some("ja"));
        assert_eq!(detect_language_from_text("Hallo, ich suche mein Schwert über den Bergen."), Some("de"));
        assert_eq!(detect_language_from_text("... ??? 123"), None);
    }

    #[test]
    fn m21_1_three_tier_priority_and_prompt_directive() {
        let tracker = LanguageTracker::new(None, "en".into());
        assert_eq!(tracker.effective().effective_code, "en");
        assert_eq!(tracker.effective().source, LanguageSource::StartupFallback);

        // Tier 2: Player speaks Russian -> flips effective language to ru
        let changed = tracker
            .observe_player_input("Привет, Амрен! Где твой меч?", None)
            .expect("language should flip to ru");
        assert_eq!(changed.effective_code, "ru");
        assert_eq!(changed.display_name, "Russian");
        assert_eq!(changed.source, LanguageSource::DetectedFromPlayer);
        assert!(tracker.prompt_directive().contains("Russian (ru)"));

        // Tier 1: Explicit override takes precedence over detected language
        let ov = tracker.set_override(Some("de"));
        assert_eq!(ov.effective_code, "de");
        assert_eq!(ov.source, LanguageSource::Override);
        assert!(tracker.prompt_directive().contains("German (de)"));

        // Resetting override to "auto" restores detected Russian
        let auto = tracker.set_override(Some("auto"));
        assert_eq!(auto.effective_code, "ru");
        assert_eq!(auto.source, LanguageSource::DetectedFromPlayer);
    }

    #[test]
    fn m21_1_parses_skyrim_ini_language() {
        let ini = "[General]\nsLanguage=RUSSIAN\n";
        assert_eq!(parse_skyrim_ini_language(ini).as_deref(), Some("ru"));
        let ini_en = "[General]\nsLanguage=ENGLISH\n";
        assert_eq!(parse_skyrim_ini_language(ini_en).as_deref(), Some("en"));
    }

    #[test]
    fn m24_6_language_tracker_persists_across_restarts() {
        let tmp = std::env::temp_dir().join(format!(
            "skyrim_ai_lang_test_{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        {
            let t1 = LanguageTracker::with_persistence_path(None, "en".into(), tmp.clone());
            assert_eq!(t1.effective().effective_code, "en");
            t1.observe_player_input("Привет, курьер! Что за новости?", None);
            assert_eq!(t1.effective().effective_code, "ru");
        }
        // Simulated sidecar restart loads persisted Russian before any new utterance!
        let t2 = LanguageTracker::with_persistence_path(None, "en".into(), tmp.clone());
        assert_eq!(t2.effective().effective_code, "ru");
        assert_eq!(t2.effective().source, LanguageSource::DetectedFromPlayer);
        let _ = std::fs::remove_file(&tmp);
    }
}
