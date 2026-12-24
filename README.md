<div align="center">

<img src="assets/logo.png" alt="Parley logo" width="112" />

# Parley

### A lightweight Windows shell for WhatsApp Web.

One small native exe: a WebView2 window, a tray icon, a global hotkey, and per-account profiles.<br />
No Electron, no background services.

[![CI](https://img.shields.io/github/actions/workflow/status/Cosmos-0118/Parley/ci.yml?branch=main&style=for-the-badge&label=build)](https://github.com/Cosmos-0118/Parley/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Cosmos-0118/Parley?include_prereleases&style=for-the-badge&color=25D366)](https://github.com/Cosmos-0118/Parley/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Cosmos-0118/Parley/total?style=for-the-badge&color=0EA5E9)](https://github.com/Cosmos-0118/Parley/releases)
[![MIT license](https://img.shields.io/badge/license-MIT-5EEAD4?style=for-the-badge&labelColor=252334)](LICENSE)

![Windows 10 | 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=flat-square&logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white)

**[⬇️ Download](https://github.com/Cosmos-0118/Parley/releases/latest)** &nbsp;·&nbsp;
**[✨ Features](#features)** &nbsp;·&nbsp;
**[⚙️ Configuration](#configuration)** &nbsp;·&nbsp;
**[🛠️ Build](#build-from-source)** &nbsp;·&nbsp;
**[🐞 Report a bug](https://github.com/Cosmos-0118/Parley/issues/new/choose)**

</div>

---

> **Unofficial.** Parley is an independent project. It is not affiliated with, endorsed by, or sponsored by WhatsApp or Meta. "WhatsApp" is a trademark of its owner. Parley only loads the public WhatsApp Web site in a browser view; it does not touch your messages or reimplement the protocol.

## Features

- **Tiny and native.** A single Rust binary on top of the Microsoft Edge WebView2 runtime that ships with Windows 11.
- **Lives in the tray.** Closing the window hides it; quit from the tray menu. Optionally start hidden.
- **Global hotkey.** Show or hide Parley from anywhere (default `Ctrl+Shift+W`).
- **Multiple numbers.** Each `[[account]]` gets its own window, tray entry, and isolated WebView2 profile.
- **Per-account proxy.** Route an account through an `http://` or `socks5://` proxy.
- **Privacy blur.** Blur (or dim) the chat list whenever the window is not in the foreground.
- **Tracker blocking.** Telemetry and pixel hosts are dropped before the socket opens; the list is yours to edit.
- **Interactive notifications.** Clean bottom-right side pop-ups with Parley branding, contact avatars, click-to-chat navigation, and inline quick reply without stealing focus.
- **Quieter UI.** Hide Status, Channels, Communities, and Meta AI cleanly (no leftover badges or gaps), and strip `backdrop-filter` to fix scroll stutter.
- **Memory controls.** Optional working-set trim while hidden and an optional V8 heap cap.
- **Single instance.** Launching Parley again forwards to the running copy.

## Install

1. Download `Parley-<version>-win-x64-setup.exe` (installer) or `Parley-<version>-win-x64.zip` (portable) from the [latest release](https://github.com/Cosmos-0118/Parley/releases/latest).
2. Run the installer (per-user, no admin needed), then press Windows and type **Parley** to open it. Or extract the ZIP anywhere and run `parley.exe`.
3. Scan the QR code with your phone, as you would on web.whatsapp.com.

**Requirements:** Windows 10 or later, x64, and the [WebView2 runtime](https://go.microsoft.com/fwlink/p/?LinkId=2124703) (already present on Windows 11 and current Windows 10).

### Verify your download

Parley binaries are unsigned, so Windows SmartScreen may prompt on first run. Check the ZIP against the checksum published with the release (prints `True` when it matches):

```powershell
(Get-FileHash .\Parley-<version>-win-x64.zip -Algorithm SHA256).Hash -eq '<hash from SHA256SUMS.txt>'
```

Or verify the GitHub build provenance attestation, which proves the ZIP was built by this repository's release workflow:

```powershell
gh attestation verify Parley-<version>-win-x64.zip --repo Cosmos-0118/Parley
```

## Configuration

On first run Parley writes `%LOCALAPPDATA%\Parley\config.toml` with every option commented. Restart Parley after editing it, or use the tray menu: **Open config**, **Reload**, **Open profile folder**.

```toml
start_in_tray = false
hotkey = "ctrl+shift+w"
blur_previews_when_unfocused = true
privacy_style = "veil"          # or "blur" (costs a little GPU)
strip_backdrop_blur = true
trim_working_set_secs = 0       # >0 trims the hidden renderer (saves RAM, lags on return)
max_js_heap_mb = 512           # 0 = Chromium default, otherwise >= 256
hide_ui = ["Status", "Channels", "Communities", "Meta AI"]
block_urls = ["https://crashlogs.whatsapp.net/", "https://pixel.facebook.com/"]

[[account]]
id = "personal"
label = "Personal"
# proxy = "socks5://127.0.0.1:9050"

[[account]]
id = "work"
label = "Work"
```

| Path (under `%LOCALAPPDATA%\Parley`) | Contents |
| --- | --- |
| `config.toml` | Settings above |
| `profiles\<id>\` | One WebView2 profile per account (session, cookies, cache) |
| `parley.log` | Diagnostic log, rotated at 1 MiB |

To remove your data, quit Parley from the tray and delete that folder.

## Build from source

You need Windows 10/11 x64, the [Rust toolchain](https://rustup.rs/) (stable, 1.92 or newer), and Visual Studio Build Tools with the *Desktop development with C++* workload.

```powershell
git clone https://github.com/Cosmos-0118/Parley.git
cd Parley

cargo build --release       # target\release\parley.exe
cargo test --locked

# Stop a running copy, rebuild from scratch, and start the new exe:
.\rebuild.ps1
```

## Project layout

| Path | What is in it |
| --- | --- |
| `src/app/` | Window loop, tray menu, global hotkey |
| `src/platform/` | Win32 integration: title bar, single-instance lock, power, job objects |
| `src/ui/` | Tray icon and the stylesheet/script injected into the page |
| `src/webview/` | WebView2 session, request filter, URL allow-list |
| `src/config.rs` | `config.toml` schema, defaults, and validation |
| `build.rs` | Embeds the exe icon and Windows manifest |

## Contributing

Bug reports, ideas, and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md). To report a security problem, follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## License

[MIT](LICENSE)
