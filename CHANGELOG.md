# Changelog

All notable changes to **SpeedIA Router** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added — Stage 0: Repository Foundation & Pure Contracts
- Initialized Git repository on `main` (`MIT` license) and Rust 2024 workspace (`resolver = "3"`) with four crates: `speedia-router-protocol`, `speedia-router-core`, `speedia-router-net`, and `speedia-router`.
- Implemented `speedia-router-protocol` (100% pure, no network or filesystem access):
  - Independent `NETWORK_VERSION = "0.1.0"` with SemVer compatibility checker.
  - Strict versioned JSON contracts (`#[serde(deny_unknown_fields)]`, bounded sizes, semantic validators): `speedia.router_config.v1`, `speedia.router_identity.v1`, `speedia.router_peers.v1`, `speedia.router_agents.v1`, and `speedia.router_net_bench.v1`.
  - Strict `speedia-hw-profile` v1 parser and validator with 1:1 parity to `SpeedIA-Web/src/schemas/hw-profile.ts` (4096-byte cap, PII/unknown/prototype key rejection, dedicated-GPU VRAM check, C0/DEL/C1 control-character rejection, and `cpuModel` sanitization).
  - Typed wire protocol messages (`Hello`, `HelloAck`, `InventoryUpdate`, `Waiting`, `Cancel`, `SetPaused`, `Ping`, `Pong`, `Error`) with bounded serialization/deserialization.
- Implemented `speedia-router-core` foundation:
  - Isolated per-user directory resolution (`io.github.dahl13` / `SpeedIA` / `SpeedIA-Router`) plus `portable.flag` (`./data/{config,cache,logs}`) with fail-closed behavior and no `%TEMP%` fallback (Decision D6).
  - Read-only helper for optional local `SpeedIA-Desktop` metadata (`engine.json` and `speedia-hw-profile` v1).
  - Hardened atomic persistence (`write_atomic_unique` with `sync_all`, symlink refusal, Windows sharing-violation retry), bounded UTF-8 reads, owner-only permissions (`0o700`/`0o600` on Unix and protected owner-only NTFS DACL on Windows), `.corrupt.*.bak` quarantine, fail-closed loader mode, and newer-schema protection (`D18`, including bounded prefix peek for oversized future-schema files).
- Created `speedia-router-net` skeleton enforcing `rustls` with the `ring` cryptographic provider (TLS 1.3 only, banning `aws-lc-rs`/`aws-lc-sys` in `deny.toml` for cmake/nasm-free Windows MSVC builds).
- Built initial `speedia-router` CLI binary supporting `--version` (app version + `NETWORK_VERSION`) and `info [--json]`, plus CLI integration smoke tests.
- Configured `deny.toml`, SHA-pinned GitHub Actions CI (`.github/workflows/ci.yml` with root `permissions: {}` and `persist-credentials: false`), `.github/dependabot.yml`, `LICENSE`, `.gitignore`, `.gitattributes`, `README.md`, `README.es.md`, `CONTRIBUTING.md`, and `SECURITY.md`.
