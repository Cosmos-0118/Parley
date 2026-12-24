# Changelog

All notable changes to Parley are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

## v0.4.2

### Fixes

- **Lag after hiding:** The hidden-renderer working-set trim is now off by default (`trim_working_set_secs = 0`); untouched v0.4 config blocks are migrated. It pushed WhatsApp out of RAM without reducing private memory, so attaching media stalled while pages faulted back in (`1a8c0dd`).
- **Media previews:** Drop `--num-raster-threads=1`, which serialized image decoding and raster on one thread (`1a8c0dd`).

### Maintenance

- **CI:** Bump `github/codeql-action` (`init` and `analyze`) from 4.39.6 to 4.39.7 (`e8bc350`).

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.4.1...v0.4.2

## v0.4.1

### Fixes

- **Titlebar:** Skip redundant window title updates to prevent flicker (`e85aa87`).
- **Toast:** Create the toast WebView unfocused so pop-ups don't steal focus (`e85aa87`).

### Maintenance

- **Dependencies:** `global-hotkey` 0.11, `tray-icon` 0.28, `windows-sys` 0.101, `serde` 1.0.230, CodeQL action bumps; Dependabot groups `tao`/`wry`/`webview2-com` together (`2fd30b0`, `47c6a09`, `37a700f`, `28c0188`).

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.4.0...v0.4.1

## v0.4.0

### Changed

- **Low-RAM, private defaults:** `privacy_style = "veil"`, `trim_working_set_secs = 90`, `max_js_heap_mb = 512`; untouched legacy default blocks in `config.toml` are migrated in place, edited ones are never overwritten (`f276ce8`).

### Features

- **Held low-memory sleep:** Hold `MemoryUsageLevel::Low` for the whole hidden sleep instead of a 3 s pulse, lower the sleeping renderer's Windows memory priority, and restore both on wake, call or quick reply (`f276ce8`).
- **Toast renderer teardown:** Release the hidden toast WebView 45 s after the last pop-up and recreate it on demand (`f276ce8`).
- **Telemetry stripping:** Block `dit.whatsapp.net` and Microsoft/Edge telemetry hosts, guard `navigator.sendBeacon`, disable Edge metrics/UKM/DIPS/Autofill AI/Copilot features and Skia Graphite/WebGPU, drop `--disable-renderer-backgrounding`, add leaner Chromium flags, and clean stale telemetry files from the profile at startup (`f276ce8`).

### Fixes

- **Recovery:** Hardened notification, call and session recovery flows, and capped the in-page notification map at 32 entries (`f276ce8`).

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.3.2...v0.4.0

## v0.3.2

### Fixes

- **Startup retry:** Retry WebView2 environment creation (5 attempts, 250 ms apart) while the user-data folder lock is still held by a just-quit instance (`347310c`).
- **Call action / sleep coordination:** The decline action now reports `call_action_done` so headless sessions re-sleep exactly when the page finishes, with the reply timeout as fallback (`347310c`).
- **Call detection:** The call probe requires live media tracks and recognizes `wds-ic-call-end`/`wds-ic-end-call` icons plus End call / Leave call / Hang up labels (`347310c`).
- **Meta AI selectors:** Narrowed to explicit Meta AI identity and removed per-`div` sibling walks to avoid expensive `:has()` invalidation and false matches on call UI (`347310c`).
- **Blocked requests:** Blocked telemetry hosts get a CORS-valid `204` for WhatsApp origins, and repeat hits are summarized at most once per minute (`347310c`).
- **Shutdown:** Ignore queued user events once the app is shutting down (`347310c`).

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.3.1...v0.3.2

## v0.3.1

### Fixes

- **Reliable toast reveal:** Fixed a `requestAnimationFrame`/cached-height race that could leave subsequent same-height notifications invisible after hide, cleared stale toast DOM on reset, and added a reveal fallback timer (`a8bc3b4`).
- **Toast renderer recovery:** Added `ProcessFailed` handling, `evaluate_script` error recovery, a readiness watchdog, and per-host generation guards so a dead or hung toast renderer rebuilds automatically without dropping queued notifications (`a8bc3b4`).
- **Non-blocking notification delivery:** Decoupled notification IPC from avatar fetching so messages appear immediately even while minimized or hidden in the tray, updating avatars asynchronously in place and sanitizing unpaired UTF-16 surrogates (`a8bc3b4`).
- **Native & Service Worker notifications:** Forwarded WebView2 `NotificationReceived` events to Parley's toast pop-up instead of dropping them, pre-granted profile notification permission for WhatsApp Web, and aligned `navigator.permissions.query` (`a8bc3b4`).
- **Deactivation & background throttling:** Cancelled stale deactivation-close timers when new notifications arrive and disabled Chromium's `IntensiveWakeUpThrottling` to prevent 60-second timer stalls during long idle sleep (`a8bc3b4`).

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.3.0...v0.3.1

## v0.3.0

### Features

- **notifications:** Add incoming-call toast actions (`80c16e8`)

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.2.0...v0.3.0

## v0.2.0

### Features

- **Interactive side notification pop-ups:** Incoming messages now open in a custom, non-focus-stealing bottom-right pop-up styled for Parley's dark and light themes with Parley's logo, contact/group avatars, coalescing, and up to 3 stacked items.
- **Click-to-chat & inline quick reply:** Clicking a notification wakes Parley and navigates straight to that conversation. You can also type and send a reply directly from the pop-up—even while Parley is hidden in the tray or minimized—with lock-screen and unsent-draft safeguards.

### Fixes

- **Complete sidebar tab removal:** Hidden navigation rail items now remove the entire slot wrapper (icon, sibling unread green dot, empty vertical gap, and Meta AI's horizontal divider) while protecting Chats, Calls, Settings, Profile, and any unhidden tabs. Default `hide_ui` now includes `["Status", "Channels", "Communities", "Meta AI"]`, with a one-time migration for untouched v0.1.x configs.
- **Taskbar minimize behavior:** Minimizing Parley or clicking its active taskbar icon now minimizes normally to the taskbar (while still entering low-memory WebView2 sleep) instead of hiding to the system tray. Closing with `×` still hides to the tray.
- **Clean manifest:** Removed the redundant `package.homepage` field from `Cargo.toml`.

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.1.1...v0.2.0

## v0.1.1

### Fixes

- The page tweaks never applied: the injected script threw at document start (no `<head>` yet) and aborted. Hidden controls (Channels and Communities by default), the privacy blur or veil, `backdrop-filter` stripping, and light/dark theme sync now take effect.

### Packaging

- The release workflow now builds the per-user installer (`Parley-<version>-win-x64-setup.exe`) and publishes it with a checksum and build attestation, next to the portable ZIP.

**Full Changelog**: https://github.com/Cosmos-0118/Parley/compare/v0.1.0...v0.1.1

## v0.1.0

First public release.

### Features

- WebView2 shell for WhatsApp Web with a custom title bar, tray icon, and single-instance launch.
- Global show/hide hotkey (default `Ctrl+Shift+W`).
- Multiple accounts, each with its own window, tray entry, and isolated profile; optional per-account `http://` or `socks5://` proxy.
- Privacy blur or veil for the chat list while the window is unfocused.
- Configurable tracker blocking, hidden UI elements, and `backdrop-filter` stripping.
- Optional working-set trim while hidden and optional V8 heap cap.
- Windows toast notifications use Parley's own name and icon.
- Per-user installer with a Start Menu entry and uninstaller, alongside the portable ZIP.

**Full Changelog**: https://github.com/Cosmos-0118/Parley/commits/v0.1.0
