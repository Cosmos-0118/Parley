use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub accounts: BTreeMap<String, AccountState>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AccountState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default = "default_dark")]
    pub dark: bool,
}

fn default_dark() -> bool {
    true
}

impl AppState {
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        let Ok(text) = toml::to_string(self) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("toml.tmp");
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }

    pub fn is_dark(&self, account_id: &str) -> bool {
        self.accounts
            .get(account_id)
            .map(|state| state.dark)
            .unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_state() {
        let mut state = AppState::default();
        state.accounts.insert(
            "personal".into(),
            AccountState {
                x: 120,
                y: 80,
                width: 1100,
                height: 760,
                maximized: false,
                dark: false,
            },
        );
        let serialized = toml::to_string(&state).unwrap();
        let parsed: AppState = toml::from_str(&serialized).unwrap();
        assert!(!parsed.is_dark("personal"));
        assert!(parsed.is_dark("missing"));
        assert_eq!(parsed.accounts["personal"].width, 1100);
    }
}
