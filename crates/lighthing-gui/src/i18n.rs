use std::collections::HashMap;
use std::fs;
use std::path::Path;

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

use crate::config::AppConfig;

const EN_US_JSON: &str = include_str!("../locales/en-US.json");
const ZH_CN_JSON: &str = include_str!("../locales/zh-CN.json");

#[derive(Clone)]
pub struct I18n {
    #[allow(dead_code)]
    lang: String,
    fallback: HashMap<String, String>,
    active: HashMap<String, String>,
}

pub fn detect_system_locale() -> &'static str {
    let langid = unsafe { GetUserDefaultUILanguage() };
    let primary = langid & 0x03FF;
    if primary == 0x04 {
        "zh-CN"
    } else {
        "en-US"
    }
}

pub fn normalize_locale_tag(pref: &str) -> String {
    let t = pref.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("system") {
        return detect_system_locale().to_string();
    }
    let low = t.to_ascii_lowercase().replace('_', "-");
    if low == "zh" || low == "zh-cn" || low == "zh-hans" || low == "zh-sg" {
        return String::from("zh-CN");
    }
    if low == "en" || low == "en-us" || low == "en-gb" {
        return String::from("en-US");
    }
    t.to_string()
}

fn parse_catalog(raw: &str) -> HashMap<String, String> {
    serde_json::from_str::<HashMap<String, String>>(raw).unwrap_or_default()
}

impl I18n {
    pub fn load(pref: &str) -> Self {
        Self::load_with_dir(pref, &AppConfig::config_dir())
    }

    pub fn load_with_dir(pref: &str, cfg_dir: &Path) -> Self {
        let lang = normalize_locale_tag(pref);
        let fallback = parse_catalog(EN_US_JSON);
        let mut active = if lang == "zh-CN" {
            parse_catalog(ZH_CN_JSON)
        } else if lang == "en-US" {
            fallback.clone()
        } else {
            let mut m = fallback.clone();
            if lang.to_ascii_lowercase().starts_with("zh") {
                for (k, v) in parse_catalog(ZH_CN_JSON) {
                    m.insert(k, v);
                }
            }
            m
        };

        // Allow drop-in external overrides/translations in %LOCALAPPDATA%\Lighthing\locales\<tag>.json
        let safe_tag = !lang.is_empty()
            && lang.len() <= 32
            && lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if safe_tag {
            let ext_path = cfg_dir.join("locales").join(format!("{lang}.json"));
            if let Ok(text) = fs::read_to_string(&ext_path) {
                if let Ok(overlay) = serde_json::from_str::<HashMap<String, String>>(&text) {
                    for (k, v) in overlay {
                        active.insert(k, v);
                    }
                }
            }
        }

        Self {
            lang,
            fallback,
            active,
        }
    }

    #[allow(dead_code)]
    pub fn lang_code(&self) -> &str {
        &self.lang
    }

    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.active
            .get(key)
            .or_else(|| self.fallback.get(key))
            .map(String::as_str)
            .unwrap_or(key)
    }

    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut s = self.t(key).to_string();
        for (name, val) in args {
            let pat = format!("{{{name}}}");
            s = s.replace(&pat, val);
        }
        s
    }

    pub fn filter_name(&self, idx: usize) -> &str {
        const KEYS: [&str; 11] = [
            "filter.everything",
            "filter.folder",
            "filter.files",
            "filter.audio",
            "filter.compressed",
            "filter.document",
            "filter.executable",
            "filter.image",
            "filter.video",
            "filter.code_eda",
            "filter.application",
        ];
        KEYS.get(idx).map(|k| self.t(k)).unwrap_or("All")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(s: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' {
                if let Some(rel) = s[i + 1..].find('}') {
                    out.insert(s[i + 1..i + 1 + rel].to_string());
                    i += rel + 2;
                    continue;
                }
            }
            i += 1;
        }
        out
    }

    #[test]
    fn i18n_catalog_completeness() {
        let en: HashMap<String, String> = serde_json::from_str(EN_US_JSON).unwrap();
        let zh: HashMap<String, String> = serde_json::from_str(ZH_CN_JSON).unwrap();
        let en_keys: BTreeSet<&String> = en.keys().collect();
        let zh_keys: BTreeSet<&String> = zh.keys().collect();
        assert_eq!(en_keys, zh_keys, "en-US and zh-CN keys must match identically");

        for (k, en_v) in &en {
            let zh_v = &zh[k];
            assert_eq!(
                extract_placeholders(en_v),
                extract_placeholders(zh_v),
                "Placeholder mismatch for key {k}"
            );
        }
    }

    #[test]
    fn i18n_fallback_and_template() {
        let dir = std::env::temp_dir().join("lighthing_i18n_test");
        let _ = fs::remove_dir_all(&dir);
        let loc_dir = dir.join("locales");
        fs::create_dir_all(&loc_dir).unwrap();
        fs::write(
            loc_dir.join("ja-JP.json"),
            r#"{"menu.file": "ファイル(&F)"}"#,
        )
        .unwrap();

        let loc = I18n::load_with_dir("ja-JP", &dir);
        assert_eq!(loc.lang_code(), "ja-JP");
        assert_eq!(loc.t("menu.file"), "ファイル(&F)");
        assert_eq!(loc.t("menu.edit"), "&Edit");
        assert_eq!(loc.t("missing.key"), "missing.key");
        assert_eq!(
            loc.tf("status.ram", &[("mib", "18.3")]),
            "RAM 18.3M"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_names_all_folder_file() {
        let dir = std::env::temp_dir().join("lighthing_i18n_filters_test");
        let _ = fs::remove_dir_all(&dir);

        let en = I18n::load_with_dir("en-US", &dir);
        assert_eq!(en.filter_name(0), "All");
        assert_eq!(en.filter_name(1), "Folder");
        assert_eq!(en.filter_name(2), "File");
        assert_eq!(en.filter_name(10), "APP (Application)");
        assert_eq!(en.filter_name(99), "All");

        let zh = I18n::load_with_dir("zh-CN", &dir);
        assert_eq!(zh.filter_name(0), "全部 (All)");
        assert_eq!(zh.filter_name(1), "文件夹 (Folder)");
        assert_eq!(zh.filter_name(2), "文件 (File)");
        assert_eq!(zh.filter_name(10), "APP (应用)");

        // Path-traversal locale tag must not read outside locales directory
        let evil_dir = std::env::temp_dir().join("lighthing_i18n_traversal_test");
        let _ = fs::remove_dir_all(&evil_dir);
        fs::create_dir_all(evil_dir.join("locales")).unwrap();
        fs::write(evil_dir.join("secret.json"), r#"{"menu.file": "HIJACKED"}"#).unwrap();
        let trav = I18n::load_with_dir(r"..\secret", &evil_dir);
        assert_eq!(trav.t("menu.file"), "&File");

        let _ = fs::remove_dir_all(&evil_dir);
        let _ = fs::remove_dir_all(&dir);
    }
}
