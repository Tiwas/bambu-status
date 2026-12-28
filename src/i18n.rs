use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const EN_JSON: &str = include_str!("../locales/en.json");
const NB_JSON: &str = include_str!("../locales/nb.json");

#[derive(Clone, Debug)]
pub struct I18n {
    current: String,
    locales: BTreeMap<String, BTreeMap<String, String>>,
}

impl I18n {
    pub fn load(language: &str, extra_dirs: &[PathBuf]) -> Self {
        let mut locales = BTreeMap::new();

        if let Ok(en_map) = serde_json::from_str::<BTreeMap<String, String>>(EN_JSON) {
            locales.insert("en".to_string(), en_map);
        }
        if let Ok(nb_map) = serde_json::from_str::<BTreeMap<String, String>>(NB_JSON) {
            locales.insert("nb".to_string(), nb_map);
        }

        // Load external locale JSON files so community translators can drop in e.g. locales/de.json
        for dir in extra_dirs {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("json") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            if let Ok(content) = fs::read_to_string(&path) {
                                if let Ok(map) =
                                    serde_json::from_str::<BTreeMap<String, String>>(&content)
                                {
                                    locales.insert(stem.to_lowercase(), map);
                                }
                            }
                        }
                    }
                }
            }
        }

        let current = if locales.contains_key(language) {
            language.to_string()
        } else {
            "en".to_string()
        };

        Self { current, locales }
    }

    pub fn set_language(&mut self, lang: &str) {
        if self.locales.contains_key(lang) {
            self.current = lang.to_string();
        } else {
            self.current = "en".to_string();
        }
    }

    #[cfg(test)]
    pub fn current_code(&self) -> &str {
        &self.current
    }

    /// Returns `(code, display_name)` pairs sorted by code with `"en"` first.
    pub fn available_languages(&self) -> Vec<(String, String)> {
        let mut list: Vec<(String, String)> = self
            .locales
            .iter()
            .map(|(code, map)| {
                let name = map
                    .get("_language_name")
                    .cloned()
                    .unwrap_or_else(|| code.to_uppercase());
                (code.clone(), name)
            })
            .collect();
        list.sort_by(|a, b| {
            if a.0 == "en" {
                std::cmp::Ordering::Less
            } else if b.0 == "en" {
                std::cmp::Ordering::Greater
            } else {
                a.0.cmp(&b.0)
            }
        });
        list
    }

    /// Translate a key, falling back to English and finally the key itself.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        if let Some(map) = self.locales.get(&self.current) {
            if let Some(val) = map.get(key) {
                return val.as_str();
            }
        }
        if let Some(en) = self.locales.get("en") {
            if let Some(val) = en.get(key) {
                return val.as_str();
            }
        }
        key
    }

    /// Translate with simple `{placeholder}` substitution.
    pub fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let mut s = self.t(key).to_string();
        for (k, v) in vars {
            s = s.replace(&format!("{{{k}}}"), v);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_english_and_norwegian_fallback() {
        let mut i18n = I18n::load("en", &[]);
        assert_eq!(i18n.current_code(), "en");
        assert_eq!(i18n.t("status.running"), "Printing");

        i18n.set_language("nb");
        assert_eq!(i18n.t("status.running"), "Skriver ut");

        // Unknown language falls back to en
        i18n.set_language("zz");
        assert_eq!(i18n.current_code(), "en");
        assert_eq!(i18n.t("status.running"), "Printing");

        // Format substitution
        assert_eq!(
            i18n.tf("notify.hms_body", &[("printer", "H2D"), ("code", "HMS_0300")]),
            "H2D: HMS_0300"
        );
    }
}
