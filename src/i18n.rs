//! Tiny translation layer. Strings live in `locales/<lang>.json` (embedded at compile time).
//! Missing keys fall back to English, then to the key itself.

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    Fr,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::Fr];

    pub fn label(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "Français",
        }
    }

    /// Pick French when the OS locale is French, English otherwise.
    pub fn detect() -> Lang {
        let vars = ["LC_ALL", "LC_MESSAGES", "LANG"];
        let from_env = vars.iter().find_map(|v| std::env::var(v).ok());
        let locale = from_env.or_else(windows_locale).unwrap_or_default();
        if locale.to_lowercase().starts_with("fr") {
            Lang::Fr
        } else {
            Lang::En
        }
    }
}

#[cfg(windows)]
fn windows_locale() -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Control Panel\\International")
        .ok()?;
    key.get_value::<String, _>("LocaleName").ok()
}

#[cfg(not(windows))]
fn windows_locale() -> Option<String> {
    None
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

type Table = HashMap<String, String>;

fn parse(s: &str) -> Table {
    serde_json::from_str(s).expect("invalid locale file")
}

static EN: Lazy<Table> = Lazy::new(|| parse(include_str!("../locales/en.json")));
static FR: Lazy<Table> = Lazy::new(|| parse(include_str!("../locales/fr.json")));

pub fn set_lang(l: Lang) {
    CURRENT.store(l as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::Fr,
        _ => Lang::En,
    }
}

/// Translate a key.
pub fn t(key: &str) -> String {
    let table: &Table = match lang() {
        Lang::En => &EN,
        Lang::Fr => &FR,
    };
    table
        .get(key)
        .or_else(|| EN.get(key))
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

/// Translate a key and replace `{name}` placeholders.
pub fn tf(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut s = t(key);
    for (k, v) in args {
        s = s.replace(&format!("{{{k}}}"), &v.to_string());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_have_same_keys() {
        let missing: Vec<_> = EN.keys().filter(|k| !FR.contains_key(*k)).collect();
        assert!(missing.is_empty(), "missing in fr.json: {missing:?}");
        let extra: Vec<_> = FR.keys().filter(|k| !EN.contains_key(*k)).collect();
        assert!(extra.is_empty(), "missing in en.json: {extra:?}");
    }
}
