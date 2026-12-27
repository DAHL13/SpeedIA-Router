# Contributing to SpeedIA Router

Thank you for contributing to **SpeedIA Router**! Please follow these rules so the codebase remains clean-room MIT, secure on hostile LANs, deterministic to test in CI, and accessible.

## License & Clean-Room Rule

- All code in this repository is licensed under **MIT** and must pass `cargo deny check`.
- **Never copy or port code** from `GPL` or `AGPL` projects (for example, `AGPL-3.0-only` or `GPL-3.0-only` applications/libraries). All implementations must be original and all crate dependencies must satisfy [`deny.toml`](deny.toml).

## Development Setup

1. Install **Rust** (`stable`, edition 2024, with `rustfmt` and `clippy`).
2. Optional local audit tools (enforced in CI): `cargo-audit` and `cargo-deny`.
3. **Windows MSVC TLS rule:** Always configure `rustls` with the **`ring`** cryptographic provider (`default-features = false, features = ["ring", "std"]`, TLS 1.3). **Never** introduce `aws-lc-rs`, `aws-lc-sys`, or `aws-lc-fips-sys` (blocked in `deny.toml` so Windows MSVC builds require neither `cmake` nor `nasm`).

## Architectural & Security Rules

- **`speedia-router-protocol` stays 100% pure:** no `tokio`, no sockets, no filesystem access; every contract uses `#[serde(deny_unknown_fields)]` and bounded payload sizes.
- **`speedia-router-core` stays transport- and UI-agnostic:** routing policies, path resolution (no `%TEMP%` fallback — Decision D6), atomic storage, owner-only permissions, quarantine, and newer-schema protection (`D18`).
- **Private LAN & loopback boundaries:**
  - Client OpenAI API (`/v1/*`) and local control/Web Panel (`/api/*`) bind strictly to `127.0.0.1` in the MVP.
  - LAN transport accepts and dials private ranges only (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`, `fe80::/10`) over mandatory TLS 1.3 mTLS with mutual certificate pinning.
  - Zero telemetry, zero external internet calls, zero UPnP/NAT-PMP.
- **No prompts or secrets in logs:** never log prompt text, model outputs, pairing codes/tokens, API keys, local tokens, or private key material.
- **Production Rust discipline:** zero warnings and zero `clippy::unwrap_used` in production libraries and binaries (`--lib --bins`).
- **Decoupled `NETWORK_VERSION`:** only bump `speedia_router_protocol::NETWORK_VERSION` when wire-level Coordinator/Worker compatibility changes.

## Language & Localization

- Write code, identifiers, comments, commits, and technical documentation in **English**.
- User-facing UI strings (starting in Stage 5) must be localized in both `es` and `en` with full key parity and WCAG 2.1 AA compliance (`axe-core`).

## Commit Style

Use [Conventional Commits](https://www.conventionalcommits.org/) (e.g., `feat:`, `fix:`, `chore:`, `docs:`, `test:`, `ci:`).

## Required Checks Before Opening a PR

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo audit
cargo deny check
```
