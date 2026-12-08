# Agent guide

gliff-win is a Windows client for [Gliff](https://github.com/omacom/gliff) over stock OpenSSH and the pinned `gliff-server` protocol.

- Run `scripts/check` (`scripts/check --host-only` while editing; `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test -p gliff-windows --locked` on Windows).
- Do not claim native Windows UI journeys passed from host-only checks.
- Do not merge PRs, push `v*` tags, or publish releases without maintainer approval.
