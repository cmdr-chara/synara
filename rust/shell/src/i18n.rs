//! Interface localization: upstream PR #2311 semantics ported to Rust.
//!
//! Keys are upstream's semantic `namespace:key` ids over the same catalog
//! data (exported verbatim from packages/shared/src/locales). Lookup order:
//! resolved locale → English → the key itself, matching upstream's fallback
//! chain. Interpolation uses the i18next `{{var}}` syntax the catalogs use.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

pub const UI_LOCALES: [&str; 17] = [
    "ar", "de", "en", "es", "es-419", "fr", "it", "ja", "ko", "pl", "pt-BR", "ru", "th", "tr",
    "uk", "zh-CN", "zh-TW",
];

static EN_JSON: &str = include_str!("../assets/locales/en.json");
static AR_JSON: &str = include_str!("../assets/locales/ar.json");
static DE_JSON: &str = include_str!("../assets/locales/de.json");
static ES_JSON: &str = include_str!("../assets/locales/es.json");
static ES419_JSON: &str = include_str!("../assets/locales/es-419.json");
static FR_JSON: &str = include_str!("../assets/locales/fr.json");
static IT_JSON: &str = include_str!("../assets/locales/it.json");
static JA_JSON: &str = include_str!("../assets/locales/ja.json");
static KO_JSON: &str = include_str!("../assets/locales/ko.json");
static PL_JSON: &str = include_str!("../assets/locales/pl.json");
static PTBR_JSON: &str = include_str!("../assets/locales/pt-BR.json");
static RU_JSON: &str = include_str!("../assets/locales/ru.json");
static TH_JSON: &str = include_str!("../assets/locales/th.json");
static TR_JSON: &str = include_str!("../assets/locales/tr.json");
static UK_JSON: &str = include_str!("../assets/locales/uk.json");
static ZHCN_JSON: &str = include_str!("../assets/locales/zh-CN.json");
static ZHTW_JSON: &str = include_str!("../assets/locales/zh-TW.json");

fn embedded(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "en" => EN_JSON,
        "ar" => AR_JSON,
        "de" => DE_JSON,
        "es" => ES_JSON,
        "es-419" => ES419_JSON,
        "fr" => FR_JSON,
        "it" => IT_JSON,
        "ja" => JA_JSON,
        "ko" => KO_JSON,
        "pl" => PL_JSON,
        "pt-BR" => PTBR_JSON,
        "ru" => RU_JSON,
        "th" => TH_JSON,
        "tr" => TR_JSON,
        "uk" => UK_JSON,
        "zh-CN" => ZHCN_JSON,
        "zh-TW" => ZHTW_JSON,
        _ => return None,
    })
}

static CATALOGS: LazyLock<RwLock<HashMap<String, HashMap<String, String>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn embedded_extra(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "en" => include_str!("../assets/locales-extra/en.json"),
        "it" => include_str!("../assets/locales-extra/it.json"),
        "de" => include_str!("../assets/locales-extra/de.json"),
        "fr" => include_str!("../assets/locales-extra/fr.json"),
        "es" => include_str!("../assets/locales-extra/es.json"),
        "es-419" => include_str!("../assets/locales-extra/es-419.json"),
        "pt-BR" => include_str!("../assets/locales-extra/pt-BR.json"),
        "pl" => include_str!("../assets/locales-extra/pl.json"),
        "ru" => include_str!("../assets/locales-extra/ru.json"),
        "uk" => include_str!("../assets/locales-extra/uk.json"),
        "ja" => include_str!("../assets/locales-extra/ja.json"),
        "ko" => include_str!("../assets/locales-extra/ko.json"),
        "zh-CN" => include_str!("../assets/locales-extra/zh-CN.json"),
        "zh-TW" => include_str!("../assets/locales-extra/zh-TW.json"),
        "th" => include_str!("../assets/locales-extra/th.json"),
        "tr" => include_str!("../assets/locales-extra/tr.json"),
        "ar" => include_str!("../assets/locales-extra/ar.json"),
        _ => return None,
    })
}

fn catalog(lang: &str) -> HashMap<String, String> {
    if let Some(hit) = CATALOGS.read().ok().and_then(|r| r.get(lang).cloned()) {
        return hit;
    }
    let mut parsed: HashMap<String, String> = embedded(lang)
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default();
    // Shell-specific overlay: strings upstream doesn't carry, authored in
    // tools/gen_extra_locales.py. Overlay wins on key collisions (shell: ns).
    if let Some(extra) = embedded_extra(lang).and_then(|raw| serde_json::from_str::<HashMap<String, String>>(raw).ok()) {
        parsed.extend(extra);
    }
    if let Ok(mut w) = CATALOGS.write() {
        w.insert(lang.to_string(), parsed.clone());
    }
    parsed
}

static PREFERENCE: LazyLock<RwLock<String>> = LazyLock::new(|| RwLock::new("system".to_string()));
static SYSTEM_LANGUAGES: LazyLock<Vec<String>> = LazyLock::new(read_system_languages);

fn read_system_languages() -> Vec<String> {
    // macOS GUI apps do not inherit LANG; the system preference list lives in
    // the global domain. Read it once — milliseconds, one time per process.
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok();
    if let Some(out) = out {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let langs: Vec<String> = text
                .split(|c: char| c == '"' || c == '(' || c == ')' || c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty() && s.chars().any(|c| c.is_ascii_alphabetic()))
                .map(str::to_string)
                .collect();
            if !langs.is_empty() {
                return langs;
            }
        }
    }
    if let Ok(lang) = std::env::var("LANG") {
        if !lang.is_empty() {
            return vec![lang];
        }
    }
    vec!["en".to_string()]
}

/// Upstream resolveUiLocale: exact match, then prefix fallback (it-IT → it),
/// with the Chinese-script special cases.
fn resolve_locale(preference: &str, languages: &[String]) -> String {
    let candidates: Vec<String> = if preference == "system" {
        languages.to_vec()
    } else {
        vec![preference.to_string()]
    };
    for raw in candidates {
        let norm = raw.replace('_', "-");
        if UI_LOCALES.contains(&norm.as_str()) {
            return norm;
        }
        let lower = norm.to_lowercase();
        if lower.starts_with("zh") {
            if lower.contains("hant") || lower.contains("tw") || lower.contains("hk") {
                return "zh-TW".to_string();
            }
            return "zh-CN".to_string();
        }
        let prefix = norm.split('-').next().unwrap_or("en");
        if let Some(hit) = UI_LOCALES.iter().find(|l| **l == prefix) {
            return hit.to_string();
        }
        // es-419 style: any es-* regional falls back to es.
        if let Some(hit) = UI_LOCALES
            .iter()
            .find(|l| l.split('-').next() == Some(prefix))
        {
            return hit.to_string();
        }
    }
    "en".to_string()
}

pub fn set_language_preference(pref: &str) {
    if let Ok(mut w) = PREFERENCE.write() {
        *w = pref.to_string();
    }
}

pub fn language_preference() -> String {
    PREFERENCE
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|_| "system".to_string())
}

pub fn current_locale() -> String {
    resolve_locale(&language_preference(), &SYSTEM_LANGUAGES)
}

fn catalog_get(locale: &str, key: &str) -> Option<String> {
    catalog(locale).get(key).cloned()
}

/// Look up a key in one locale, resolving i18next plural forms: a bare key
/// with only `_one`/`_other` variants present resolves to `_other` (the form
/// the shell's English copy already uses universally).
fn lookup(locale: &str, key: &str) -> Option<String> {
    if let Some(hit) = catalog_get(locale, key) {
        return Some(hit);
    }
    catalog_get(locale, &format!("{key}_other"))
}

fn lookup_plural(locale: &str, key: &str, count: Option<i64>) -> Option<String> {
    if count == Some(1) {
        if let Some(hit) = catalog_get(locale, &format!("{key}_one")) {
            return Some(hit);
        }
    }
    lookup(locale, key)
}

/// Translate a `namespace:key` id. English fallback, then the key itself.
pub fn t(key: &str) -> String {
    let locale = current_locale();
    if locale != "en" {
        if let Some(hit) = lookup(&locale, key) {
            return hit;
        }
    }
    if let Some(hit) = lookup("en", key) {
        return hit;
    }
    key.to_string()
}

/// Translate with `{{var}}` interpolation pairs.
pub fn t_with<K: AsRef<str>, V: std::fmt::Display>(key: &str, vars: &[(K, V)]) -> String {
    let count = vars
        .iter()
        .find_map(|(_, v)| v.to_string().parse::<i64>().ok());
    let locale = current_locale();
    let mut out = if locale != "en" {
        lookup_plural(&locale, key, count)
            .or_else(|| lookup_plural("en", key, count))
    } else {
        lookup_plural("en", key, count)
    }
    .unwrap_or_else(|| key.to_string());
    for (name, value) in vars {
        out = out.replace(&format!("{{{{{}}}}}", name.as_ref()), &value.to_string());
    }
    out
}


static REVERSE_EN: LazyLock<RwLock<Option<HashMap<String, String>>>> = LazyLock::new(|| RwLock::new(None));

fn reverse_en() -> HashMap<String, String> {
    if let Ok(r) = REVERSE_EN.read() {
        if let Some(m) = r.as_ref() {
            return m.clone();
        }
    }
    let mut m = HashMap::new();
    for (k, v) in catalog("en") {
        m.entry(v).or_insert(k);
    }
    if let Ok(mut w) = REVERSE_EN.write() {
        *w = Some(m.clone());
    }
    m
}

/// Translate an English source string when it matches an upstream catalog
/// value verbatim; pass it through unchanged otherwise. Used at render time
/// for text that lives in static tables (shortcut rows, slash commands, nav
/// entries) which cannot call into the runtime catalog directly.
pub fn t_text<S: AsRef<str>>(input: S) -> String {
    let english = input.as_ref();
    if english.len() < 4 || current_locale() == "en" {
        return english.to_string();
    }
    // Reverse lookups hit a once-built index; the read guard is held only for
    // the key copy, not the translation itself.
    let key = {
        if let Ok(r) = REVERSE_EN.read() {
            if let Some(m) = r.as_ref() {
                m.get(english).cloned()
            } else {
                None
            }
        } else {
            None
        }
    }
    .or_else(|| reverse_en().get(english).cloned());
    match key {
        Some(key) => t(&key),
        None => english.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_catalog_loads() {
        let cat = catalog("en");
        assert!(cat.len() > 5000, "expected the full catalog, got {}", cat.len());
    }




    #[test]
    fn unknown_key_returns_the_key() {
        assert_eq!(t("no:such-key-xyz"), "no:such-key-xyz");
    }

    #[test]
    fn locale_resolution_falls_back_to_prefix() {
        assert_eq!(resolve_locale("it", &[]), "it");
        assert_eq!(resolve_locale("it-IT", &[]), "it");
        assert_eq!(resolve_locale("zh-Hans", &[]), "zh-CN");
        assert_eq!(resolve_locale("zh-Hant-TW", &[]), "zh-TW");
        assert_eq!(resolve_locale("es-MX", &[]), "es");
        assert_eq!(resolve_locale("xx", &[]), "en");
        assert_eq!(resolve_locale("system", &["fr-FR".to_string()]), "fr");
    }

    #[test]
    fn translation_and_interpolation() {
        // Single test: the language preference is process-global, so parallel
        // tests mutating it would race.
        set_language_preference("it");
        let cat_en = catalog("en");
        let sample = cat_en
            .keys()
            .find(|k| catalog("it").get(*k).map(|v| v != &cat_en[*k]).unwrap_or(false))
            .cloned();
        if let Some(key) = sample {
            assert_eq!(t(&key), catalog("it")[&key]);
        }
        set_language_preference("en");
        let out = t_with("desktop:quit", &[("app", "Synara")]);
        assert!(out.contains("Synara"), "got: {out}");
        set_language_preference("it");
        let sample2 = cat_en
            .iter()
            .find(|(k, v)| v.len() > 10 && catalog("it").get(*k).map(|i| i != *v).unwrap_or(false))
            .map(|(_, v)| v.clone());
        if let Some(english) = sample2 {
            assert_ne!(t_text(&english), english);
        }
        assert_eq!(t_text("no such english string xyz"), "no such english string xyz");
        assert_eq!(t_text("ab"), "ab");
        // Plural forms: count 1 picks _one when present, otherwise _other.
        set_language_preference("en");
        let cat = catalog("en");
        if let Some(base) = cat
            .keys()
            .filter(|k| k.ends_with("_one"))
            .map(|k| k.trim_end_matches("_one").to_string())
            .find(|base| cat.contains_key(&format!("{base}_other")))
        {
            let one = t_with(&base, &[("count", 1)]);
            let other = t_with(&base, &[("count", 3)]);
            let raw_one = cat[&format!("{base}_one")].clone();
            let raw_other = cat[&format!("{base}_other")].clone();
            // Output is the plural-selected template with vars interpolated.
            assert_eq!(one, raw_one.replace("{{count}}", "1"));
            assert_eq!(other, raw_other.replace("{{count}}", "3"));
            if raw_one != raw_other {
                assert_ne!(one, other);
            }
        }
        set_language_preference("system");
    }
}
