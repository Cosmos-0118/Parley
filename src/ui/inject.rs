//! CSS injected once per document. Selectors are static; theme sync observes
//! only `document.body`'s `class` attribute (no subtree, no click listeners),
//! so scrolling, typing, and clicking cost zero JS work.

pub fn initialization_script(config: &crate::config::Config) -> String {
    let css = build_css(config);
    format!(
        r#"(function () {{
  if (window !== window.top) return;
  var css = {css};
  // This runs at document creation, when neither <head> nor <html> exists yet.
  function apply() {{
    var parent = document.head || document.documentElement;
    if (!parent) return false;
    var node = document.getElementById("parley-style");
    if (!node) {{
      node = document.createElement("style");
      node.id = "parley-style";
      parent.appendChild(node);
    }}
    if (node.textContent !== css) node.textContent = css;
    return true;
  }}
  if (!apply() && typeof MutationObserver === "function") {{
    var wait = new MutationObserver(function () {{ if (apply()) wait.disconnect(); }});
    wait.observe(document, {{ childList: true }});
  }}
  document.addEventListener("DOMContentLoaded", apply);
  var last = "";
  var observing = false;
  function theme() {{
    var body = document.body;
    if (!body || !window.ipc) return;
    var next = body.classList.contains("dark") ? "theme:dark" : "theme:light";
    if (next !== last) {{ last = next; window.ipc.postMessage(next); }}
    if (!observing && typeof MutationObserver === "function") {{
      observing = true;
      new MutationObserver(theme).observe(body, {{ attributes: true, attributeFilter: ["class"] }});
    }}
  }}
  document.addEventListener("DOMContentLoaded", theme);
  window.addEventListener("load", theme);
}})();"#
    )
}

pub fn focus_script(unfocused: bool) -> &'static str {
    if unfocused {
        "document.documentElement.classList.add('parley-privacy');"
    } else {
        "document.documentElement.classList.remove('parley-privacy');"
    }
}

/// Lightweight connectivity nudge dispatched after system sleep/Modern Standby
/// resume so WhatsApp Web reconnects its Noise/WebSocket immediately.
pub const RESUME_NUDGE: &str =
    r#"try { if (navigator.onLine) { window.dispatchEvent(new Event("online")); } } catch (e) {}"#;

/// Secondary call check used alongside native `ICoreWebView2_8::IsDocumentPlayingAudio`
/// to catch ringing or muted active calls where audio output is temporarily silent.
pub const CALL_PROBE: &str = r#"(() => {
  try {
    var media = document.querySelectorAll("audio, video");
    for (var i = 0; i < media.length; i++) {
      if (media[i].srcObject) return true;
    }
    var icons = document.querySelectorAll("[data-icon]");
    for (var j = 0; j < icons.length; j++) {
      var name = icons[j].getAttribute("data-icon") || "";
      if (name === "call-end" || name === "end-call-refreshed" || name === "video-call-end") {
        return true;
      }
    }
    return false;
  } catch (e) {
    return false;
  }
})()"#;

fn build_css(config: &crate::config::Config) -> String {
    // Isolate chat-list layout/style recalculations without `contain: paint`,
    // which would clip WhatsApp floating menus and tooltips.
    let mut css = String::from("#pane-side{contain:layout style;}");
    if config.strip_backdrop_blur {
        css.push_str("*{backdrop-filter:none !important;-webkit-backdrop-filter:none !important;}");
    }
    if config.blur_previews_when_unfocused {
        if config.privacy_style.eq_ignore_ascii_case("veil") {
            css.push_str("html.parley-privacy #pane-side{opacity:0.06;}");
        } else {
            css.push_str("html.parley-privacy #pane-side{filter:blur(9px);}");
        }
    }
    for label in &config.hide_ui {
        let label = label.trim();
        if label.is_empty() {
            continue;
        }
        let escaped = css_string(label);
        css.push_str(&format!(
            "[aria-label=\"{escaped}\" i],[title=\"{escaped}\" i]{{display:none !important;}}"
        ));
        if let Some(extra) = icon_selectors(label) {
            css.push_str(extra);
            css.push_str("{display:none !important;}");
        }
    }
    js_string(&css)
}

fn js_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn icon_selectors(label: &str) -> Option<&'static str> {
    match label.to_ascii_lowercase().as_str() {
        "channels" | "newsletters" => Some(
            r#"[data-icon="newsletter"],[data-icon="newsletter-outline"],[data-icon="newsletter-mute"]"#,
        ),
        "communities" | "community" => Some(r#"[data-icon="community"],[data-icon="communities"]"#),
        "status" => Some(
            r#"[data-icon="status"],[data-icon="status-outline"],[data-icon="status-refreshed"]"#,
        ),
        _ => None,
    }
}

fn css_string(value: &str) -> String {
    value
        .chars()
        .filter(|ch| *ch != '"' && *ch != '\\' && !ch.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn script_hides_channels_and_avoids_subtree_or_click_churn() {
        let script = initialization_script(&Config::default());
        assert!(script.contains("newsletter-outline"));
        assert!(script.contains("parley-privacy"));
        assert!(script.contains("parley-style"));
        assert!(script.contains("window !== window.top"));
        // Must not throw when <head>/<html> do not exist yet at document creation.
        assert!(script.contains("if (!parent) return false;"));
        assert!(script.contains("wait.observe(document, { childList: true })"));
        assert!(script.contains(r#"attributeFilter: ["class"]"#));
        assert!(!script.contains("subtree"));
        assert!(!script.contains("parley-asleep"));
        assert!(!script.contains(r#"addEventListener("click""#));
    }

    #[test]
    fn privacy_veil_uses_zero_gpu_opacity() {
        let cfg = Config {
            privacy_style: "veil".into(),
            ..Config::default()
        };
        let script = initialization_script(&cfg);
        assert!(script.contains("opacity:0.06"));
        assert!(!script.contains("filter:blur"));
    }
}
