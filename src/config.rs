use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const WHATSAPP_URL: &str = "https://web.whatsapp.com/";

pub const DEFAULT_CONFIG: &str = r#"# Parley — lightweight WhatsApp Web shell.
# One [[account]] is one WhatsApp number: its own window, tray item, and
# WebView2 profile under profiles\<id>. Restart Parley after editing this file.
# A second number is another [[account]] block. Give accounts that use different
# proxies different ids (they already have separate profile folders).

start_in_tray = false

# Global shortcut. Modifiers: ctrl, shift, alt, win.
hotkey = "ctrl+shift+w"

# Blur (or dim with privacy_style = "veil" for zero GPU cost) the chat list
# when this window is not the foreground window.
blur_previews_when_unfocused = true
privacy_style = "blur"

# backdrop-filter is a common cause of scroll stutter on WhatsApp Web.
strip_backdrop_blur = true

# Optional delayed working-set trim (seconds) while hidden. 0 disables it so
# waking is instant and avoids unnecessary pagefile writes; set e.g. 90 on
# low-RAM (<= 8 GB) machines.
trim_working_set_secs = 0

# Optional V8 old-space heap cap in MiB (0 = Chromium default, >= 512 if set).
max_js_heap_mb = 0

# Hide these controls from WhatsApp Web's navigation rail. "Status", "Channels",
# "Communities", and "Meta AI" match WhatsApp's internal icon names and unread
# badges too, so they remove the entire tab slot cleanly in any UI language.
# Any other entry matches the control's aria-label or title (case-insensitive).
hide_ui = ["Status", "Channels", "Communities", "Meta AI"]

# Dropped in the WebView2 process, before the socket opens.
# * A value containing :// matches the start of the URL (and its http twin).
# * A bare host matches that host and its subdomains.
# Leave media, login, and websocket hosts off this list.
block_urls = [
  "https://crashlogs.whatsapp.net/",
  "https://graph.facebook.com/",
  "https://pixel.facebook.com/",
  "https://an.facebook.com/",
  "https://analytics.facebook.com/",
  "https://connect.facebook.net/",
  "https://www.facebook.com/tr",
]

[[account]]
id = "personal"
label = "Personal"
# proxy = "http://127.0.0.1:8080"
# proxy = "socks5://127.0.0.1:9050"
"#;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub start_in_tray: bool,
    pub hotkey: String,
    pub blur_previews_when_unfocused: bool,
    pub privacy_style: String,
    pub strip_backdrop_blur: bool,
    pub trim_working_set_secs: u64,
    pub max_js_heap_mb: u32,
    pub hide_ui: Vec<String>,
    pub block_urls: Vec<String>,
    pub account: Vec<Account>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Account {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub proxy: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            start_in_tray: false,
            hotkey: "ctrl+shift+w".into(),
            blur_previews_when_unfocused: true,
            privacy_style: "blur".into(),
            strip_backdrop_blur: true,
            trim_working_set_secs: 0,
            max_js_heap_mb: 0,
            hide_ui: vec![
                "Status".into(),
                "Channels".into(),
                "Communities".into(),
                "Meta AI".into(),
            ],
            block_urls: vec![
                "https://crashlogs.whatsapp.net/".into(),
                "https://graph.facebook.com/".into(),
                "https://pixel.facebook.com/".into(),
                "https://an.facebook.com/".into(),
                "https://analytics.facebook.com/".into(),
                "https://connect.facebook.net/".into(),
                "https://www.facebook.com/tr".into(),
            ],
            account: vec![Account {
                id: "personal".into(),
                label: "Personal".into(),
                proxy: None,
            }],
        }
    }
}
const LEGACY_HIDE_UI_BLOCK: &str = r#"# Hide these controls. "Channels" and "Communities" also match WhatsApp's
# internal icon names, so they work in any UI language. Any other entry must
# match the control's aria-label or title exactly (case-insensitive).
hide_ui = ["Channels", "Communities"]"#;

const CURRENT_HIDE_UI_BLOCK: &str = r#"# Hide these controls from WhatsApp Web's navigation rail. "Status", "Channels",
# "Communities", and "Meta AI" match WhatsApp's internal icon names and unread
# badges too, so they remove the entire tab slot cleanly in any UI language.
# Any other entry matches the control's aria-label or title (case-insensitive).
hide_ui = ["Status", "Channels", "Communities", "Meta AI"]"#;

pub fn load(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::write(path, DEFAULT_CONFIG).map_err(|err| err.to_string())?;
    }

    let mut text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    if let Some(upgraded) = migrate_legacy_hide_ui(&text) {
        let _ = fs::write(path, &upgraded);
        text = upgraded;
    }
    let mut config: Config =
        toml::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))?;

    if config.account.is_empty() {
        config.account = Config::default().account;
    }

    let mut seen = Vec::new();
    for account in &config.account {
        validate_id(&account.id)?;
        if account.label.trim().is_empty() {
            return Err(format!("account '{}' needs a label", account.id));
        }
        if let Some(proxy) = account.proxy.as_deref() {
            parse_proxy(proxy)?;
        }
        if seen.iter().any(|id: &String| id == &account.id) {
            return Err(format!("duplicate account id '{}'", account.id));
        }
        seen.push(account.id.clone());
    }

    config.block_urls = config
        .block_urls
        .iter()
        .map(|rule| rule.trim().to_ascii_lowercase())
        .filter(|rule| !rule.is_empty())
        .collect();

    Ok(config)
}

fn migrate_legacy_hide_ui(text: &str) -> Option<String> {
    if text.contains(LEGACY_HIDE_UI_BLOCK) {
        return Some(text.replacen(LEGACY_HIDE_UI_BLOCK, CURRENT_HIDE_UI_BLOCK, 1));
    }
    let legacy_crlf = LEGACY_HIDE_UI_BLOCK.replace('\n', "\r\n");
    if text.contains(&legacy_crlf) {
        let current_crlf = CURRENT_HIDE_UI_BLOCK.replace('\n', "\r\n");
        return Some(text.replacen(&legacy_crlf, &current_crlf, 1));
    }
    None
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("config.toml")
}

fn validate_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "account id '{id}' must be 1..=64 letters, digits, '-' or '_'"
        ))
    }
}

/// `http://host:port` or `socks5://host:port`.
pub fn parse_proxy(raw: &str) -> Result<ParsedProxy, String> {
    let raw = raw.trim();
    let (scheme, rest) = if let Some(rest) = raw.strip_prefix("socks5://") {
        ("socks5", rest)
    } else if let Some(rest) = raw.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err(format!(
            "proxy '{raw}' must start with http:// or socks5://"
        ));
    };

    let (host, port) = rest
        .rsplit_once(':')
        .ok_or_else(|| format!("proxy '{raw}' needs a port"))?;
    if host.is_empty()
        || host.contains(char::is_whitespace)
        || host.contains('"')
        || !port.chars().all(|ch| ch.is_ascii_digit())
        || port.is_empty()
    {
        return Err(format!("proxy '{raw}' has a bad host or port"));
    }

    Ok(ParsedProxy {
        scheme: scheme.to_string(),
        host: host.to_string(),
        port: port.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedProxy {
    pub scheme: String,
    pub host: String,
    pub port: String,
}

impl ParsedProxy {
    pub fn env_key(proxy: &Option<Self>) -> String {
        let Some(proxy) = proxy else {
            return "direct".into();
        };
        let mut key = format!("{}_{}_{}", proxy.scheme, proxy.host, proxy.port);
        key.retain(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.');
        if key.is_empty() {
            "proxy".into()
        } else {
            key
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_config_loads() {
        let config: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        assert_eq!(config.account.len(), 1);
        assert_eq!(config.account[0].id, "personal");
        assert!(config.strip_backdrop_blur);
        assert!(!config.block_urls.is_empty());
        assert_eq!(
            config.hide_ui,
            vec!["Status", "Channels", "Communities", "Meta AI"]
        );
    }

    #[test]
    fn migrates_untouched_legacy_hide_ui_once() {
        let legacy = format!("start_in_tray = false\n\n{LEGACY_HIDE_UI_BLOCK}\n");
        let upgraded = migrate_legacy_hide_ui(&legacy).expect("legacy block should migrate");
        assert!(upgraded.contains(r#"hide_ui = ["Status", "Channels", "Communities", "Meta AI"]"#));
        // Already migrated or customized configs are left untouched.
        assert!(migrate_legacy_hide_ui(&upgraded).is_none());
        let custom = "# Custom comment\nhide_ui = [\"Channels\", \"Communities\"]\n";
        assert!(migrate_legacy_hide_ui(custom).is_none());
    }

    #[test]
    fn proxy_forms() {
        let http = parse_proxy("http://127.0.0.1:8080").unwrap();
        assert_eq!(http.scheme, "http");
        assert_eq!(http.port, "8080");
        assert!(parse_proxy("socks5://localhost:9050").is_ok());
        assert!(parse_proxy("direct").is_err());
    }
}
