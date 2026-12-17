/// Decide whether a URL is telemetry we drop, and whether a top-level
/// navigation is allowed to stay inside the WhatsApp shell.

#[derive(Debug, Clone, Default)]
pub struct CompiledPolicy {
    prefixes: Vec<String>,
    hosts: Vec<String>,
}

impl CompiledPolicy {
    pub fn new(rules: &[String]) -> Self {
        let mut prefixes = Vec::new();
        let mut hosts = Vec::new();
        for rule in rules {
            let rule = rule.trim().to_ascii_lowercase();
            if rule.is_empty() {
                continue;
            }
            if rule.contains("://") {
                let clean = rule.trim_end_matches('*').to_string();
                if clean.is_empty() {
                    continue;
                }
                if let Some(rest) = clean.strip_prefix("https://") {
                    prefixes.push(format!("http://{rest}"));
                } else if let Some(rest) = clean.strip_prefix("http://") {
                    prefixes.push(format!("https://{rest}"));
                }
                prefixes.push(clean);
            } else {
                let host = rule.trim_start_matches('.').to_string();
                if !host.is_empty() {
                    hosts.push(host);
                }
            }
        }
        Self { prefixes, hosts }
    }

    /// Zero-allocation check on every intercepted URI.
    pub fn is_blocked(&self, uri: &str) -> bool {
        let uri = uri.trim();
        if uri.is_empty() {
            return false;
        }
        for prefix in &self.prefixes {
            if prefix_matches_ascii(uri, prefix) {
                return true;
            }
        }
        if !self.hosts.is_empty() {
            let host = host_slice(uri);
            for rule in &self.hosts {
                if host_is_ascii(host, rule) {
                    return true;
                }
            }
        }
        false
    }
}

#[allow(dead_code)]
pub fn is_blocked(uri: &str, rules: &[String]) -> bool {
    CompiledPolicy::new(rules).is_blocked(uri)
}

/// WebView2 only raises WebResourceRequested for URIs that match a filter
/// registered up front. One rule becomes the smallest set of filters that
/// covers it, including the http/https twin.
pub fn filter_patterns(rule: &str) -> Vec<String> {
    let rule = rule.trim().to_ascii_lowercase();
    if rule.is_empty() {
        return Vec::new();
    }
    if rule.contains("://") {
        let starred = if rule.ends_with('*') {
            rule
        } else {
            format!("{rule}*")
        };
        let mut out = vec![starred.clone()];
        if let Some(rest) = starred.strip_prefix("https://") {
            out.push(format!("http://{rest}"));
        } else if let Some(rest) = starred.strip_prefix("http://") {
            out.push(format!("https://{rest}"));
        }
        out
    } else {
        vec![
            format!("https://{rule}/*"),
            format!("http://{rule}/*"),
            format!("https://*.{rule}/*"),
            format!("http://*.{rule}/*"),
        ]
    }
}

pub fn navigation_allowed(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() {
        return false;
    }
    if starts_with_ignore_ascii_case(url, "about:")
        || starts_with_ignore_ascii_case(url, "blob:")
        || starts_with_ignore_ascii_case(url, "data:")
    {
        return true;
    }
    let host = host_slice(url);
    host_is_ascii(host, "whatsapp.com") || host_is_ascii(host, "whatsapp.net")
}

pub fn is_http(url: &str) -> bool {
    let url = url.trim();
    starts_with_ignore_ascii_case(url, "https://") || starts_with_ignore_ascii_case(url, "http://")
}

/// Checks `uri` against a pre-lowercased prefix, enforcing a path boundary when
/// the prefix does not end in `/` (so `/tr` matches `/tr?id=1` and `/tr/x` but
/// never `/translate`).
fn prefix_matches_ascii(uri: &str, prefix: &str) -> bool {
    let Some(rest) = strip_prefix_ignore_ascii_case(uri, prefix) else {
        return false;
    };
    if prefix.ends_with('/') || rest.is_empty() {
        return true;
    }
    matches!(rest.as_bytes()[0], b'/' | b'?' | b'#' | b'&')
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    strip_prefix_ignore_ascii_case(haystack, needle).is_some()
}

fn strip_prefix_ignore_ascii_case<'a>(haystack: &'a str, needle: &str) -> Option<&'a str> {
    if haystack.len() < needle.len() {
        return None;
    }
    let head = haystack.get(..needle.len())?;
    if head.eq_ignore_ascii_case(needle) {
        Some(&haystack[needle.len()..])
    } else {
        None
    }
}

fn host_is_ascii(host: &str, root: &str) -> bool {
    if host.eq_ignore_ascii_case(root) {
        return true;
    }
    if host.len() <= root.len() {
        return false;
    }
    let split = host.len() - root.len();
    host.as_bytes()[split - 1] == b'.' && host[split..].eq_ignore_ascii_case(root)
}

pub fn host_slice(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = if let Some(end) = rest.rfind(']') {
        // [::1]:443
        &rest[..=end]
    } else {
        rest.split(':').next().unwrap_or(rest)
    };
    host.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Vec<String> {
        vec![
            "https://crashlogs.whatsapp.net/".into(),
            "https://www.facebook.com/tr".into(),
            "graph.facebook.com".into(),
        ]
    }

    #[test]
    fn blocks_telemetry_and_keeps_whatsapp() {
        let policy = CompiledPolicy::new(&rules());
        assert!(policy.is_blocked("https://crashlogs.whatsapp.net/report"));
        assert!(policy.is_blocked("HTTP://CRASHLOGS.WHATSAPP.NET/report"));
        assert!(policy.is_blocked("https://www.facebook.com/tr"));
        assert!(policy.is_blocked("https://www.facebook.com/tr?id=1"));
        assert!(policy.is_blocked("https://www.facebook.com/tr/pixel"));
        assert!(!policy.is_blocked("https://www.facebook.com/translate"));
        assert!(policy.is_blocked("https://sub.graph.facebook.com/v19/ping"));
        assert!(!policy.is_blocked("https://web.whatsapp.com/"));
        assert!(!policy.is_blocked("https://mmg.whatsapp.net/v/t62"));
    }

    #[test]
    fn default_blocklist_drops_telemetry_but_never_messaging_hosts() {
        let policy = CompiledPolicy::new(&crate::config::Config::default().block_urls);
        for blocked in [
            "https://dit.whatsapp.net/v1/events",
            "https://crashlogs.whatsapp.net/wa_clb_data",
            "https://graph.facebook.com/v19/ping",
            "https://pixel.facebook.com/",
            "https://analytics.facebook.com/x",
            "https://www.facebook.com/tr?id=1",
            "https://events.data.microsoft.com/OneCollector/1.0/",
            "https://self.events.data.microsoft.com/OneCollector/1.0/",
            "https://browser.events.data.msn.com/OneCollector/1.0/",
            "https://nav.smartscreen.microsoft.com/api",
            "https://edge.microsoft.com/abuse",
        ] {
            assert!(policy.is_blocked(blocked), "{blocked} should be blocked");
        }
        for allowed in [
            "https://web.whatsapp.com/",
            "wss://web.whatsapp.com/ws/chat",
            "https://static.whatsapp.net/rsrc.php/v3/app.js",
            "https://mmg.whatsapp.net/v/t62/media",
            "https://pps.whatsapp.net/v/t61/avatar",
            "https://media.whatsapp.net/file",
            "https://www.facebook.com/translate",
            "https://microsoft.com/",
        ] {
            assert!(!policy.is_blocked(allowed), "{allowed} must stay allowed");
        }
    }

    #[test]
    fn navigation_stays_on_whatsapp() {
        assert!(navigation_allowed("https://web.whatsapp.com/"));
        assert!(navigation_allowed("https://mmg.whatsapp.net/media"));
        assert!(navigation_allowed("about:blank"));
        assert!(!navigation_allowed("https://example.com/"));
        assert!(!navigation_allowed("https://evilwhatsapp.com/"));
    }
}
