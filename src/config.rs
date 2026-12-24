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

# Dim ("veil", zero GPU cost) or blur ("blur") the chat list when this window
# is not the foreground window.
blur_previews_when_unfocused = true
privacy_style = "veil"

# backdrop-filter is a common cause of scroll stutter on WhatsApp Web.
strip_backdrop_blur = true

# Force the hidden WhatsApp renderer out of RAM this many seconds after hiding.
# 0 (default) disables it: a trimmed window lags until it has paged back in.
trim_working_set_secs = 0

# V8 old-space heap cap in MiB (0 = Chromium default, otherwise >= 256).
max_js_heap_mb = 512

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
  "https://dit.whatsapp.net/",
  "https://graph.facebook.com/",
  "https://pixel.facebook.com/",
  "https://an.facebook.com/",
  "https://analytics.facebook.com/",
  "https://connect.facebook.net/",
  "https://www.facebook.com/tr",
  "https://events.data.microsoft.com/",
  "https://self.events.data.microsoft.com/",
  "https://browser.events.data.msn.com/",
  "https://nav.smartscreen.microsoft.com/",
  "https://edge.microsoft.com/",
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
            privacy_style: "veil".into(),
            strip_backdrop_blur: true,
            trim_working_set_secs: 0,
            max_js_heap_mb: 512,
            hide_ui: vec![
                "Status".into(),
                "Channels".into(),
                "Communities".into(),
                "Meta AI".into(),
            ],
            block_urls: vec![
                "https://crashlogs.whatsapp.net/".into(),
                "https://dit.whatsapp.net/".into(),
                "https://graph.facebook.com/".into(),
                "https://pixel.facebook.com/".into(),
                "https://an.facebook.com/".into(),
                "https://analytics.facebook.com/".into(),
                "https://connect.facebook.net/".into(),
                "https://www.facebook.com/tr".into(),
                "https://events.data.microsoft.com/".into(),
                "https://self.events.data.microsoft.com/".into(),
                "https://browser.events.data.msn.com/".into(),
                "https://nav.smartscreen.microsoft.com/".into(),
                "https://edge.microsoft.com/".into(),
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

/// The v0.4 memory block, which trimmed the hidden renderer by default.
const TRIMMING_MEMORY_BLOCK: &str = r#"# Delayed working-set trim (seconds) of the hidden WhatsApp renderer. 0 disables
# it (wake is then marginally faster).
trim_working_set_secs = 90

# V8 old-space heap cap in MiB (0 = Chromium default, otherwise >= 256).
max_js_heap_mb = 512"#;

const CURRENT_MEMORY_BLOCK: &str = r#"# Force the hidden WhatsApp renderer out of RAM this many seconds after hiding.
# 0 (default) disables it: a trimmed window lags until it has paged back in.
trim_working_set_secs = 0

# V8 old-space heap cap in MiB (0 = Chromium default, otherwise >= 256).
max_js_heap_mb = 512"#;

/// Verbatim default blocks written by older releases, paired with their
/// current replacement. Only an UNEDITED legacy block is rewritten, so a user's
/// own choices (including a changed value or comment) are never overwritten.
const LEGACY_DEFAULT_BLOCKS: &[(&str, &str)] = &[
    (LEGACY_HIDE_UI_BLOCK, CURRENT_HIDE_UI_BLOCK),
    (
        r#"# Blur (or dim with privacy_style = "veil" for zero GPU cost) the chat list
# when this window is not the foreground window.
blur_previews_when_unfocused = true
privacy_style = "blur""#,
        r#"# Dim ("veil", zero GPU cost) or blur ("blur") the chat list when this window
# is not the foreground window.
blur_previews_when_unfocused = true
privacy_style = "veil""#,
    ),
    (
        r#"# Optional delayed working-set trim (seconds) while hidden. 0 disables it so
# waking is instant and avoids unnecessary pagefile writes; set e.g. 90 on
# low-RAM (<= 8 GB) machines.
trim_working_set_secs = 0

# Optional V8 old-space heap cap in MiB (0 = Chromium default, >= 512 if set).
max_js_heap_mb = 0"#,
        CURRENT_MEMORY_BLOCK,
    ),
    (TRIMMING_MEMORY_BLOCK, CURRENT_MEMORY_BLOCK),
    (
        r#"block_urls = [
  "https://crashlogs.whatsapp.net/",
  "https://graph.facebook.com/",
  "https://pixel.facebook.com/",
  "https://an.facebook.com/",
  "https://analytics.facebook.com/",
  "https://connect.facebook.net/",
  "https://www.facebook.com/tr",
]"#,
        r#"block_urls = [
  "https://crashlogs.whatsapp.net/",
  "https://dit.whatsapp.net/",
  "https://graph.facebook.com/",
  "https://pixel.facebook.com/",
  "https://an.facebook.com/",
  "https://analytics.facebook.com/",
  "https://connect.facebook.net/",
  "https://www.facebook.com/tr",
  "https://events.data.microsoft.com/",
  "https://self.events.data.microsoft.com/",
  "https://browser.events.data.msn.com/",
  "https://nav.smartscreen.microsoft.com/",
  "https://edge.microsoft.com/",
]"#,
    ),
];

pub fn load(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::write(path, DEFAULT_CONFIG).map_err(|err| err.to_string())?;
    }

    let mut text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    if let Some(upgraded) = migrate_legacy_defaults(&text) {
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

/// Replaces `legacy` with `current` when the block sits on its own lines (it
/// must end at a line break or EOF, so `privacy_style = "blur" # mine` is a
/// user edit and is never touched).
fn replace_whole_lines(text: &str, legacy: &str, current: &str) -> Option<String> {
    let (start, _) = text.match_indices(legacy).find(|(at, _)| {
        let rest = &text[at + legacy.len()..];
        rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n")
    })?;
    let mut out = String::with_capacity(text.len() + current.len());
    out.push_str(&text[..start]);
    out.push_str(current);
    out.push_str(&text[start + legacy.len()..]);
    Some(out)
}

/// Rewrites every untouched legacy default block (LF or CRLF); `None` if the
/// file has none.
fn migrate_legacy_defaults(text: &str) -> Option<String> {
    let mut out = text.to_string();
    let mut changed = false;
    for (legacy, current) in LEGACY_DEFAULT_BLOCKS {
        let lf = replace_whole_lines(&out, legacy, current);
        let upgraded = lf.or_else(|| {
            replace_whole_lines(
                &out,
                &legacy.replace('\n', "\r\n"),
                &current.replace('\n', "\r\n"),
            )
        });
        if let Some(upgraded) = upgraded {
            out = upgraded;
            changed = true;
        }
    }
    changed.then_some(out)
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
        let upgraded = migrate_legacy_defaults(&legacy).expect("legacy block should migrate");
        assert!(upgraded.contains(r#"hide_ui = ["Status", "Channels", "Communities", "Meta AI"]"#));
        // Already migrated or customized configs are left untouched.
        assert!(migrate_legacy_defaults(&upgraded).is_none());
        let custom = "# Custom comment\nhide_ui = [\"Channels\", \"Communities\"]\n";
        assert!(migrate_legacy_defaults(custom).is_none());
    }

    /// Rebuilds the config an older release wrote by reversing every migration.
    fn legacy_default_config() -> String {
        let mut legacy = DEFAULT_CONFIG.to_string();
        for (old, new) in LEGACY_DEFAULT_BLOCKS {
            assert!(
                DEFAULT_CONFIG.contains(new),
                "current block missing from default"
            );
            // Blocks with several ancestors rebuild the oldest (listed first).
            legacy = legacy.replacen(new, old, 1);
        }
        legacy
    }

    #[test]
    fn legacy_default_config_upgrades_to_low_ram_defaults() {
        let legacy = legacy_default_config();
        assert!(legacy.contains("trim_working_set_secs = 0"));
        assert!(legacy.contains("privacy_style = \"blur\""));
        let upgraded = migrate_legacy_defaults(&legacy).expect("legacy defaults migrate");
        assert_eq!(upgraded, DEFAULT_CONFIG);
        assert!(migrate_legacy_defaults(&upgraded).is_none());

        let crlf = legacy.replace('\n', "\r\n");
        let upgraded_crlf = migrate_legacy_defaults(&crlf).expect("CRLF config migrates");
        assert_eq!(upgraded_crlf, DEFAULT_CONFIG.replace('\n', "\r\n"));
    }

    #[test]
    fn migrates_untouched_trimming_default() {
        let old = DEFAULT_CONFIG.replace(CURRENT_MEMORY_BLOCK, TRIMMING_MEMORY_BLOCK);
        assert_eq!(
            migrate_legacy_defaults(&old).as_deref(),
            Some(DEFAULT_CONFIG)
        );
    }

    #[test]
    fn migration_never_overwrites_user_edits() {
        let legacy = legacy_default_config();
        // Edited values/comments no longer match the verbatim legacy blocks.
        let edited = legacy
            .replace("trim_working_set_secs = 0", "trim_working_set_secs = 30")
            .replace("max_js_heap_mb = 0", "max_js_heap_mb = 1024")
            .replace(
                "privacy_style = \"blur\"",
                "privacy_style = \"blur\" # mine",
            )
            .replace(
                "  \"https://www.facebook.com/tr\",\n]",
                "  \"https://www.facebook.com/tr\",\n  \"https://example.test/\",\n]",
            );
        // Only the untouched hide_ui block is rewritten; edited blocks survive.
        let migrated = migrate_legacy_defaults(&edited).expect("hide_ui block migrates");
        assert!(migrated.contains("privacy_style = \"blur\" # mine"));
        assert!(!migrated.contains("max_js_heap_mb = 512"));
        let config: Config = toml::from_str(&migrated).unwrap();
        assert_eq!(config.trim_working_set_secs, 30);
        assert_eq!(config.max_js_heap_mb, 1024);
        assert_eq!(config.privacy_style, "blur");
        assert!(config.block_urls.iter().any(|u| u.contains("example.test")));
    }

    #[test]
    fn low_ram_defaults_and_telemetry_blocklist() {
        let parsed: Config = toml::from_str(DEFAULT_CONFIG).unwrap();
        let default = Config::default();
        assert_eq!(default.max_js_heap_mb, 512);
        assert_eq!(default.trim_working_set_secs, 0);
        assert_eq!(default.privacy_style, "veil");
        // The bundled file and the in-code defaults must never drift apart.
        assert_eq!(parsed.max_js_heap_mb, default.max_js_heap_mb);
        assert_eq!(parsed.trim_working_set_secs, default.trim_working_set_secs);
        assert_eq!(parsed.privacy_style, default.privacy_style);
        assert_eq!(parsed.block_urls, default.block_urls);
        for host in [
            "https://dit.whatsapp.net/",
            "https://crashlogs.whatsapp.net/",
            "https://events.data.microsoft.com/",
            "https://self.events.data.microsoft.com/",
            "https://browser.events.data.msn.com/",
            "https://nav.smartscreen.microsoft.com/",
            "https://edge.microsoft.com/",
        ] {
            assert!(default.block_urls.iter().any(|u| u == host), "{host}");
        }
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
