# Contributing to Parley

Thanks for helping improve Parley. Bug reports, ideas, documentation fixes, and pull requests are all welcome.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md). To report a security problem, follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## Ways to help

- **Report a bug.** [Open a bug report](https://github.com/Cosmos-0118/Parley/issues/new/choose) with your Parley version, Windows build, and steps to reproduce. Include the end of `%LOCALAPPDATA%\Parley\parley.log`, with phone numbers and proxy credentials removed.
- **Suggest a feature.** Describe the problem first. Parley is deliberately small, so features that add background cost need a strong case.
- **Send a pull request.** For anything larger than a small fix, open an issue first so we can agree on the approach.

## Development setup

You need Windows 10/11 x64, the [Rust toolchain](https://rustup.rs/) (stable, 1.92 or newer), and Visual Studio Build Tools with the *Desktop development with C++* workload. Parley links Win32 and WebView2, so it only builds on Windows.

```powershell
git clone https://github.com/Cosmos-0118/Parley.git
cd Parley
cargo build --release
.\rebuild.ps1   # stop a running copy, clean, rebuild, and relaunch
```

## Checks

CI runs these on every pull request. Run them locally first:

```powershell
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Keep `Cargo.lock` committed and in sync (`--locked` fails otherwise).

## Pull requests

- Keep each pull request to one change. Unrelated cleanups go in their own.
- Add or update tests for behavior you change; pure parsing and policy code (`config`, `hotkey`, `webview/policy`, `webview/filter`) is easy to cover.
- If a setting is added or changed, update the bundled `DEFAULT_CONFIG` comments in `src/config.rs` and the README.
- Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md) for user-visible changes.
- Use conventional commit prefixes (`feat:`, `fix:`, `docs:`, `chore:`, `ci:`); release notes are grouped by them.

## Releasing (maintainers)

1. Set `version` in `Cargo.toml`, run `cargo check` so `Cargo.lock` updates, and move the **Unreleased** changelog entries under the new version.
2. Optionally write `.github/release-notes/vX.Y.Z.md`; it becomes the release body. Without it, GitHub generates notes.
3. Merge to `main` once CI is green, then tag and push:

   ```powershell
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

The [Release workflow](.github/workflows/release.yml) refuses a tag that does not match `Cargo.toml`, runs the full checks, builds `Parley-X.Y.Z-win-x64.zip`, writes `SHA256SUMS.txt`, attests build provenance, and publishes the GitHub Release. Tags with a suffix such as `v0.2.0-rc.1` publish as prereleases. To rebuild an existing tag, run the workflow manually with that tag.

## Repository settings (one-time)

- Branch protection on `main`: require the **CI result** status check.
- Enable Dependabot alerts and security updates, private vulnerability reporting, and code scanning.
