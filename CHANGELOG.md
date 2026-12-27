# Changelog

All notable changes to **SpeedIA Router** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added — Stage 1: Private-LAN Security, mTLS TLS 1.3 & Dual Pairing
- Implemented fail-closed `PeerStore` in `speedia-router-core` for `paired_peers.json` (`speedia.router_peers.v1`):
  - Constant-time SHA-256 certificate fingerprint lookup (`subtle::ConstantTimeEq`) scanning all stored peers without short-circuiting.
  - Atomic persistence with owner-only permissions (`0o600` / protected Windows NTFS DACL), Decision D18 newer-schema protection, `.corrupt.*.bak` quarantine, and locked fail-closed mode rejecting all lookups and mutations until operator recovery.
  - Silent key-swap prevention and atomic per-node revocation (`revoke_peer`).
- Implemented Ed25519 node identity lifecycle in `speedia-router-net`:
  - First-boot automatic Ed25519 key pair and self-signed X.509 v3 leaf certificate generation via `rcgen` (`ring` backend, zero `aws-lc-rs`, zero `cmake`/`nasm`).
  - Deterministic `node_id` derived from SHA-256(DER) of the certificate, atomic persistence of `node_identity.key` (owner-only) before `node_identity.json`, cryptographic key-to-certificate match verification on reload, `Zeroizing` key material, and redacted `Debug`.
- Implemented strict private-LAN IP filter (`LanPolicy`) allowing only RFC 1918 IPv4 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) and IPv6 ULA/link-local (`fc00::/7`, `fe80::/10`, including IPv4-mapped IPv6 unwrapping), rejecting public WAN, multicast, unspecified, and loopback addresses by default (loopback permitted strictly via opt-in `allow_loopback_for_tests` in Rust test harnesses).
- Implemented mandatory TLS 1.3 mTLS transport (`MtlsServer`, `connect_mtls`, `MtlsSession`) over `rustls` + `ring`:
  - Custom client and server `rustls` certificate verifiers enforcing TLS 1.3, Ed25519 handshake signature verification (`verify_tls13_signature`), and live constant-time pinning against active `PeerStore` entries.
  - Disabled TLS 1.3 session tickets and session resumption (`send_tls13_tickets = 0`, `NoServerSessionStorage`, `Resumption::disabled()`) so revocations cannot be bypassed.
  - Concurrency semaphore, handshake/read/write timeouts, bounded length-prefixed framing (`MAX_WIRE_FRAME_BYTES`), `Hello`/`HelloAck` with `NETWORK_VERSION` compatibility negotiation, and immediate active-session termination on `revoke_peer(node_id)`.
- Implemented dual anti-MITM & anti-brute-force pairing (`PairingServer`, `pair_join_manual`, `pair_join_cli_token`, `PairingStateMachine`):
  - Injectable `Clock` (`SystemClock` / `ManualClock`) enforcing default-closed window, 120-second TTL, 5-attempt temporary lockout, and single-use consumption.
  - **Flow A (Visual/Manual):** 8-character unambiguous code (`23456789ABCDEFGHJKMNPQRSTUVWXYZ`, `XXXX-XXXX`) generated with rejection sampling over OS CSPRNG (`getrandom`) + RFC 5705 TLS 1.3 exporter SAS (`speedia-router-pair-sas-v1` + sorted certificate SHA-256 digests) confirmed concurrently by both sides before pinning.
  - **Flow B (1-line CLI token):** single-use `spdr-pair-v1:<base64url>` token carrying `ip:port`, full SHA-256 certificate pin, and 128-bit secret; TLS 1.3 pinned verifier aborts any MITM before transmitting the secret.
  - Redacted and zeroized secret wrappers (`PairingCode`, `PairingToken`, `PairingSecret`) preventing log leakage.
- Added Stage 1 CLI subcommands to `speedia-router`: `pair listen`, `pair join <ip:port>`, `pair join --token <token>`, `peers list [--json]`, `peers revoke <node_id> [--json]`, and global `--data-dir <DIR>`.
- Added hermetic Stage 1 CI integration test suites covering Flow A/B pairing, real TLS 1.3 MITM proxy interception, brute-force lockout and 121-second simulated clock expiration, intruder rejection, live per-node revocation isolation, private-LAN IP filtering, fail-closed corrupt store handling, `NETWORK_VERSION` mismatch, concurrency/frame caps, global `TRACE`-level anti-log-leak verification, and CLI guardrails.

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
