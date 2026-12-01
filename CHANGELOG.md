# Changelog

All notable changes to Parley are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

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
