## What changed and why

<!-- Describe the change and the problem it solves. Link the issue it closes, for example "Closes #123". -->

## How it was tested

- [ ] `cargo fmt --check` is clean
- [ ] `cargo clippy --all-targets --locked -- -D warnings` is clean
- [ ] `cargo test --locked` passes
- [ ] Added or updated tests for the changed behavior
- [ ] Ran the release build and checked the change in the running app

## Checklist

- [ ] The pull request stays focused on one change; unrelated edits are left out.
- [ ] Updated `Cargo.lock` if dependencies changed.
- [ ] Updated `README.md` and the bundled config comments if user-visible behavior or settings changed.
- [ ] Added an entry under "Unreleased" in `CHANGELOG.md` for user-visible changes.
