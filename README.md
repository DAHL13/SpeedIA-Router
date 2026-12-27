# SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator

[Leer en español (README.es.md)](README.es.md)

**SpeedIA Router** is a lightweight, MIT-licensed private LAN AI router that unites 2–3+ home or office PCs running `llama.cpp` or `Ollama` behind a single local OpenAI-compatible API on `127.0.0.1` — with mandatory TLS 1.3 mTLS encryption across your LAN, zero telemetry, zero internet traffic, and honest network measurement.

> **Status:** Stage 0 complete (repository foundation, pure versioned contracts `speedia.router_*.v1`, shared `speedia-hw-profile` v1 validator, hardened atomic storage with D18 protection, `rustls`/`ring` verification, CLI `info`/`--version`, and CI security/license gates). Networking, pairing, worker connectors, routing, and UI are built sequentially across Stages 1–8 — see [`docs/plan/PROGRESO.md`](docs/plan/PROGRESO.md).

---

## Core Design Principles

- **Measure, never sell hype:**
  - **Phase 1 (MVP — Mode A: Smart LAN Router):** Uses your desktop GPU from a thin laptop at 100% native speed, keeps distinct models warm across PCs, runs parallel requests without single-host queues, fails over automatically, and measures real LAN RTT, jitter, and encrypted bandwidth over mTLS.
  - **Phase 2 (Experimental — Mode B, Stage 10):** Tunnels `llama.cpp rpc-server` over mTLS to pool memory for a model that does not fit on one PC — strictly gated by honest LAN measurements and transparent throughput expectations.
- **Zero telemetry & private LAN only:** Client APIs (`/v1/*`) and local control APIs (`/api/*`) bind strictly to `127.0.0.1`. Node-to-node LAN links require TLS 1.3 mTLS (`rustls` + `ring`, mutual Ed25519 certificate pinning) on private RFC 1918 / ULA / link-local addresses only. Never opens UPnP or contacts external servers.
- **Decoupled from SpeedIA Desktop:** Read-only integration with local `SpeedIA-Desktop` metadata (`engine.json` and `speedia-hw-profile` v1) when present; `llama-server` and `ollama serve` stay strictly on `127.0.0.1`.

---

## Workspace Architecture

| Crate | Responsibility |
| --- | --- |
| `crates/speedia-router-protocol` | 100% pure (no network, no filesystem): `NETWORK_VERSION`, versioned JSON contracts (`speedia.router_*.v1`), strict `speedia-hw-profile` v1 parser, and typed wire messages. |
| `crates/speedia-router-core` | Path resolution (`ProjectDirs` + `portable.flag`, no `%TEMP%` fallback), read-only `SpeedIA-Desktop` helper, atomic writes, owner-only permissions (`0o700`/`0o600` Unix, NTFS DACL Windows), `.corrupt.*.bak` quarantine, and newer-schema protection (`D18`). |
| `crates/speedia-router-net` | Private LAN transport layer built on `rustls` with the `ring` cryptographic provider (TLS 1.3 only, never `aws-lc-rs`). |
| `crates/speedia-router` | Unified `speedia-router` CLI and daemon binary. |

---

## Brand Assets & Design System

- **Design System:** [`docs/design/SPEEDIA_DESIGN_SYSTEM.md`](docs/design/SPEEDIA_DESIGN_SYSTEM.md) (*Petrol & Cyan* palette on Zinc surfaces, coss ui `Frame`/`FramePanel`, native light/dark themes, strict CSP, WCAG 2.1 AA, bilingual `es`/`en`).
- **Official Brand SVGs (`Orbital-S` router variant):** [`assets/brand/router/`](assets/brand/router/) (11 official light/dark/monochrome SVG assets).

---

## Build, Test & Verify (from Source)

### Prerequisites

- **Rust** (`stable`, edition 2024, with `rustfmt` and `clippy`).
- **Windows:** MSVC Build Tools (no `cmake` or `nasm` required — `rustls` uses `ring`).
- **Audit tools (optional locally, enforced in CI):** `cargo-audit` and `cargo-deny`.

### Commands

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo audit
cargo deny check

# Run the CLI
cargo run -p speedia-router -- --version
cargo run -p speedia-router -- info
cargo run -p speedia-router -- info --json
```

---

## Documentation & Policies

- [Project Context & Architecture Plan](docs/plan/00_CONTEXTO_ROUTER.md)
- [Stage Progress Log](docs/plan/PROGRESO.md)
- [Design System](docs/design/SPEEDIA_DESIGN_SYSTEM.md)
- [Security Policy & LAN Threat Model](SECURITY.md)
- [Contributing Guide](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)
- [License (MIT)](LICENSE)
- Repository: <https://github.com/DAHL13/SpeedIA-Router>
