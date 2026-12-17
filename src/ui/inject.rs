//! CSS and lightweight bridges injected once per document.
//!
//! Selectors are static; theme sync observes only `document.body`'s `class`
//! attribute (no subtree observers, no global click listeners), so scrolling,
//! typing, and clicking cost zero JS work. Notifications are intercepted by
//! replacing `window.Notification` so Parley can present its own interactive
//! side pop-up with quick reply and click-to-chat navigation.

const NAV_RAIL: &str = "header:not(#main header):not(#side header)";

const PROTECT_BASE: &str = concat!(
    r#"[data-icon="chat"],[data-icon="chats"],[data-icon="chats-outline"],"#,
    r#"[data-icon="chats-filled"],[data-icon="chats-refreshed"],[data-icon="chats-filled-refreshed"],"#,
    r#"[data-icon="wds-ic-chats"],[data-icon="wds-ic-chats-filled"],"#,
    r#"[aria-label="Chats" i],[aria-label^="Chats," i],[data-testid="chats-tab"],[data-testid="chatlist-tab"],"#,
    r#"[data-icon*="setting" i],[aria-label*="Settings" i],[data-testid*="setting" i],"#,
    r#"[aria-label*="Profile" i],[data-testid*="profile" i],img[src*="pps.whatsapp.net"],"#,
    r#"[data-icon*="call" i],[aria-label="Calls" i],[aria-label^="Calls," i],[data-testid*="call" i],"#,
    r#"[data-icon*="archive" i],[aria-label*="Archived" i],"#,
    r#"[data-icon*="star" i],[aria-label*="Starred" i],[aria-label*="Media" i],[aria-label*="Tools" i]"#,
);

const STATUS_SEL: &str = concat!(
    r#"[aria-label="Status" i],[aria-label^="Status," i],[aria-label*="Status updates" i],"#,
    r#"[title="Status" i],[data-testid="status-tab"],"#,
    r#"[data-icon="status"],[data-icon="status-outline"],[data-icon="status-refreshed"],"#,
    r#"[data-icon="status-filled-refreshed"],[data-icon="status-v3"],"#,
    r#"[data-icon="status-v3-unread"],[data-icon="status-unread"],"#,
    r#"[data-icon="wds-ic-status"],[data-icon="wds-ic-status-filled"]"#,
);

const CHANNELS_SEL: &str = concat!(
    r#"[aria-label="Channels" i],[aria-label^="Channels," i],[aria-label*="Channels" i],"#,
    r#"[title="Channels" i],[data-testid="channels-tab"],"#,
    r#"[data-icon="newsletter"],[data-icon="newsletter-outline"],[data-icon="newsletter-mute"],"#,
    r#"[data-icon="newsletter-tab"],[data-icon="newsletter-refreshed"],"#,
    r#"[data-icon="newsletter-filled-refreshed"],[data-icon="channels"],"#,
    r#"[data-icon="channels-outline"],[data-icon="channels-refreshed"],"#,
    r#"[data-icon="wds-ic-channels"],[data-icon="wds-ic-channels-filled"],"#,
    r#"[data-icon="wds-ic-newsletter"]"#,
);

const COMMUNITIES_SEL: &str = concat!(
    r#"[aria-label="Communities" i],[aria-label^="Communities," i],[aria-label*="Communities" i],"#,
    r#"[title="Communities" i],[data-testid="community-tab"],[data-testid="communities-tab"],"#,
    r#"[data-icon="community"],[data-icon="communities"],[data-icon="community-outline"],"#,
    r#"[data-icon="community-filled"],[data-icon="community-refreshed"],"#,
    r#"[data-icon="community-refreshed-32"],[data-icon="communities-refreshed"],"#,
    r#"[data-icon="wds-ic-community"],[data-icon="wds-ic-communities"],"#,
    r#"[data-icon="wds-ic-community-filled"]"#,
);

const META_AI_IDENTITY_SEL: &str = concat!(
    r#"[aria-label*="Meta AI" i],[aria-label*="Meta" i],[aria-label="AI" i],[aria-label*=" AI" i],"#,
    r#"[title*="Meta AI" i],[title*="Meta" i],"#,
    r#"[data-testid*="meta-ai" i],[data-testid*="meta_ai" i],[data-testid*="ai-tab" i],"#,
    r#"[data-icon="meta-ai"],[data-icon="meta-ai-ring"],[data-icon*="meta" i],"#,
    r#"[data-icon*="wds-ic-ai" i],[data-icon*="ai-ring" i],[data-icon*="ai-studio" i],"#,
    r#"[data-icon*="imagine" i],img[alt*="Meta" i],img[src*="meta" i]"#,
);

// Explicit Meta AI identity only. Broad/dynamic matchers (canvas, gradients, SVG
// fills, generic images, bare "Meta") made every `:has()` in the nav rail
// expensive to invalidate and falsely matched floating call UI and drawers.
const META_AI_SEL: &str = concat!(
    r#"[aria-label*="Meta AI" i],[aria-label="AI" i],[title*="Meta AI" i],"#,
    r#"[data-testid*="meta-ai" i],[data-testid*="meta_ai" i],[data-testid*="ai-tab" i],"#,
    r#"[data-icon="meta-ai"],[data-icon="meta-ai-ring"],"#,
    r#"[data-icon*="meta-ai" i],[data-icon*="meta_ai" i],[data-icon*="wds-ic-ai" i],"#,
    r#"[data-icon*="ai-ring" i],[data-icon*="ai-studio" i],[data-icon*="imagine" i],"#,
    r#"img[alt*="Meta AI" i]"#,
);

const META_AI_GLOBAL_SEL: &str = concat!(
    r#"button[aria-label*="Meta AI" i],[data-testid*="meta-ai" i],"#,
    r#"[data-testid*="meta_ai" i],[data-icon*="meta-ai" i],[data-icon*="meta_ai" i]"#,
);

pub fn initialization_script(config: &crate::config::Config) -> String {
    let css = build_css(config);
    format!(
        r##"(function () {{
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

  // Intercept Web Notifications so Parley displays its own side pop-up with
  // app branding, click-to-chat navigation, and inline quick reply.
  var notifMap = new Map();
  var nextNotifId = 1;
  // Hard cap so a long-lived session never retains stale Notification
  // objects (and their data-URL icons); the oldest entries are evicted first.
  var MAX_NOTIFS = 32;

  // Telemetry hosts are already dropped natively; answering sendBeacon locally
  // also stops WhatsApp from allocating and queueing the beacon payloads.
  var BEACON_BLOCKED = ["crashlogs.whatsapp.net", "dit.whatsapp.net", "analytics.facebook.com", "pixel.facebook.com", "graph.facebook.com"];
  function beaconBlocked(url) {{
    try {{
      var u = new URL(String(url), location.href);
      var h = u.hostname.toLowerCase();
      for (var i = 0; i < BEACON_BLOCKED.length; i++) {{
        var b = BEACON_BLOCKED[i];
        if (h === b || h.endsWith("." + b)) return true;
      }}
      return (h === "facebook.com" || h === "www.facebook.com") &&
        (u.pathname === "/tr" || u.pathname.indexOf("/tr/") === 0);
    }} catch (e) {{ return false; }}
  }}
  if (typeof navigator.sendBeacon === "function") {{
    var realBeacon = navigator.sendBeacon.bind(navigator);
    navigator.sendBeacon = function (url, data) {{
      return beaconBlocked(url) ? true : realBeacon(url, data);
    }};
  }}

  // Replaces unpaired UTF-16 surrogates (e.g. an emoji cut at a preview
  // boundary) so encodeURIComponent never throws URIError and blanks the field.
  function wellFormed(s) {{
    var out = "";
    for (var i = 0; i < s.length; i++) {{
      var c = s.charCodeAt(i);
      if (c >= 0xD800 && c <= 0xDBFF) {{
        var n = s.charCodeAt(i + 1);
        if (n >= 0xDC00 && n <= 0xDFFF) {{ out += s.charAt(i) + s.charAt(i + 1); i++; }}
        else out += "�";
      }} else if (c >= 0xDC00 && c <= 0xDFFF) out += "�";
      else out += s.charAt(i);
    }}
    return out;
  }}

  function enc(v) {{
    var s = String(v == null ? "" : v);
    try {{ return encodeURIComponent(s); }}
    catch (e) {{
      try {{ return encodeURIComponent(wellFormed(s)); }} catch (e2) {{ return ""; }}
    }}
  }}

  function postIpc(msg) {{
    try {{
      if (window.ipc && typeof window.ipc.postMessage === "function") {{
        window.ipc.postMessage(msg);
        return true;
      }}
      if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === "function") {{
        window.chrome.webview.postMessage(msg);
        return true;
      }}
    }} catch (e) {{}}
    return false;
  }}

  function avatarToDataUrl(url) {{
    return new Promise(function (resolve) {{
      if (!url || typeof url !== "string") return resolve("");
      if (url.indexOf("data:") === 0) return resolve(url.length <= 65536 ? url : "");
      var done = false;
      var finish = function (val) {{ if (!done) {{ done = true; resolve(val || ""); }} }};
      var timer = setTimeout(function () {{ finish(""); }}, 2500);
      var img = new Image();
      if (url.indexOf("blob:") !== 0) img.crossOrigin = "anonymous";
      img.onload = function () {{
        clearTimeout(timer);
        try {{
          var c = document.createElement("canvas");
          c.width = 88;
          c.height = 88;
          var ctx = c.getContext("2d");
          if (!ctx) return finish("");
          var sw = img.naturalWidth || 88;
          var sh = img.naturalHeight || 88;
          var side = Math.min(sw, sh);
          var sx = (sw - side) / 2;
          var sy = (sh - side) / 2;
          ctx.drawImage(img, sx, sy, side, side, 0, 0, 88, 88);
          var out = c.toDataURL("image/webp", 0.85);
          if (!out || out.indexOf("data:image/") !== 0) out = c.toDataURL("image/png");
          finish(out.length <= 65536 ? out : "");
        }} catch (e) {{
          finish(url.indexOf("https://") === 0 ? url : "");
        }}
      }};
      img.onerror = function () {{ clearTimeout(timer); finish(""); }};
      img.src = url;
    }});
  }}

  function invokeNotifClick(entry) {{
    if (!entry || !entry.notif) return false;
    var invoked = false;
    var ev;
    try {{ ev = new Event("click"); }} catch (e) {{ ev = {{ type: "click" }}; }}
    try {{
      if (typeof entry.notif.onclick === "function") {{
        entry.notif.onclick.call(entry.notif, ev);
        invoked = true;
      }}
    }} catch (e) {{}}
    var list = entry.notif._listeners && entry.notif._listeners["click"];
    if (list && list.length) {{
      var copy = list.slice();
      for (var i = 0; i < copy.length; i++) {{
        try {{ copy[i].call(entry.notif, ev); invoked = true; }} catch (e) {{}}
      }}
    }}
    return invoked;
  }}

  function normalizeText(s) {{
    return String(s || "").replace(/\s+/g, " ").trim().toLowerCase();
  }}

  function getMainTitle() {{
    var header = document.querySelector("#main header");
    if (!header) return "";
    var selectors = [
      "[data-testid='conversation-info-header-chat-title']",
      "span[dir='auto'][title]",
      "span[title]",
      "span[dir='auto']"
    ];
    for (var i = 0; i < selectors.length; i++) {{
      var el = header.querySelector(selectors[i]);
      if (el) {{
        var txt = (el.getAttribute("title") || el.textContent || "").trim();
        if (txt) return txt;
      }}
    }}
    return "";
  }}

  function titlesMatch(actual, target) {{
    var a = normalizeText(actual);
    var t = normalizeText(target);
    if (!a || !t) return false;
    if (a === t) return true;
    // Handle suffixes like "Alice (2 messages)" or "Sender @ Group".
    if (t.indexOf(a) === 0 || a.indexOf(t) === 0) return true;
    var at = t.lastIndexOf(" @ ");
    if (at !== -1) {{
      var grp = t.slice(at + 3).trim();
      if (grp && (a === grp || a.indexOf(grp) === 0 || grp.indexOf(a) === 0)) return true;
    }}
    return false;
  }}

  function clickChatInSidebar(targetTitle) {{
    var t = normalizeText(targetTitle);
    if (!t) return false;
    var alt = "";
    var at = t.lastIndexOf(" @ ");
    if (at !== -1) alt = t.slice(at + 3).trim();
    var pane = document.getElementById("pane-side");
    if (!pane) return false;
    var spans = pane.querySelectorAll("span[title]");
    var best = null;
    for (var i = 0; i < spans.length; i++) {{
      var s = normalizeText(spans[i].getAttribute("title"));
      if (s === t || (alt && s === alt)) {{ best = spans[i]; break; }}
      if (!best && s && (t.indexOf(s) === 0 || s.indexOf(t) === 0 || (alt && (alt.indexOf(s) === 0 || s.indexOf(alt) === 0)))) {{
        best = spans[i];
      }}
    }}
    if (!best) return false;
    var row = best.closest("[role='listitem'],[role='row'],[tabindex]") || best;
    try {{
      row.dispatchEvent(new MouseEvent("mousedown", {{ bubbles: true, cancelable: true, view: window }}));
      row.dispatchEvent(new MouseEvent("mouseup", {{ bubbles: true, cancelable: true, view: window }}));
      row.click();
      return true;
    }} catch (e) {{
      return false;
    }}
  }}

  function findComposer() {{
    var selectors = [
      "#main footer [contenteditable='true'][role='textbox']",
      "#main footer [contenteditable='true'][data-tab='10']",
      "#main [data-testid='conversation-compose-box-input']",
      "#main footer [contenteditable='true']"
    ];
    for (var i = 0; i < selectors.length; i++) {{
      var el = document.querySelector(selectors[i]);
      if (el) return el;
    }}
    return null;
  }}

  function findSendButton() {{
    var selectors = [
      "#main footer button[aria-label='Send' i]",
      "#main footer [data-testid='send']",
      "#main footer span[data-icon='wds-ic-send-filled']",
      "#main footer span[data-icon='send']",
      "#main footer [data-icon='wds-ic-send-filled']",
      "#main footer [data-icon='send']"
    ];
    for (var i = 0; i < selectors.length; i++) {{
      var el = document.querySelector(selectors[i]);
      if (el) return el.closest("button,[role='button']") || el;
    }}
    return null;
  }}

  function sleepMs(ms) {{
    return new Promise(function (resolve) {{ setTimeout(resolve, ms); }});
  }}

  function ParleyNotification(title, options) {{
    var opts = options || {{}};
    var id = nextNotifId++;
    this.title = String(title == null ? "" : title);
    this.body = String(opts.body == null ? "" : opts.body);
    this.tag = String(opts.tag == null ? "" : opts.tag);
    this.icon = String(opts.icon == null ? "" : opts.icon);
    this.silent = !!opts.silent;
    this.data = opts.data;
    this.onclick = null;
    this.onclose = null;
    this.onerror = null;
    this.onshow = null;
    this._id = id;
    this._listeners = Object.create(null);

    notifMap.set(id, {{ notif: this, title: this.title, tag: this.tag }});
    while (notifMap.size > MAX_NOTIFS) {{
      var oldest = notifMap.keys().next().value;
      notifMap.delete(oldest);
    }}

    var self = this;
    Promise.resolve().then(function () {{
      if (typeof self.onshow === "function") {{
        try {{ self.onshow.call(self, new Event("show")); }} catch (e) {{}}
      }}
      // Never gate delivery on the avatar: a hidden renderer clamps timers and
      // can stall image decode. Post now (microtasks are never throttled) and
      // follow up with the avatar once it resolves.
      var inlineIcon = (self.icon.indexOf("data:") === 0 && self.icon.length <= 65536) ? self.icon : "";
      postIpc(
        "notif:" + id + "|" + enc(self.tag) + "|" + enc(self.title) + "|" + enc(self.body) + "|" + enc(inlineIcon)
      );
      if (!inlineIcon && self.icon && self.icon.indexOf("data:") !== 0) {{
        avatarToDataUrl(self.icon).then(function (dataUrl) {{
          if (dataUrl) postIpc("notif_icon:" + id + "|" + enc(dataUrl));
        }}).catch(function () {{}});
      }}
    }});
  }}

  ParleyNotification.permission = "granted";
  ParleyNotification.maxActions = 2;
  ParleyNotification.requestPermission = function (cb) {{
    if (typeof cb === "function") {{
      try {{ cb("granted"); }} catch (e) {{}}
    }}
    return Promise.resolve("granted");
  }};
  ParleyNotification.prototype.addEventListener = function (type, fn) {{
    if (!type || typeof fn !== "function") return;
    if (!this._listeners[type]) this._listeners[type] = [];
    if (this._listeners[type].indexOf(fn) === -1) this._listeners[type].push(fn);
  }};
  ParleyNotification.prototype.removeEventListener = function (type, fn) {{
    var list = this._listeners[type];
    if (!list) return;
    var idx = list.indexOf(fn);
    if (idx !== -1) list.splice(idx, 1);
  }};
  ParleyNotification.prototype.dispatchEvent = function (ev) {{
    var type = ev && ev.type;
    if (!type) return false;
    var prop = this["on" + type];
    if (typeof prop === "function") {{
      try {{ prop.call(this, ev); }} catch (e) {{}}
    }}
    var list = this._listeners[type];
    if (list) {{
      var copy = list.slice();
      for (var i = 0; i < copy.length; i++) {{
        try {{ copy[i].call(this, ev); }} catch (e) {{}}
      }}
    }}
    return true;
  }};
  ParleyNotification.prototype.close = function () {{
    postIpc("notif_close:" + this._id);
    if (typeof this.onclose === "function") {{
      try {{ this.onclose.call(this, new Event("close")); }} catch (e) {{}}
    }}
  }};

  try {{
    Object.defineProperty(window, "Notification", {{
      configurable: true,
      writable: true,
      value: ParleyNotification
    }});
  }} catch (e) {{
    window.Notification = ParleyNotification;
  }}

  // Parley always grants notifications; keep permission probes consistent with
  // the stubbed Notification.permission so WhatsApp never falls back to "prompt".
  try {{
    if (navigator.permissions && typeof navigator.permissions.query === "function") {{
      var nativeQuery = navigator.permissions.query.bind(navigator.permissions);
      navigator.permissions.query = function (desc) {{
        var p = nativeQuery(desc);
        if (!desc || desc.name !== "notifications") return p;
        return p.then(function (status) {{
          if (status && status.state !== "denied" && status.state !== "granted") {{
            return {{
              state: "granted",
              name: "notifications",
              onchange: null,
              addEventListener: function () {{}},
              removeEventListener: function () {{}},
              dispatchEvent: function () {{ return false; }}
            }};
          }}
          return status;
        }}, function () {{
          return {{
            state: "granted",
            name: "notifications",
            onchange: null,
            addEventListener: function () {{}},
            removeEventListener: function () {{}},
            dispatchEvent: function () {{ return false; }}
          }};
        }});
      }};
    }}
  }} catch (e) {{}}

  try {{
    if (typeof ServiceWorkerRegistration !== "undefined" && ServiceWorkerRegistration.prototype) {{
      ServiceWorkerRegistration.prototype.showNotification = function (title, options) {{
        new ParleyNotification(title, options);
        return Promise.resolve();
      }};
    }}
  }} catch (e) {{}}

  window.__parleyOpenNotif = function (id, title) {{
    var entry = notifMap.get(id);
    var used = invokeNotifClick(entry);
    if (!used) {{
      clickChatInSidebar(title);
      return;
    }}
    setTimeout(function () {{
      if (title && !titlesMatch(getMainTitle(), title)) {{
        clickChatInSidebar(title);
      }}
    }}, 160);
  }};

  // Clicks Accept/Decline on WhatsApp's in-page incoming-call prompt. Polls
  // briefly because a just-woken renderer may not have mounted the prompt yet;
  // falls back to opening the chat so the user can answer manually.
  window.__parleyCallAction = function (id, title, accept) {{
    var labelRe = accept ? /^(accept|answer)\b/i : /^(decline|reject)\b/i;
    var iconRe = accept ? /accept|answer/i : /decline|reject/i;
    function findButton() {{
      var nodes = document.querySelectorAll("button,[role='button']");
      for (var i = 0; i < nodes.length; i++) {{
        var el = nodes[i];
        var label = (el.getAttribute("aria-label") || el.textContent || "").trim();
        if (label && label.length <= 40 && labelRe.test(label)) return el;
        var ic = el.querySelector("[data-icon]");
        if (ic && iconRe.test(ic.getAttribute("data-icon") || "")) return el;
      }}
      return null;
    }}
    function press(el) {{
      try {{
        el.dispatchEvent(new MouseEvent("mousedown", {{ bubbles: true, cancelable: true, view: window }}));
        el.dispatchEvent(new MouseEvent("mouseup", {{ bubbles: true, cancelable: true, view: window }}));
        el.click();
      }} catch (e) {{}}
    }}
    // Tells Rust the action finished (pressed or gave up) so a headless
    // decline can re-sleep exactly then instead of racing this poll.
    function done() {{ postIpc("call_action_done:" + id); }}
    var deadline = Date.now() + 2500;
    (function attempt() {{
      var btn = findButton();
      if (btn) {{ press(btn); done(); return; }}
      if (Date.now() < deadline) {{ setTimeout(attempt, 150); return; }}
      if (accept && window.__parleyOpenNotif) window.__parleyOpenNotif(id, title);
      done();
    }})();
  }};

  window.__parleyQuickReply = function (id, title, text) {{
    function report(ok, reason) {{
      try {{
        if (window.ipc) {{
          window.ipc.postMessage("reply_result:" + id + "|" + (ok ? "1" : "0") + "|" + enc(reason || ""));
        }}
      }} catch (e) {{}}
    }}

    (async function () {{
      try {{
        if (!text || !String(text).trim()) {{
          report(false, "Empty message");
          return;
        }}
        if (document.querySelector("[data-testid='lock-screen'],[data-testid='qrcode']")) {{
          report(false, "WhatsApp is locked");
          return;
        }}

        var targetTitle = String(title || "");
        var alreadyOpen = targetTitle && titlesMatch(getMainTitle(), targetTitle);
        if (!alreadyOpen) {{
          var entry = notifMap.get(id);
          var used = invokeNotifClick(entry);
          if (!used) clickChatInSidebar(targetTitle);

          var matched = false;
          var fallbackTried = !used;
          var deadline = Date.now() + 2400;
          while (Date.now() < deadline) {{
            if (titlesMatch(getMainTitle(), targetTitle)) {{
              matched = true;
              break;
            }}
            if (!fallbackTried && Date.now() > deadline - 1900) {{
              fallbackTried = true;
              clickChatInSidebar(targetTitle);
            }}
            await sleepMs(40);
          }}
          if (!matched) {{
            report(false, "Could not open chat");
            return;
          }}
        }}

        var composer = null;
        var compDeadline = Date.now() + 900;
        while (Date.now() < compDeadline) {{
          composer = findComposer();
          if (composer) break;
          await sleepMs(35);
        }}
        if (!composer) {{
          report(false, "Reply box unavailable");
          return;
        }}

        if ((composer.textContent || "").trim().length > 0) {{
          report(false, "Unsent draft in chat");
          return;
        }}

        composer.focus();
        try {{
          var sel = window.getSelection();
          var range = document.createRange();
          range.selectNodeContents(composer);
          range.collapse(false);
          sel.removeAllRanges();
          sel.addRange(range);
        }} catch (e) {{}}

        var replyText = String(text);
        try {{ document.execCommand("insertText", false, replyText); }} catch (e) {{}}
        await sleepMs(50);

        if ((composer.textContent || "").trim().length === 0) {{
          try {{
            var dt = new DataTransfer();
            dt.setData("text/plain", replyText);
            composer.dispatchEvent(new ClipboardEvent("paste", {{
              clipboardData: dt,
              bubbles: true,
              cancelable: true
            }}));
          }} catch (e) {{}}
          await sleepMs(50);
        }}

        if ((composer.textContent || "").trim().length === 0) {{
          try {{
            composer.dispatchEvent(new InputEvent("beforeinput", {{
              inputType: "insertText",
              data: replyText,
              bubbles: true,
              cancelable: true
            }}));
          }} catch (e) {{}}
          await sleepMs(50);
        }}

        if ((composer.textContent || "").trim().length === 0) {{
          report(false, "Could not insert reply");
          return;
        }}

        var sendBtn = null;
        var btnDeadline = Date.now() + 600;
        while (Date.now() < btnDeadline) {{
          sendBtn = findSendButton();
          if (sendBtn) break;
          await sleepMs(30);
        }}

        if (sendBtn) {{
          sendBtn.click();
        }} else {{
          composer.dispatchEvent(new KeyboardEvent("keydown", {{
            key: "Enter",
            code: "Enter",
            keyCode: 13,
            which: 13,
            bubbles: true,
            cancelable: true
          }}));
        }}

        var clearDeadline = Date.now() + 1500;
        while (Date.now() < clearDeadline) {{
          if ((composer.textContent || "").trim().length === 0) {{
            report(true, "");
            return;
          }}
          await sleepMs(40);
        }}

        report(false, "Reply did not confirm");
      }} catch (e) {{
        report(false, "Reply failed");
      }}
    }})();
  }};
}})();"##
    )
}

pub fn open_notification_script(notif_id: u64, title: &str) -> String {
    format!(
        "try {{ window.__parleyOpenNotif && window.__parleyOpenNotif({notif_id}, {}); }} catch (e) {{}}",
        js_string(title)
    )
}

pub fn call_action_script(notif_id: u64, title: &str, accept: bool) -> String {
    format!(
        "try {{ window.__parleyCallAction && window.__parleyCallAction({notif_id}, {}, {accept}); }} catch (e) {{}}",
        js_string(title)
    )
}

pub fn quick_reply_script(notif_id: u64, title: &str, text: &str) -> String {
    format!(
        "try {{ window.__parleyQuickReply && window.__parleyQuickReply({notif_id}, {}, {}); }} catch (e) {{}}",
        js_string(title),
        js_string(text)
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
      var stream = media[i].srcObject;
      if (
        stream &&
        !media[i].ended &&
        (!stream.getTracks ||
          stream.getTracks().some(function (t) { return t.readyState === "live"; }))
      ) {
        return true;
      }
    }
    var icons = document.querySelectorAll("[data-icon]");
    for (var j = 0; j < icons.length; j++) {
      var name = icons[j].getAttribute("data-icon") || "";
      if (
        name === "call-end" ||
        name === "end-call-refreshed" ||
        name === "video-call-end" ||
        name === "wds-ic-call-end" ||
        name === "wds-ic-end-call"
      ) {
        return true;
      }
    }
    if (
      document.querySelector(
        '[aria-label*="End call" i],[aria-label*="Leave call" i],[aria-label*="Hang up" i]'
      )
    ) {
      return true;
    }
    return false;
  } catch (e) {
    return false;
  }
})()"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BuiltinTab {
    Status,
    Channels,
    Communities,
    MetaAi,
}

fn classify_tab(label: &str) -> Option<BuiltinTab> {
    match label.to_ascii_lowercase().as_str() {
        "status" | "updates" => Some(BuiltinTab::Status),
        "channels" | "newsletters" => Some(BuiltinTab::Channels),
        "communities" | "community" => Some(BuiltinTab::Communities),
        "meta ai" | "metaai" | "meta-ai" => Some(BuiltinTab::MetaAi),
        _ => None,
    }
}

fn tab_selector(tab: BuiltinTab) -> &'static str {
    match tab {
        BuiltinTab::Status => STATUS_SEL,
        BuiltinTab::Channels => CHANNELS_SEL,
        BuiltinTab::Communities => COMMUNITIES_SEL,
        BuiltinTab::MetaAi => META_AI_SEL,
    }
}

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

    let mut hide_status = false;
    let mut hide_channels = false;
    let mut hide_communities = false;
    let mut hide_meta_ai = false;
    for label in &config.hide_ui {
        match classify_tab(label.trim()) {
            Some(BuiltinTab::Status) => hide_status = true,
            Some(BuiltinTab::Channels) => hide_channels = true,
            Some(BuiltinTab::Communities) => hide_communities = true,
            Some(BuiltinTab::MetaAi) => hide_meta_ai = true,
            None => {}
        }
    }

    // Protect Chats, Settings, Profile, and any non-hidden rail tabs so hiding
    // a slot wrapper `div` can never collapse a parent group container.
    let mut protect = String::from(PROTECT_BASE);
    if !hide_status {
        protect.push(',');
        protect.push_str(STATUS_SEL);
    }
    if !hide_channels {
        protect.push(',');
        protect.push_str(CHANNELS_SEL);
    }
    if !hide_communities {
        protect.push(',');
        protect.push_str(COMMUNITIES_SEL);
    }
    if !hide_meta_ai {
        protect.push(',');
        protect.push_str(META_AI_IDENTITY_SEL);
    }

    for (enabled, tab) in [
        (hide_status, BuiltinTab::Status),
        (hide_channels, BuiltinTab::Channels),
        (hide_communities, BuiltinTab::Communities),
        (hide_meta_ai, BuiltinTab::MetaAi),
    ] {
        if !enabled {
            continue;
        }
        let target = tab_selector(tab);
        // Hide the entire nav-rail slot container (removes icon, sibling green
        // unread dot, and empty vertical spacing) plus the button itself.
        css.push_str(&format!(
            "{NAV_RAIL} div:has({target}):not(:has({protect})),\
             {NAV_RAIL} button:has({target}):not(:has({protect})),\
             {NAV_RAIL} [role=\"button\"]:has({target}):not(:has({protect})),\
             {NAV_RAIL} button:is({target}),\
             {NAV_RAIL} [role=\"button\"]:is({target}){{display:none !important;}}"
        ));
    }

    if hide_meta_ai {
        // Also remove the horizontal separator right above Meta AI and any
        // standalone Meta AI button/ring outside the rail.
        // Only `hr`/separator subjects carry a `:has()` sibling walk; a generic
        // `div:has(+ ...)` would be re-evaluated for every div in the header.
        css.push_str(&format!(
            "{NAV_RAIL} hr:has(+ * :is({META_AI_SEL})),\
             {NAV_RAIL} [role=\"separator\"]:has(+ * :is({META_AI_SEL})),\
             {NAV_RAIL} hr:has(+ :is({META_AI_SEL})),\
             {NAV_RAIL} [role=\"separator\"]:has(+ :is({META_AI_SEL})),\
             {META_AI_GLOBAL_SEL}{{display:none !important;}}"
        ));
    }

    for label in &config.hide_ui {
        let label = label.trim();
        if label.is_empty() || classify_tab(label).is_some() {
            continue;
        }
        let escaped = css_string(label);
        if escaped.is_empty() {
            continue;
        }
        let target = format!("[aria-label=\"{escaped}\" i],[title=\"{escaped}\" i]");
        css.push_str(&format!(
            "{NAV_RAIL} div:has({target}):not(:has({protect})),{target}{{display:none !important;}}"
        ));
    }

    js_string(&css)
}

pub fn js_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '<' => out.push_str("\\u003c"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn decode_uri_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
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
    fn script_hides_alt_tabs_and_avoids_subtree_or_click_churn() {
        let script = initialization_script(&Config::default());
        assert!(script.contains("newsletter-outline"));
        assert!(script.contains("wds-ic-channels"));
        assert!(script.contains("wds-ic-communities"));
        assert!(script.contains("wds-ic-status"));
        assert!(script.contains("Meta AI"));
        assert!(script.contains("header:not(#main header):not(#side header)"));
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
        assert!(script.contains("ParleyNotification"));
        assert!(script.contains("__parleyOpenNotif"));
        assert!(script.contains("__parleyQuickReply"));
    }

    #[test]
    fn notification_ipc_never_waits_on_avatar_and_is_surrogate_safe() {
        let script = initialization_script(&Config::default());
        // notif: is posted immediately; the avatar follows via notif_icon:.
        let notif = script.find(r#""notif:" + id"#).expect("notif post");
        let avatar_call = script
            .find("avatarToDataUrl(self.icon).then")
            .expect("async avatar");
        assert!(
            notif < avatar_call,
            "notif: must not be gated on the avatar"
        );
        assert!(script.contains(r#""notif_icon:" + id"#));
        assert!(script.contains("inlineIcon"));
        // Falls back to the raw WebView2 bridge when window.ipc is missing.
        assert!(script.contains("function postIpc(msg)"));
        assert!(script.contains("window.chrome.webview.postMessage(msg)"));
        // Lone surrogates are replaced instead of blanking title/body.
        assert!(script.contains("function wellFormed(s)"));
        assert!(script.contains(r#""�""#));
        // Notification permission probes agree with the stubbed permission.
        assert!(script.contains("navigator.permissions.query"));
        assert!(script.contains(r#"state: "granted""#));
    }

    #[test]
    fn keeping_status_protects_status_slot_from_wrapper_rules() {
        let cfg = Config {
            hide_ui: vec!["Channels".into(), "Communities".into()],
            ..Config::default()
        };
        let css = build_css(&cfg);
        assert!(css.contains(":not(:has("));
        assert!(css.contains("wds-ic-status"));
        assert!(!css.contains("div:has([aria-label=\\\"Status\\\""));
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

    #[test]
    fn meta_ai_selector_has_no_dynamic_or_broad_matchers() {
        for banned in [
            "static.whatsapp.net",
            "canvas",
            "linearGradient",
            "radialGradient",
            "[fill",
            "svg [",
            "gradient",
            "[aria-label*=\"Meta\" i]",
            "[aria-label*=\" AI\" i]",
        ] {
            assert!(
                !META_AI_SEL.contains(banned),
                "META_AI_SEL must not contain {banned}"
            );
        }
        for kept in [
            "[aria-label*=\"Meta AI\" i]",
            "[aria-label=\"AI\" i]",
            "[data-icon=\"meta-ai-ring\"]",
            "[data-icon*=\"imagine\" i]",
            "img[alt*=\"Meta AI\" i]",
        ] {
            assert!(META_AI_SEL.contains(kept), "META_AI_SEL lost {kept}");
        }
    }

    #[test]
    fn hiding_meta_ai_avoids_per_div_sibling_walks_and_keeps_protection() {
        let cfg = Config {
            hide_ui: vec!["Meta AI".into()],
            ..Config::default()
        };
        let css = build_css(&cfg);
        assert!(css.contains("hr:has(+ "));
        assert!(css.contains("meta-ai-ring"));
        assert!(!css.contains("div:not(:has(button"));
        assert!(!css.contains("canvas"));
        assert!(!css.contains("linearGradient"));
        // Remaining tabs stay protected from wrapper collapse.
        assert!(css.contains("wds-ic-status"));
        assert!(
            css.contains("[data-icon=\\\"chats\\\"]") || css.contains("data-icon=\\\"chat\\\"")
        );
    }

    #[test]
    fn call_probe_requires_live_tracks_and_knows_modern_end_call_icons() {
        assert!(CALL_PROBE.contains("!media[i].ended"));
        assert!(CALL_PROBE.contains("readyState === \"live\""));
        assert!(CALL_PROBE.contains("!stream.getTracks"));
        assert!(CALL_PROBE.contains("wds-ic-call-end"));
        assert!(CALL_PROBE.contains("wds-ic-end-call"));
        assert!(CALL_PROBE.contains("End call"));
        assert!(CALL_PROBE.contains("Leave call"));
        assert!(CALL_PROBE.contains("Hang up"));
    }

    #[test]
    fn notification_map_is_capped_and_evicts_oldest() {
        let script = initialization_script(&Config::default());
        assert!(script.contains("var MAX_NOTIFS = 32;"));
        assert!(script.contains("while (notifMap.size > MAX_NOTIFS)"));
        assert!(script.contains("notifMap.delete(oldest)"));
        assert!(script.contains("notifMap.keys().next().value"));
    }

    #[test]
    fn send_beacon_guard_covers_telemetry_hosts_only() {
        let script = initialization_script(&Config::default());
        assert!(script.contains("navigator.sendBeacon = function (url, data)"));
        assert!(script.contains("realBeacon(url, data)"));
        for host in [
            "crashlogs.whatsapp.net",
            "dit.whatsapp.net",
            "analytics.facebook.com",
            "pixel.facebook.com",
            "graph.facebook.com",
        ] {
            assert!(script.contains(&format!("\"{host}\"")), "{host}");
        }
        assert!(script.contains("u.pathname === \"/tr\""));
        // Messaging hosts must never be swallowed.
        assert!(!script.contains("BEACON_BLOCKED = [\"web.whatsapp.com"));
    }

    #[test]
    fn call_action_reports_completion() {
        let script = initialization_script(&Config::default());
        assert!(script.contains("\"call_action_done:\" + id"));
    }

    #[test]
    fn uri_component_decoder_handles_utf8_emoji_and_delimiters() {
        assert_eq!(
            decode_uri_component("Hello%20%F0%9F%91%8B%0Aline%7C2%25ok"),
            "Hello 👋\nline|2%ok"
        );
        assert_eq!(decode_uri_component("raw%ZZtext"), "raw%ZZtext");
    }
}
