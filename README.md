<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/router/speedia-router-lockup-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/router/speedia-router-lockup-light.svg" />
    <img src="assets/brand/router/speedia-router-lockup-light.svg" alt="SpeedIA Router" width="320" />
  </picture>
</p>

# SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator

[Leer en español (README.es.md)](README.es.md) · [Official Website (SpeedIA Web)](https://speedia-web.pages.dev/en/router/)

**SpeedIA Router** is a lightweight, MIT-licensed private LAN AI router that unites 2–3+ home or office PCs running `llama.cpp` or `Ollama` behind a single local OpenAI-compatible API on `127.0.0.1` — with mandatory TLS 1.3 mTLS encryption across your LAN, zero telemetry, zero internet traffic, and honest network measurement.

> **Version:** `v0.1.2` (Pre-release / Alpha — Mode A: Smart Private LAN AI Router). Ready for real 2-PC validation — see [`docs/manual-testing.md`](docs/manual-testing.md) and [`docs/audit/AUDITORIA_MVP_v0.1.0.md`](docs/audit/AUDITORIA_MVP_v0.1.0.md).

---

## What SpeedIA Router Really Does (No Hype)

### Included in `v0.1.2` (Pre-release / Alpha — Phase 1: Mode A, Smart LAN Router)

- **Use your desktop GPU from a thin laptop at 100% native speed:** Run coding agents or chat UIs on PC 1 (`127.0.0.1:4667/v1`) while heavy inference executes on PC 2's GPU over encrypted LAN mTLS.
- **Keep distinct models warm across PCs:** Route light requests to a fast model and heavy/long-context requests to a larger model across your home machines with automatic conversation affinity.
- **Parallelism & transparent failover:** Run concurrent requests across nodes with bounded queues, immediate mid-stream cancellation, graceful node pause/drain, and transparent pre-first-token failover when a Worker goes offline.
- **Honest LAN network measurement (`bench-net`):** Measure real encrypted RTT (`p50`/`p95`), jitter, and incompressible throughput over mTLS with clear Green / Yellow / Red verdicts and anti-interference protection (never competes with active inference).
- **Hardened private-LAN security:** Zero telemetry, zero WAN traffic, IPv4-mapped IPv6/public IP rejection, mandatory TLS 1.3 mTLS (`rustls` + `ring`) with mutual Ed25519 certificate pinning, MITM-resistant dual pairing (visual 8-char code + TLS exporter SAS, or single-use 1-line CLI token), fail-closed trust stores, and zero prompt/secret logging.
- **Simple View + Advanced Mode + Lightweight Desktop Tray App:** Clean bilingual (`es`/`en`) WCAG 2.1 AA interface served locally from memory, plus a zero-LAN Tauri 2 tray app for PC 1 and a standalone headless CLI (`--no-ui`) for PC 2.

### What It Does **Not** Do in `v0.1.2`

- **It does not pool VRAM/RAM across PCs yet:** Experimental tensor/layer splitting (`Mode B` via `llama.cpp rpc-server` tunnelled over mTLS) is **Post-MVP (Stage 10)** and will be gated strictly by measured Gigabit LAN benchmarks, because Wi-Fi cannot sustain distributed tensor inference cleanly.
- **It never exposes your models to the internet:** `/v1/*` and `/api/*` bind strictly to `127.0.0.1`, and `llama-server`/`ollama serve` remain strictly on `127.0.0.1`.

---

## Screenshots

> Screenshots automatically adapt to your GitHub light/dark theme and show a 2-PC private LAN setup (`Workstation-Laptop` + `Desktop-RTX`).

### Simple View — Dashboard & Encrypted LAN Benchmark

Single local OpenAI endpoint (`127.0.0.1:4667/v1`), routing preset selector, connected LAN PCs (including SpeedIA Desktop read-only bridge status), and real encrypted mTLS `bench-net` results (`RTT p50/p95`, jitter, and bandwidth).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/dashboard-en-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/dashboard-en-light.webp" />
    <img src="docs/screenshots/dashboard-en-light.webp" alt="SpeedIA Router Simple View dashboard showing local endpoint, routing presets, connected LAN PCs, and Green encrypted network benchmark verdict" width="880" />
  </picture>
</p>

### Secure mTLS Pairing (`+ Add another PC`)

MITM-resistant pairing over private LAN with automatic mDNS presence detection, Windows Private-Network firewall guidance, 8-character visual code + TLS 1.3 exporter SAS verification, or 1-line CLI token for headless Linux workers.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/pairing-en-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/pairing-en-light.webp" />
    <img src="docs/screenshots/pairing-en-light.webp" alt="SpeedIA Router Add another PC pairing dialog showing mDNS LAN discovery, private firewall notice, and 8-character pairing code" width="820" />
  </picture>
</p>

### Advanced Mode — Fallback-Chain Aliases & Scoped App Keys

Define custom ordered fallback chains across PCs and models (`coding-pro`, `quick-chat`), and issue isolated `spdr-*` API keys per client (OpenCode, Continue, Cline, Open WebUI) with optional `max_tokens` caps and ready-to-paste recipes.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/advanced-aliases-agents-en-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/advanced-aliases-agents-en-light.webp" />
    <img src="docs/screenshots/advanced-aliases-agents-en-light.webp" alt="SpeedIA Router Advanced Mode showing built-in and custom fallback-chain model aliases and scoped spdr-* app keys" width="880" />
  </picture>
</p>

### Advanced Mode — Live Observability & Local Diagnostics (`Doctor`)

Real-time aggregate `RTT`, `TTFT`, `tok/s`, and queue telemetry with zero prompt logging, paired with local loopback engine (`llama-server`, `ollama serve`) and LAN peer TCP diagnostics.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/advanced-observability-doctor-en-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/advanced-observability-doctor-en-light.webp" />
    <img src="docs/screenshots/advanced-observability-doctor-en-light.webp" alt="SpeedIA Router Live Observability metrics table with zero prompt text badge and Doctor diagnostics panel" width="880" />
  </picture>
</p>

---

## Downloads & Verification

Download official release bundles from **GitHub Releases**:
- <https://github.com/DAHL13/SpeedIA-Router/releases>

### Which package goes on which PC?

| Computer | Role | Recommended Package |
| --- | --- | --- |
| **PC 1 (Equipo 1)** | Coordinator / Your main laptop or workstation (Desktop App + System Tray + Web Panel + `/v1/*` API) | **Windows x64:** `SpeedIA-Router-0.1.2-windows-x64-setup.exe` (per-user installer, no admin, `es`/`en`), `SpeedIA-Router-0.1.2-windows-x64.msi`, or `SpeedIA-Router-0.1.2-windows-x64-portable.zip` |
| **PC 2 (Equipo 2)** | Headless GPU Worker (runs `llama-server` / `ollama serve` on `127.0.0.1` + `speedia-router serve --mode worker --no-ui`) | **Windows x64:** `SpeedIA-Router-0.1.2-windows-x64-cli.zip`<br>**Linux x86_64:** `SpeedIA-Router-0.1.2-linux-x86_64-cli.tar.gz` |

> **Windows SmartScreen Notice:** Community open-source releases are currently **unsigned** (no commercial EV code-signing certificate yet). Windows SmartScreen may display *"Windows protected your PC / Unknown publisher"* on first launch. **Always verify the SHA-256 checksum** against `SHA256SUMS.txt` from the GitHub Release page before selecting *More info -> Run anyway*, or build directly from source below.

### Verify `SHA256SUMS.txt` before running

**Windows (PowerShell):**
```powershell
Get-FileHash -Algorithm SHA256 .\SpeedIA-Router-0.1.2-windows-x64-setup.exe
Get-Content .\SHA256SUMS.txt
```

**Linux:**
```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

---

## Quick Start (PC 1 + PC 2)

### 1. On PC 2 (GPU Worker)

1. Start `llama-server` (`127.0.0.1:8080`) and/or `ollama serve` (`127.0.0.1:11434`) locally.
2. **Easy option (interactive guided CLI):** run `.\speedia-router.exe` (or double-click it on Windows; on Linux: `./speedia-router`). It guides you step by step through engine & LAN checks, code/SAS or 1-line token pairing, and a live Worker console with `[P]` pause/resume, `[R]` refresh models, and `[Q]` stop shortcuts.
3. **Direct command option (scripts / SSH):**
   - Check private LAN & local engines with `.\speedia-router.exe doctor`.
   - Open a one-time 120-second pairing window (prints both the `XXXX-XXXX` visual code and the 1-line `spdr-pair-v1:...` CLI token):
     ```powershell
     .\speedia-router.exe pair listen --role worker --name "Desktop-GPU"
     ```
     *(On Linux: `./speedia-router pair listen --role worker --name "Linux-GPU"`)*
   - Once paired, run the lightweight Worker daemon (no Web Panel port, no `local.token`):
     ```powershell
     .\speedia-router.exe serve --mode worker --no-ui
     ```

### 2. On PC 1 (Your Workstation / Laptop)

1. Launch **SpeedIA Router** (`speedia-router-app.exe` via installer/portable ZIP, or `speedia-router serve --mode both --open-panel`).
2. Click **+ Add PC**, enter the code from PC 2 (confirming the matching SAS on both screens) or paste the 1-line `spdr-pair-v1:...` CLI token.
3. Click **Test LAN speed** to measure real encrypted RTT, jitter, and bandwidth.
4. Point your AI tools to `http://127.0.0.1:4667/v1` (create scoped `spdr-*` API keys in **Advanced Mode -> Apps / Agents**).

---

## Client Connection Recipes (`http://127.0.0.1:4667/v1`)

> **Tip for 8 GB GPUs:** Create a dedicated agent key in **Advanced Mode -> Apps / Agents** and set an optional `max_tokens_cap` (for example `1024` or `2048`) so runaway IDE requests cannot exhaust VRAM.

### OpenCode

```json
{
  "$schema": "https://opencode.ai/config.json",
  "provider": {
    "speedia-router": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "SpeedIA Router (LAN)",
      "options": {
        "baseURL": "http://127.0.0.1:4667/v1",
        "apiKey": "spdr-opencode-..."
      },
      "models": {
        "auto": { "name": "SpeedIA Auto" },
        "speedia/fast": { "name": "SpeedIA Fast" },
        "speedia/heavy": { "name": "SpeedIA Heavy" }
      }
    }
  }
}
```

### VS Code + Continue (`config.yaml`)

```yaml
models:
  - name: SpeedIA Router (Auto)
    provider: openai
    apiBase: http://127.0.0.1:4667/v1
    apiKey: spdr-continue-...
    model: auto
    defaultCompletionOptions:
      maxTokens: 1024
```

### Cline / Roo Code

- **API Provider:** `OpenAI Compatible`
- **Base URL:** `http://127.0.0.1:4667/v1`
- **API Key:** `spdr-cline-...`
- **Model ID:** `auto` (or `speedia/heavy`, `speedia/fast`, or a specific model name)

### Open WebUI

- **OpenAI API Base URL:** `http://127.0.0.1:4667/v1`
- **API Key:** `spdr-openwebui-...`
- Click **Refresh Models** to load `auto`, `speedia/fast`, `speedia/heavy`, and all discovered LAN models.

---

## Workspace Architecture

| Component | Responsibility |
| --- | --- |
| `crates/speedia-router-protocol` | 100% pure (zero network/FS): `NETWORK_VERSION`, versioned JSON contracts (`speedia.router_*.v1`), `speedia-hw-profile` v1 validator, and bounded wire frames. |
| `crates/speedia-router-core` | Paths (`ProjectDirs` + `portable.flag`), read-only `SpeedIA-Desktop` loader, atomic owner-only storage (`D18`), `InstanceLock`, fail-closed `PeerStore` & `AgentStore`, pure `RoutingEngine`, `NetBenchStore`, and `MetricsRegistry`. |
| `crates/speedia-router-net` | Strict private-LAN IP filter, TLS 1.3 mTLS (`rustls` + `ring`), dual pairing, loopback `llama.cpp`/`Ollama` connectors, `WorkerAgent`, `Coordinator`, passive heartbeat, active `net_bench`, hardened `/v1/*` OpenAI API, and hardened `/api/*` Local Control API. |
| `crates/speedia-router` | Unified `speedia-router` CLI/daemon binary with compile-time embedded Web Panel (zero GUI/Tauri dependencies; runs cleanly headless on Linux and Windows). |
| `src-tauri` (`speedia-router-app`) | Lightweight Tauri 2 desktop window + bilingual tray shell (zero LAN/TLS/reqwest deps; OS Job Object / process-group child containment). |
| `ui` | React 19 + TypeScript + Vite 8 + Tailwind CSS v4 bilingual (`es`/`en`), strict-CSP, WCAG 2.1 AA Web Panel. |

---

## Build, Test & Package from Source

### Prerequisites

- **Rust** (`stable`, edition 2024, with `rustfmt` and `clippy`).
- **Node.js** (`22+` / `24`) for building `ui/`.
- **Windows:** MSVC Build Tools (no `cmake` or `nasm` required — `rustls` uses `ring`). Optional NSIS 3 + WiX v3 for building `.exe` / `.msi` installers.
- **Linux (desktop build only):** `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf` (not needed for headless `speedia-router` CLI).
- **Security/license tools:** `cargo-audit`, `cargo-deny`, Python 3.

### Verification & Packaging Commands

```powershell
# 1. Build & test UI (includes WCAG 2.1 AA axe-core & CSP check)
Push-Location ui
npm ci
npm run typecheck
npm run test
npm run build
npm audit --audit-level=moderate
Pop-Location

# 2. Rust format, lint, tests & supply-chain audit
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo build --locked -p speedia-router
cargo test --locked --workspace
cargo deny check
cargo audit
python scripts/generate-third-party-licenses.py --check

# 3. Reproducible release packages (output in dist/release/, gitignored)
./scripts/package-windows.ps1   # Windows x64: setup.exe, .msi, portable.zip, cli.zip, SHA256SUMS.txt
# bash ./scripts/package-linux.sh  # Linux x86_64: cli.tar.gz, SHA256SUMS-linux.txt
```

---

## Documentation & Policies

- [Manual Testing Guide (2 Real PCs: Wi-Fi & Ethernet)](docs/manual-testing.md)
- [MVP v0.1.0 Security & Quality Audit Report (ES)](docs/audit/AUDITORIA_MVP_v0.1.0.md)
- [Security Policy & LAN Threat Model](SECURITY.md)
- [Design System](docs/design/SPEEDIA_DESIGN_SYSTEM.md)
- [Official Brand Assets (`assets/brand/router/`)](assets/brand/router/)
- [Project Context & Architecture Plan](docs/plan/00_CONTEXTO_ROUTER.md)
- [Stage Progress Log](docs/plan/PROGRESO.md)
- [Contributing Guide](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)
- [Third-Party Software Licenses](THIRD_PARTY_LICENSES.txt)
- [License (MIT)](LICENSE)
- Official Website: <https://speedia-web.pages.dev/en/router/>
- Repository: <https://github.com/DAHL13/SpeedIA-Router>
