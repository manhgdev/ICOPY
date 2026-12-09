use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};

const BUILTIN_LOCALES: &[(&str, &str)] = &[
    ("en", include_str!("../locales/en.json")),
    ("vi", include_str!("../locales/vi.json")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleInfo {
    pub code: String,
    pub name: String,
}

#[derive(Default, Deserialize, Serialize)]
struct AppConfig {
    #[serde(default)]
    lang: Option<String>,
}

pub struct Catalog {
    locales: BTreeMap<String, HashMap<String, String>>,
    active: String,
    external_dir: Option<PathBuf>,
}

impl Catalog {
    pub fn load(external_dir: Option<&Path>) -> Self {
        let mut locales = BTreeMap::new();
        for (code, raw) in BUILTIN_LOCALES {
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(raw) {
                locales.insert((*code).to_string(), map);
            }
        }
        if let Some(dir) = external_dir {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let code = normalize_code(stem);
                    if code.is_empty() {
                        continue;
                    }
                    if let Ok(raw) = fs::read_to_string(&path) {
                        if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                            locales.insert(code, map);
                        }
                    }
                }
            }
        }
        Self {
            locales,
            active: "en".to_string(),
            external_dir: external_dir.map(Path::to_path_buf),
        }
    }

    pub fn available(&self) -> Vec<LocaleInfo> {
        self.locales
            .iter()
            .map(|(code, map)| LocaleInfo {
                code: code.clone(),
                name: map
                    .get("_meta.name")
                    .cloned()
                    .unwrap_or_else(|| code.clone()),
            })
            .collect()
    }

    pub fn active(&self) -> LocaleInfo {
        let name = self
            .locales
            .get(&self.active)
            .and_then(|map| map.get("_meta.name"))
            .cloned()
            .unwrap_or_else(|| self.active.clone());
        LocaleInfo {
            code: self.active.clone(),
            name,
        }
    }

    pub fn active_strings(&self) -> BTreeMap<String, String> {
        let mut merged = BTreeMap::new();
        if let Some(en) = self.locales.get("en") {
            for (k, v) in en {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(active) = self.locales.get(&self.active) {
            for (k, v) in active {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged
    }

    pub fn external_dir(&self) -> Option<&Path> {
        self.external_dir.as_deref()
    }

    pub fn has_locale(&self, code: &str) -> bool {
        self.locales.contains_key(&normalize_code(code))
    }

    pub fn set_language(&mut self, code: &str) -> Result<LocaleInfo> {
        let normalized = normalize_code(code);
        if self.locales.contains_key(&normalized) {
            self.active = normalized;
            return Ok(self.active());
        }
        if let Some((base, _)) = normalized.split_once('-') {
            if self.locales.contains_key(base) {
                self.active = base.to_string();
                return Ok(self.active());
            }
        }
        let available = self
            .available()
            .into_iter()
            .map(|info| info.code)
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "{}",
            self.format("cli.lang_unknown", &[("code", code), ("available", &available)])
        );
    }

    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.locales
            .get(&self.active)
            .and_then(|map| map.get(key))
            .or_else(|| self.locales.get("en").and_then(|map| map.get(key)))
            .map(String::as_str)
            .unwrap_or(key)
    }

    pub fn format(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let mut output = self.get(key).to_string();
        for (name, value) in vars {
            output = output.replace(&format!("{{{name}}}"), value);
        }
        output
    }

    pub fn keys_for(&self, code: &str) -> Option<Vec<String>> {
        self.locales.get(code).map(|map| {
            let mut keys: Vec<_> = map.keys().cloned().collect();
            keys.sort();
            keys
        })
    }
}

static GLOBAL: OnceLock<RwLock<Catalog>> = OnceLock::new();

fn global() -> &'static RwLock<Catalog> {
    GLOBAL.get_or_init(|| RwLock::new(Catalog::load(None)))
}

pub fn init(data_dir: &Path, cli_override: Option<&str>) -> LocaleInfo {
    let locales_dir = data_dir.join("locales");
    let mut catalog = Catalog::load(Some(&locales_dir));
    let chosen = cli_override
        .map(str::to_string)
        .or_else(|| read_saved_lang(data_dir))
        .or_else(|| std::env::var("ICOPY_LANG").ok())
        .or_else(detect_system_locale);
    if let Some(code) = chosen {
        let _ = catalog.set_language(&code);
    }
    let active = catalog.active();
    *global().write().unwrap() = catalog;
    active
}

pub fn t(key: &str) -> String {
    global().read().unwrap().get(key).to_string()
}

pub fn tf(key: &str, vars: &[(&str, &str)]) -> String {
    global().read().unwrap().format(key, vars)
}

pub fn current() -> LocaleInfo {
    global().read().unwrap().active()
}

pub fn available() -> Vec<LocaleInfo> {
    global().read().unwrap().available()
}

pub fn active_strings() -> BTreeMap<String, String> {
    global().read().unwrap().active_strings()
}

pub fn external_dir() -> PathBuf {
    global()
        .read()
        .unwrap()
        .external_dir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("locales"))
}

pub fn set_language(data_dir: &Path, code: &str) -> Result<LocaleInfo> {
    let info = global().write().unwrap().set_language(code)?;
    write_saved_lang(data_dir, Some(&info.code))?;
    Ok(info)
}

pub fn set_auto(data_dir: &Path) -> Result<LocaleInfo> {
    write_saved_lang(data_dir, None)?;
    let detected = std::env::var("ICOPY_LANG")
        .ok()
        .or_else(detect_system_locale)
        .unwrap_or_else(|| "en".to_string());
    let mut guard = global().write().unwrap();
    if guard.set_language(&detected).is_err() {
        let _ = guard.set_language("en");
    }
    Ok(guard.active())
}

pub fn normalize_code(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_encoding = trimmed.split('.').next().unwrap_or(trimmed);
    let without_variant = without_encoding
        .split('@')
        .next()
        .unwrap_or(without_encoding);
    without_variant
        .replace('_', "-")
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

fn read_saved_lang(data_dir: &Path) -> Option<String> {
    let path = data_dir.join("config.json");
    let raw = fs::read_to_string(path).ok()?;
    let config: AppConfig = serde_json::from_str(&raw).ok()?;
    config.lang.filter(|s| !s.trim().is_empty())
}

fn write_saved_lang(data_dir: &Path, lang: Option<&str>) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join("config.json");
    let mut config: AppConfig = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    config.lang = lang.map(str::to_string);
    let content = serde_json::to_string_pretty(&config)?;
    fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn detect_system_locale() -> Option<String> {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(var) {
            let code = normalize_code(&value);
            if !code.is_empty() && code != "c" && code != "posix" {
                return Some(code);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLocale"])
            .output()
        {
            if output.status.success() {
                let value = String::from_utf8_lossy(&output.stdout);
                let code = normalize_code(&value);
                if !code.is_empty() {
                    return Some(code);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        // On Windows, fallback to env/default if GetUserDefaultLocaleName is not queried.
        if let Ok(value) = std::env::var("ICOPY_LANG") {
            let code = normalize_code(&value);
            if !code.is_empty() {
                return Some(code);
            }
        }
    }
    None
}
