//! Canonical Tamriel / Skyrim localization glossary and small-model phonetic typo normalizer
//! (M26-2, journal#527, fixes journal#515, cites journal#404).
//!
//! Keeps domain core free of concrete adapter dependencies (P-1): provides deterministic
//! canonical place/faction/race names, concise prompt-injection snippets for non-English sessions,
//! and deterministic post-normalization to repair small-model transliteration errors such as
//! `"Витеррун"` -> `"Вайтран"`, `"Двумеры"` -> `"Двемеры"`, `"Дремура"` -> `"Дремора"`.

/// Result of applying deterministic glossary normalization to a localized string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryNormalizationResult {
    pub text: String,
    pub replacements: usize,
}

/// Canonical `(id, en, ru)` table for Skyrim holds, settlements, and Tamriel provinces.
const LOCATION_GLOSSARY: &[(&str, &str, &str)] = &[
    ("whiterun", "Whiterun", "Вайтран"),
    ("riverwood", "Riverwood", "Ривервуд"),
    ("solitude", "Solitude", "Солитьюд"),
    ("windhelm", "Windhelm", "Виндхельм"),
    ("riften", "Riften", "Рифтен"),
    ("markarth", "Markarth", "Маркарт"),
    ("falkreath", "Falkreath", "Фолкрит"),
    ("morthal", "Morthal", "Морфал"),
    ("dawnstar", "Dawnstar", "Данстар"),
    ("winterhold", "Winterhold", "Винтерхолд"),
    ("ivarstead", "Ivarstead", "Айварстед"),
    ("rorikstead", "Rorikstead", "Рорикстед"),
    ("dragon_bridge", "Dragon Bridge", "Драконий Мост"),
    ("high_hrothgar", "High Hrothgar", "Высокий Хротгар"),
    ("helgen", "Helgen", "Хелген"),
    ("shors_stone", "Shor's Stone", "Камень Шора"),
    ("kynesgrove", "Kynesgrove", "Роща Кин"),
    ("karthwasten", "Karthwasten", "Картвастен"),
    ("raven_rock", "Raven Rock", "Воронья Скала"),
    ("fort_dawnguard", "Fort Dawnguard", "Форт Стражи Рассвета"),
    ("castle_volkihar", "Castle Volkihar", "Замок Волкихар"),
    ("tel_mithryn", "Tel Mithryn", "Тель-Митрин"),
    ("skaal_village", "Skaal Village", "Деревня скаалов"),
    ("darkwater_crossing", "Darkwater Crossing", "Чёрный Брод"),
    ("half_moon_mill", "Half-Moon Mill", "Лесопилка «Полулунная»"),
    ("heartwood_mill", "Heartwood Mill", "Лесопилка «Сердцевина»"),
    ("angas_mill", "Anga's Mill", "Лесопилка Анги"),
    ("mixwater_mill", "Mixwater Mill", "Лесопилка «Смешанная вода»"),
    ("old_hroldan", "Old Hroldan", "Старый Хролдан"),
    ("stonehills", "Stonehills", "Каменные Холмы"),
    ("nightgate_inn", "Nightgate Inn", "Таверна «Ночные ворота»"),
    ("skyrim", "Skyrim", "Скайрим"),
    ("tamriel", "Tamriel", "Тамриэль"),
    ("morrowind", "Morrowind", "Морровинд"),
    ("cyrodiil", "Cyrodiil", "Сиродил"),
    ("hammerfell", "Hammerfell", "Хаммерфелл"),
    ("high_rock", "High Rock", "Хай-Рок"),
    ("daggerfall", "Daggerfall", "Даггерфолл"),
    ("elsweyr", "Elsweyr", "Эльсвейр"),
    ("valenwood", "Valenwood", "Валенвуд"),
    ("summerset", "Summerset", "Саммерсет"),
    ("black_marsh", "Black Marsh", "Чернотопье"),
];

/// Deterministic Russian typo & raw-English repair pairs `(bad, canonical)`,
/// ordered longest-first so multi-word phrases replace before single words.
const RU_NORMALIZATION_RULES: &[(&str, &str)] = &[
    // Multi-word phonetic typos & raw English phrases
    ("Высокий Хрог", "Высокий Хротгар"),
    ("Высокого Хрога", "Высокого Хротгара"),
    ("Высоком Хроге", "Высоком Хротгаре"),
    ("Высокому Хрогу", "Высокому Хротгару"),
    ("High Hrothgar", "Высокий Хротгар"),
    ("Dragon Bridge", "Драконий Мост"),
    ("Shor's Stone", "Камень Шора"),
    ("Raven Rock", "Воронья Скала"),
    ("Fort Dawnguard", "Форт Стражи Рассвета"),
    ("Castle Volkihar", "Замок Волкихар"),
    ("Tel Mithryn", "Тель-Митрин"),
    ("Skaal Village", "Деревня скаалов"),
    ("Darkwater Crossing", "Чёрный Брод"),
    ("Half-Moon Mill", "Лесопилка «Полулунная»"),
    ("Heartwood Mill", "Лесопилка «Сердцевина»"),
    ("Anga's Mill", "Лесопилка Анги"),
    ("Mixwater Mill", "Лесопилка «Смешанная вода»"),
    ("High Rock", "Хай-Рок"),
    ("Black Marsh", "Чернотопье"),
    ("Imperial Legion", "Имперский легион"),
    ("Dark Brotherhood", "Тёмное Братство"),
    ("Thieves Guild", "Гильдия Воров"),
    // Phonetic typos observed from small local LLMs (journal#515)
    ("Витеррун", "Вайтран"),
    ("витеррун", "Вайтран"),
    ("Вайтеррун", "Вайтран"),
    ("Витерран", "Вайтран"),
    ("Уайтран", "Вайтран"),
    ("Уайтран", "Вайтран"),
    ("Ревервуд", "Ривервуд"),
    ("Ривер-Вуд", "Ривервуд"),
    ("Фолкрет", "Фолкрит"),
    ("Фалкрит", "Фолкрит"),
    ("Виндхелм", "Виндхельм"),
    ("Солитуд", "Солитьюд"),
    ("Двумер", "Двемер"),
    ("двумер", "двемер"),
    ("Двеммер", "Двемер"),
    ("двeммер", "двемер"),
    ("Дуэмер", "Двемер"),
    ("Дремур", "Дремор"),
    ("дремур", "дремор"),
    ("Дримор", "Дремор"),
    ("Морроуинд", "Морровинд"),
    ("Муровинд", "Морровинд"),
    ("Сирадиил", "Сиродил"),
    ("Сиродиил", "Сиродил"),
    ("Штормклоук", "Братья Бури"),
    ("Штормклоак", "Братья Бури"),
    ("Драгонсреача", "Драконьего Предела"),
    ("Драгонсреаче", "Драконьем Пределе"),
    ("Драгонсреач", "Драконий Предел"),
    ("Драгонсрайча", "Драконьего Предела"),
    ("Драгонсрайче", "Драконьем Пределе"),
    ("Драгонсрайч", "Драконий Предел"),
    ("Драгонсрича", "Драконьего Предела"),
    ("Драгонсриче", "Драконьем Пределе"),
    ("Драгонсрич", "Драконий Предел"),
    ("Драгосрича", "Драконьего Предела"),
    ("Драгосриче", "Драконьем Пределе"),
    ("Драгосрич", "Драконий Предел"),
    ("Драгонрича", "Драконьего Предела"),
    ("Драгонриче", "Драконьем Пределе"),
    ("Драгонрич", "Драконий Предел"),
    ("драгонсрич", "Драконий Предел"),
    ("драгосрич", "Драконий Предел"),
    ("драгонсреач", "Драконий Предел"),
    ("Джарла", "Ярла"),
    ("Джарлу", "Ярлу"),
    ("Джарл", "Ярл"),
    // Raw English proper nouns leaked into Russian output
    ("Dragonsreach", "Драконий Предел"),
    ("Whiterun", "Вайтран"),
    ("Riverwood", "Ривервуд"),
    ("Solitude", "Солитьюд"),
    ("Windhelm", "Виндхельм"),
    ("Riften", "Рифтен"),
    ("Markarth", "Маркарт"),
    ("Falkreath", "Фолкрит"),
    ("Morthal", "Морфал"),
    ("Dawnstar", "Данстар"),
    ("Winterhold", "Винтерхолд"),
    ("Ivarstead", "Айварстед"),
    ("Rorikstead", "Рорикстед"),
    ("Helgen", "Хелген"),
    ("Kynesgrove", "Роща Кин"),
    ("Karthwasten", "Картвастен"),
    ("Skyrim", "Скайрим"),
    ("Tamriel", "Тамриэль"),
    ("Morrowind", "Морровинд"),
    ("Cyrodiil", "Сиродил"),
    ("Hammerfell", "Хаммерфелл"),
    ("Daggerfall", "Даггерфолл"),
    ("Elsweyr", "Эльсвейр"),
    ("Valenwood", "Валенвуд"),
    ("Summerset", "Саммерсет"),
    ("Dwemer", "Двемеры"),
    ("Dremora", "Дремора"),
    ("Daedra", "Даэдра"),
    ("Stormcloaks", "Братья Бури"),
    ("Thalmor", "Талмор"),
    ("Companions", "Соратники"),
];

/// Returns the canonical localized display name for a Skyrim/Tamriel location ID or English name.
pub fn canonical_location_name(location_id_or_name: &str, lang_code: &str) -> String {
    let trimmed = location_id_or_name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized_id = trimmed.to_ascii_lowercase().replace([' ', '-'], "_");
    let is_ru = lang_code.trim().to_ascii_lowercase().starts_with("ru");
    for &(id, en, ru) in LOCATION_GLOSSARY {
        if normalized_id == id
            || trimmed.eq_ignore_ascii_case(en)
            || trimmed.eq_ignore_ascii_case(ru)
        {
            return if is_ru { ru.to_string() } else { en.to_string() };
        }
    }
    if is_ru {
        normalize_localized_text(trimmed, lang_code).text
    } else {
        trimmed.to_string()
    }
}

/// Returns a concise, high-signal Tamriel glossary snippet to inject into localized LLM prompts.
/// Returns `""` for English sessions so zero extra prompt tokens are spent.
pub fn prompt_glossary_snippet(lang_code: &str) -> &'static str {
    let code = lang_code.trim().to_ascii_lowercase();
    if code.starts_with("ru") {
        "Canonical Russian Tamriel glossary (use EXACT spellings, never invent phonetic transliterations): \
Whiterun=Вайтран, Dragonsreach=Драконий Предел, Jarl=Ярл, Riverwood=Ривервуд, Solitude=Солитьюд, Windhelm=Виндхельм, Riften=Рифтен, \
Markarth=Маркарт, Falkreath=Фолкрит, Morthal=Морфал, Dawnstar=Данстар, Winterhold=Винтерхолд, \
Ivarstead=Айварстед, Rorikstead=Рорикстед, Dragon Bridge=Драконий Мост, High Hrothgar=Высокий Хротгар, \
Helgen=Хелген, Skyrim=Скайрим, Tamriel=Тамриэль, Morrowind=Морровинд, Cyrodiil=Сиродил, \
Dwemer=Двемеры, Dremora=Дремора, Daedra=Даэдра, Stormcloaks=Братья Бури, Imperial Legion=Имперский легион, \
Thalmor=Талмор, Companions=Соратники."
    } else {
        ""
    }
}

/// Deterministically normalizes known small-model phonetic typos and raw English proper nouns
/// in localized output text.
pub fn normalize_localized_text(text: &str, lang_code: &str) -> GlossaryNormalizationResult {
    let code = lang_code.trim().to_ascii_lowercase();
    if !code.starts_with("ru") || text.is_empty() {
        return GlossaryNormalizationResult {
            text: text.to_string(),
            replacements: 0,
        };
    }
    let mut out = text.to_string();
    let mut replacements = 0usize;
    for &(bad, good) in RU_NORMALIZATION_RULES {
        if out.contains(bad) {
            let count = out.matches(bad).count();
            out = out.replace(bad, good);
            replacements += count;
        }
    }
    GlossaryNormalizationResult {
        text: out,
        replacements,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_location_maps_skyrim_holds_and_provinces() {
        assert_eq!(canonical_location_name("whiterun", "ru"), "Вайтран");
        assert_eq!(canonical_location_name("Whiterun", "ru"), "Вайтран");
        assert_eq!(canonical_location_name("high_hrothgar", "ru"), "Высокий Хротгар");
        assert_eq!(canonical_location_name("Falkreath", "ru"), "Фолкрит");
        assert_eq!(canonical_location_name("Morrowind", "ru"), "Морровинд");
        assert_eq!(canonical_location_name("high_hrothgar", "en"), "High Hrothgar");
        assert_eq!(canonical_location_name("whiterun", "en"), "Whiterun");
    }

    #[test]
    fn normalizer_repairs_small_model_phonetic_typos() {
        let res = normalize_localized_text(
            "В районе Витерруна заметили Двумеров и Дремуру возле Высокого Хрога.",
            "ru",
        );
        assert_eq!(
            res.text,
            "В районе Вайтрана заметили Двемеров и Дремору возле Высокого Хротгара."
        );
        assert_eq!(res.replacements, 4);

        let raw_en = normalize_localized_text(
            "Тревога в Whiterun: Stormcloaks идут на High Hrothgar!",
            "ru",
        );
        assert_eq!(
            raw_en.text,
            "Тревога в Вайтран: Братья Бури идут на Высокий Хротгар!"
        );
        assert_eq!(raw_en.replacements, 3);
    }

    #[test]
    fn prompt_glossary_snippet_injects_for_ru_and_is_empty_for_en() {
        let ru = prompt_glossary_snippet("ru");
        assert!(ru.contains("Whiterun=Вайтран"));
        assert!(ru.contains("Dragonsreach=Драконий Предел"));
        assert!(ru.contains("Jarl=Ярл"));
        assert!(ru.contains("Dwemer=Двемеры"));
        assert!(ru.contains("High Hrothgar=Высокий Хротгар"));
        assert!(prompt_glossary_snippet("en").is_empty());

        let dr = normalize_localized_text(
            "По приказу Джарла убери мусор в зале Драгонсреача.",
            "ru",
        );
        assert_eq!(
            dr.text,
            "По приказу Ярла убери мусор в зале Драконьего Предела."
        );
    }
}
