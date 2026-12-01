# Security Policy

Parley hosts WhatsApp Web in a WebView2 window, keeps a per-account browser profile on disk, registers a global hotkey, and can route traffic through a proxy you configure. Thank you for reporting problems responsibly.

## Supported versions

| Version | Supported |
| --- | --- |
| Latest release | ✅ Security fixes go into the next release |
| Older releases | ❌ Please update to the latest release |

Fixes ship as a new version rather than being patched into older releases, so please update to the [latest release](https://github.com/Cosmos-0118/Parley/releases/latest) before reporting.

## How to report a vulnerability

**Please do not open a public issue, pull request, or discussion for a security problem.**

1. **Preferred:** report it privately through GitHub at [Security → Report a vulnerability](https://github.com/Cosmos-0118/Parley/security/advisories/new).
2. **If you cannot use GitHub:** email [dhanush13244@gmail.com](mailto:dhanush13244@gmail.com) with `"Parley security"` in the subject.

Please include your Parley version, your Windows build, what an attacker needs to start with, and steps to reproduce. Review logs and screenshots before attaching them so phone numbers, session data, and proxy credentials are not exposed.

## What happens next

Parley is maintained by one person, so these are targets rather than guarantees:

- We aim to acknowledge a report within **7 days**.
- We will confirm whether we can reproduce the issue and keep you updated while we work on a fix.
- Once a fixed release is published, we publish a GitHub security advisory and credit you unless you prefer to stay anonymous.

Please give us a reasonable chance to release a fix before sharing details publicly.

## Scope

Most useful reports cover the boundaries Parley enforces:

- **URL policy**: navigation or popups escaping the allow-list in `src/webview/policy.rs`, or the request filter being bypassed.
- **Profile isolation**: one account reading or sharing another account's WebView2 profile, cookies, or storage.
- **Config handling**: crafted `config.toml` values (account ids, proxy strings, hotkeys) causing path traversal, command or argument injection, or code execution.
- **Injected script**: page content abusing the stylesheet or script Parley injects.
- **Release integrity**: the release ZIP, `SHA256SUMS.txt`, and build provenance attestations.

### Out of scope

- Vulnerabilities in WhatsApp Web, WhatsApp's servers, or the WebView2 runtime. Report those to Meta or Microsoft.
- Attacks that already require arbitrary code execution as the current user, or physical access to an unlocked machine.
- Parley binaries being unsigned (Windows SmartScreen prompts are expected; see the README for how to verify a download).
