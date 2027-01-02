# Changelog

All notable changes to **SpeedIA Router** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.2] - 2027-01-02

### Added — Guided Interactive Terminal CLI (`speedia-router` / `speedia-router menu`)
- **State-aware interactive terminal experience (`crates/speedia-router/src/cli/interactive/`):** Running `speedia-router` without arguments in an interactive TTY (or via `speedia-router menu` with optional `--lang es|en` / `SPEEDIA_LANG`) now launches an inline terminal assistant designed for headless PC 2 GPU Workers and CLI-first users, while preserving exact non-TTY script/CI behavior (`--help` + exit code `2`, zero ANSI escapes).
- **Brand identity & inline ergonomics (`logo.rs`, `theme.rs`, `widgets.rs`, `i18n.rs`):**
  - High-resolution TrueColor `Orbital-S` terminal mark (`18×20` pixels -> 9 lines) derived from `assets/brand/router/speedia-router-transparent-dark.svg` in Petrol & Cyan with clean ASCII / `NO_COLOR` fallback.
  - Inline widgets without alternate screen so pairing codes (`XXXX-XXXX`), 1-line tokens (`spdr-pair-v1:...`), and agent keys (`spdr-*`) remain selectable and copyable; RAII terminal cleanup (`RawModeGuard`) and immediate animated loading spinners (`SpinnerGuard` / `with_spinner` / `clear_and_spin`) preventing blank transition screens.
  - Automatic bilingual (`es` / `en`) OS locale detection with instant `L` language toggling, plus Windows double-click console detection (`GetConsoleProcessList`) to keep the window readable on fatal error.
- **Complete PC 2 Worker & Coordinator workflows (`worker_flow.rs`, `coordinator_flow.rs`, `menus.rs`):**
  - State-aware routing across four views: first-run onboarding (**View A**), role-adapted daily menu (**View B**), live remote control when another daemon holds `InstanceLock` (**View C**), and fail-closed trust-store recovery (**View D**).
  - PC 2 Worker onboarding (local engine & LAN pre-check, display name, 120 s mTLS pairing window with visual code + 1-line token + interactive SAS confirmation) and live headless Worker console with `[P]` pause/resume, `[R]` refresh models, and `[Q]` stop/return hotkeys.
  - Coordinator / Both onboarding, `pair join` (mDNS picker, 1-line token, or manual `IP:PORT` + SAS), bilingual `bench-net` traffic-light verdicts, API agent key management (`spdr-*`), visual `doctor` with optional TCP reachability probe, paired-peer management, D18-safe `router_config.json` settings editor, system info, and live Coordinator console (`[O]` open Web Panel, `[P]` local pause, `[Q]` stop).
- **Supply chain & packaging metadata:**
  - Added MIT-licensed `crossterm 0.29.0` (`default-features = false`, `events`/`windows`/`bracketed-paste`, zero GUI/Tauri/`aws-lc` dependencies in `speedia-router`) and synchronized `THIRD_PARTY_LICENSES.txt` (461 Rust crates, 10 UI runtime packages).
  - Updated `src-tauri/tauri.conf.json` homepage metadata to `https://speedia-web.pages.dev/en/router/`.
  - Preserved `NETWORK_VERSION = "0.1.0"` and all persisted JSON v1 schemas intact.

## [0.1.1] - 2026-12-30

### Added — Read-Only Local Bridge with SpeedIA Desktop (`speedia.engine_session.v1`)
- **Read-only local session discovery (`speedia-router-core`):** Added bounded `engine_session.json` reading (`MAX_DESKTOP_ENGINE_SESSION_BYTES = 4096`) via `DesktopReadOnlyPaths::engine_session_path` and `read_engine_session_bounded`, `DesktopEngineSession` (redacted `Debug`, `Zeroizing<String>`, no `Serialize`), `parse_desktop_engine_session` (strict v1 with D18 ignore for `vN > 1`), `active_engine_kind` in `parse_desktop_engine_ports`, and `#[serde(skip)]` `DesktopSnapshot.active_session`. Never writes, modifies, deletes, or quarantines `SpeedIA-Desktop` files.
- **Loopback Bearer auth & hot key rotation (`speedia-router-net`, `speedia-router`):** Attached `Authorization: Bearer` headers (`HeaderValue::set_sensitive(true)`) strictly on loopback (`127.0.0.1`) `llama-server` requests; added `401` detection on `/health`, `/props`, `/slots`, `/v1/models`, and pre-first-chunk `loopback_stream_inference` (`StreamOutcome.auth_rejected`), dynamic `WorkerAgent` session reload with single `401` retry, and Windows connect-timeout separation in `loopback_json_request`.
- **Portable config, diagnostics & UX (`speedia-router-protocol`, `speedia-router-net`, `ui/`):** Added optional `desktop_config_dir` on `RouterConfigV1` with `validate_local_desktop_config_dir` and live updates; added `POST /api/v1/nodes/refresh`; surfaced `LocalEngineHint` states (`no_engine_running`, `desktop_auth_required`, `desktop_bridge_ready`) and bilingual UI badges; extended `DoctorReport` (`desktop_engine_session_active`) and `EngineCheckReport` (`auth_required`). Preserved `NETWORK_VERSION = "0.1.0"` and `WorkerInventory` wire compatibility intact.
- **Tests:** Added `tests/fixtures/fake_llama_server.rs` API key controls, `crates/speedia-router-net/tests/desktop_bridge.rs`, expanded `stage8_log_privacy.rs` (`TRACE`-level zero-leak verification for bridge keys and `"Bearer "`), and UI coverage in `simple-view.test.tsx`, `advanced-mode.test.tsx`, and `a11y-wcag.test.tsx`.

### Hardened — Windows NTFS Directory Junction Protection
- Added `is_symlink_or_junction` across `speedia-router-core` (`storage.rs`, `paths.rs`, `config_store.rs`, `desktop.rs`) and `speedia-router-net::worker` to reject NTFS directory junctions and symlinks without following or modifying targets.
- Added real Windows `mklink /J` regression test `desktop::tests::rejects_windows_ntfs_directory_junction_without_reading_or_modifying_target`.

### Fixed — Live SSE In-Flight / Agent Counters & UI Polish
- **Live SSE updates (`crates/speedia-router-net/src/coordinator/dispatch.rs`):** Emitted `nodes_changed_tx.send(())` when acquiring a worker slot (after `drop(workers)`), on `Drop for WorkerInFlightPermit`, and after `agents.record_request(...)` in `execute_chat` and `execute_embeddings` — keeping zero idle polling while immediately updating `in_flight` (`0 -> 1 -> 0`) and agent request counters in the UI. Added regression test `live_nodes_changed_signals_in_flight_transitions_and_agent_counters`.
- **UI polish (`ui/src/i18n/locales/{es,en}.json`):** Removed the duplicate literal `+ ` prefix on `advanced.agents.addBtn` (`"+ App / Agente"` -> `"Añadir App / Agente"`, `"+ App / Agent"` -> `"Add App / Agent"`) and updated corresponding UI test selectors.

## [0.1.0] - 2026-12-27

### Added, Hardened & Packaged — Stage 8: Integral Audit, Multi-Platform Packaging & MVP `v0.1.0`
- **Adversarial security, concurrency & privacy audit (`docs/audit/AUDITORIA_MVP_v0.1.0.md` — 0 unresolved Critical/High/Medium findings):**
  - **LAN, mTLS & Pairing:** Added `InboundSessionTerminator` + `PeerStore::reload_from_disk_if_changed()` (`500 ms` reconciliation ticker in `worker`/`both`) so headless CLI revocations immediately drop active mTLS sessions; moved `WorkerAgent::serve_session` reader onto a dedicated cancel-safe `reader_task` (`AbortTaskGuard`); bounded partial 4-byte frame header reads in `read_wire_message_idle`; gated `HeartbeatLinkState::on_pong` strictly on matching `pending_pings`; short-circuited Flow A SAS rejection (`tokio::select!`) to burn windows in `< 500 ms` even if a MITM stalls; zeroized Flow B wire secrets; gated Flow B against `sas_in_progress` and counted malformed secrets toward lockout; truncated >128 local models cleanly prioritizing `loaded == true`; filtered Unicode BiDi controls across engine errors, mDNS TXT names, and pairing rejections; capped `browse_lan_nodes` at 64 entries and propagated `disable_interface(IfKind::All)` errors.
  - **OpenAI `/v1/*`, Local Control `/api/*` & Coordinator:** Enforced single exact-port `Host` validation, `Origin`/`Sec-Fetch-Site` blocking, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, and `Content-Security-Policy` on `/v1/*`; switched `local_api` to strict `Sec-Fetch-Site` allowlist, duplicate-header rejection, `Drop` cleanup of `local.token`, serialized `config_write_lock` + `token_file_lock`, lockout accounting on forged cookies, `try_send` stalled-SSE eviction, `deny_unknown_fields` + atomic reservation + `AbortTaskOnDrop` on pairing routes, and strict `CoreError::public_message()` sanitization (`503` fail-closed / `409` D18); fixed `Coordinator` HoL stalling (`route_pending_nonblocking`), `Arc` cycle (`Weak<Coordinator>`), per-slot atomic `in_flight_local`, self-`node_id` rejection, and `NetBenchFinish` + `15 s` Worker idle watchdog; made `NetBenchStore::record_sample` disk-first.
  - **Core, CLI, Tauri Desktop Shell & UI:** Eliminated full filesystem paths (`path_label`) from errors/warnings; hardened Unix symlink TOCTOU (`dev`/`ino` checks, `symlink_metadata`, `try_lock_shared`); validated sibling host fields in `SpeedIA-Desktop` `engine.json`; resolved Windows `System32\rundll32.exe` via `GetSystemDirectoryW` without `PATH` fallback; gated `SPEEDIA_ROUTER_BIN` behind `#[cfg(any(debug_assertions, test))]`; hardened `src-tauri` `local_client.rs` against CRLF injection/timeouts and added localized fatal startup diagnostics; cleared stale `local.token` in `worker`/`--no-ui` modes and rejected `--mode worker --open-panel`; surfaced bilingual fail-closed alerts in `ui/src/App.tsx` and cleared `oneTimeSecret` on agent revoke/delete.
  - **New Stage 8 CI regression suites:** Added `crates/speedia-router-net/tests/stage8_security_audit.rs` (7 async integration tests) and isolated `TRACE`-level `crates/speedia-router-net/tests/stage8_log_privacy.rs` (verifying zero leaks of prompts, replies, API keys, tokens, SAS/manual codes, and local filesystem paths across logs, `DoctorReport`, and `LiveMetricsSnapshot`), plus expanded unit tests in `lan_filter`, `desktop`, `browser`, and `src-tauri`.
- **Supply chain & third-party licenses:**
  - Added deterministic generator/verifier `scripts/generate-third-party-licenses.py` (`--check`) and committed `THIRD_PARTY_LICENSES.txt` (453 Rust crates + 10 embedded UI runtime packages, 0 GPL/AGPL, 0 vulnerabilities across `cargo deny check`, `cargo audit`, and `npm audit --audit-level=moderate`).
- **Reproducible packaging & hardened CI/Release:**
  - Updated `src-tauri/tauri.conf.json` with complete v0.1.0 distribution metadata, license resources, per-user NSIS (`es`/`en`), and fixed WiX `upgradeCode`.
  - Added `scripts/installers/windows.nsi`, `scripts/installers/windows.wxs`, `scripts/package-windows.ps1` (generating `setup.exe`, `.msi`, `-portable.zip` with `portable.flag`, `-cli.zip`, and verified LF `SHA256SUMS.txt` in `dist/release/`), and `scripts/package-linux.sh` (`-linux-x86_64-cli.tar.gz` + `SHA256SUMS-linux.txt`).
  - Added hardened `.github/workflows/release.yml` (root `permissions: {}`, `contents: read` on package jobs with tag-to-manifest verification, separate `publish-release` with `contents: write`, 40-char SHA-pinned actions, immutable release creation, and `sha256sum -c SHA256SUMS.txt`) and added `timeout-minutes`, `--locked`, and Windows `speedia-router-app` tree isolation to `.github/workflows/ci.yml`.
- **Final bilingual documentation & 2-PC manual testing guide:**
  - Finalized `README.md`, `README.es.md` (honest Mode A scope, PC 1 vs PC 2 install, GitHub Releases / `SHA256SUMS.txt` verification, SmartScreen notice, and OpenCode/Continue/Cline/Open WebUI recipes), `SECURITY.md`, and `docs/manual-testing.md`.

### Fixed & Hardened — Stage 7A: Audit 3 Remediation (Tauri App, Tray, Supervisor & Locks)
- **`C1` — Deadlock-free desktop shutdown (`src-tauri/src/lib.rs`, `src-tauri/src/tray.rs`):** Split `TrayController::stop_async()` (non-blocking, safe on the main UI thread inside `RunEvent::Exit`) from `stop_and_join()` (executed on a dedicated `app-shutdown` thread via `initiate_clean_exit` while the Tauri event loop is still alive, before `app.exit(0)`), guarding UI calls in `tray-sync` with `exiting`.
- **`R1` — Resilient token rotation & WebView session recovery (`src-tauri/src/local_client.rs`, `src-tauri/src/tray.rs`):** Updated `LocalDaemonClient` to cache `token_path` + `token_generation: AtomicU64`, reload `local.token` from disk and retry **once** on `401 Unauthorized` (never retrying on `429`), zeroize bootstrap response bytes, and expose `rotate_tokens()`. `TrayController` re-bootstraps the WebView window in the background on reopen when `token_generation` changes or after 11 hours.
- **`R2` — Live stopped-daemon detection in tray (`src-tauri/src/supervisor.rs`, `src-tauri/src/tray.rs`):** Added `DaemonSupervisor::is_daemon_alive()` and `set_on_exit(...)` (firing immediately if already exited), and updated `tray-sync` to transition to `TraySnapshot::stopped(...)` with disabled daemon controls instead of displaying stale node counts.
- **`R3` — Preserve `preferred_node_id` from tray (`src-tauri/src/tray.rs`):** Added `resolve_tray_preset_target` so switching to `Balanced` or `Fastest` preserves the saved `preferred_node_id`, and switching to `PreferredNode` without one selects `first_selectable_node_id`.
- **`R4` — Bidirectional `pause_control.json` sync (`crates/speedia-router/src/cli/serve.rs`):** Updated `spawn_runtime_control_sync_task` to persist in-RAM pause/resume changes made via `LocalApiServer` (Tray/Web Panel) to `pause_control.json` (including a final flush on shutdown) and compare `PauseControlState` by equality (`O3b`, safe across clock adjustments).
- **`R5` — Fail fast on `mode: "worker"` in desktop app (`src-tauri/src/supervisor.rs`):** `DaemonSupervisor::start_with_binary_and_hook` inspects `router_config.json` before spawning and fails immediately with an actionable message pointing to `speedia-router serve --mode worker --no-ui`.
- **`O1`, `O2`, `O3` — Read-only lock probes, faster dev crypto & hardened helpers:** Made `InstanceLock::is_held` / `is_app_held` strictly read-only (`OpenMutexW(SYNCHRONIZE, ...)` on Windows, non-creating read probe on Unix); added `[profile.dev.package.ring] opt-level = 3` in `Cargo.toml`; wrapped `local_api/client.rs` response reads with `http_body_util::Limited` (128 KiB); and extracted shared `speedia_router_core::browser` (absolute `%SystemRoot%\System32\rundll32.exe` on Windows, detached child reaper on Unix).
- **Tests & Docs:** Added regression tests across `instance_lock.rs`, `browser.rs`, `tray.rs`, `containment_and_lock.rs` (`R1`, `R2`, `R5`), and `cli_smoke.rs` (`R4`), and archived Audit 3 in `docs/audit/AUDITORIA_3_etapa_7.md` + `docs/plan/ETAPA_7A_auditoria3-tauri-tray-supervisor.md`.

### Added — Stage 7: Lightweight Tauri 2 Desktop App + Tray (`speedia-router-app`) & Headless CLI (`--no-ui`)
- **Cross-platform single-instance lock & headless runtime control (`speedia-router-core`):**
  - Added `InstanceLock` (`acquire`, `acquire_app`, `is_held`, `is_app_held`) with distinct namespaces for the daemon (`Local\SpeedIA-Router-Instance-<32hex>` / `speedia-router.lock`) and desktop shell (`Local\SpeedIA-Router-App-<32hex>` / `speedia-router-app.lock`), using Win32 named mutexes on Windows and `File::try_lock` without unlink-on-drop on Unix.
  - Added owner-only `app_focus.signal` handoff helpers (`write_app_focus_signal`, `take_app_focus_signal`), `PauseControlState` (`pause_control.json`), and non-sensitive `RuntimeStateSnapshot` (`runtime_state.json`, removed on clean shutdown).
  - Added `CoreError::InstanceAlreadyRunning` and path helpers on `RouterPaths`.
- **Native-only graceful shutdown & loopback client helpers (`speedia-router-net::local_api`):**
  - Added `POST /api/v1/daemon/shutdown` requiring both `LocalApiScope::Administration` and `AuthKind::NativeToken` (rejecting browser cookies with `403 native_token_required`).
  - Added `try_query_local_api_port_alive` and `try_set_node_paused_via_local_api` in `local_api::client`, with integration coverage in `stage7_daemon_api.rs`.
- **Headless Equipo 2 CLI enhancements (`speedia-router`):**
  - Enforced `InstanceLock` on `worker` and `serve` before binding sockets or mutating state.
  - Added `speedia-router pause [--node <id>] [--json]`, `speedia-router resume [--node <id>] [--json]`, `status --watch [--interval <SECS>]`, Unix `SIGTERM` shutdown handling, and internal `--parent-stdin-watchdog` for parent-crash cleanup.
  - Made `serve --mode` optional (honoring `router_config.json`), wired `pause_control.json` + `runtime_state.json` live sync (zero Web Panel ports or `local.token` in `--mode worker --no-ui`), and added `stage7_headless_worker_no_ui_pause_resume_status_watch_and_doctor` and `stage7_single_instance_lock_rejects_second_daemon_without_corrupting_state` to `cli_smoke.rs`.
- **Tauri 2 desktop shell (`src-tauri/` — `speedia-router-app`, `[lib] name = "speedia_router_app_lib"`):**
  - Generated official desktop & tray icons (`32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.png`, multi-size `icon.ico`, `icon.icns`, `tray-mono-white.png`, `tray-mono-dark.png`) directly from `assets/brand/router/`.
  - Implemented zero-LAN loopback-only `LocalDaemonClient` (`std::net::TcpStream`, zero `speedia-router-net`/`rustls`/`mdns-sd`/`rcgen`/`reqwest` deps), strict exact-port navigation filtering (`is_allowed_panel_url`), `NewWindowResponse::Deny`, least-privilege capabilities (`permissions: []`), and strict CSP.
  - Implemented kernel process containment (`ContainedChild`: Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, Unix `setpgid` + Linux `PR_SET_PDEATHSIG(SIGTERM)`) and `DaemonSupervisor` with graceful shutdown fallback.
  - Implemented bilingual (`es`/`en`) system tray (`TrayController`) with live status summary, 3 routing presets, local node pause/resume (`mode = both`), minimize-to-tray toggle with explicit background tooltip, one-time browser panel launcher, and background `tray-sync` thread with `exiting`/`sync_lock` guards and 250 ms `app_focus.signal` consumption.
  - Removed `tauri-plugin-single-instance 2.5.5` after `cargo audit` flagged transitive `zbus 5.19.1` (`RUSTSEC-2026-0724`, Medium, plus 3 unmaintained warnings); replaced with clean-room `InstanceLock::acquire_app` + `app_focus.signal` (0 vulnerabilities, 0 warnings, 31 fewer crates).
  - Re-allowed permissive OSI licenses `Zlib` and `Apache-2.0 WITH LLVM-exception` in `deny.toml` for `tauri 2.13.1`.
  - Added `src-tauri/tests/containment_and_lock.rs` verifying force-kill Job Object containment, graceful `DaemonSupervisor` shutdown, and app/daemon lock coexistence.
- **CI workflow (`.github/workflows/ci.yml`):**
  - Added Tauri Linux system libraries to `clippy`/`tests`, built `speedia-router` before `cargo test --workspace`, and added dedicated `headless-cli` job verifying zero GUI/Tauri dependencies in `speedia-router`.

### Refactored — Stage 6B: Audit 2 Remediation (Structural Decomposition `O1`)
- **`O1` — Pure structural decomposition with zero behavior changes (public API, wire protocol, i18n keys, and all tests untouched):**
  - Converted `crates/speedia-router-net/src/coordinator.rs` (`2,404` lines) into `crates/speedia-router-net/src/coordinator/`: `mod.rs` (`375`), `session.rs` (`784`), `dispatch.rs` (`1,149`), and `bench.rs` (`166`), preserving 100% of re-exports in `crates/speedia-router-net/src/lib.rs` and enforcing `#![deny(clippy::unwrap_used)]`.
  - Split `crates/speedia-router-net/src/local_api/routes.rs` (down from `1,550` to `879` lines) by extracting `pairing_routes.rs` (`346`), `sse.rs` (`145`), and `views.rs` (`236`), keeping `advanced_routes.rs`, `assets.rs`, `auth.rs`, and `client.rs` untouched (re-exporting `SanitizedAgentSummary` from `routes.rs`).
  - Split `ui/src/components/advanced/AgentsAndRecipesPanel.tsx` (down from `805` to `360` lines) by extracting `AgentFormDialog.tsx` (`266`) and `AgentRecipesDialog.tsx` (`192`), sharing `copyTextWithFallback` and preserving `Dialog` focus restoration, error alerts, and zero inline styles.

### Fixed & Hardened — Stage 6A: Audit 2 Remediation (Local API, Net Bench, CLI & UI)
- **`C1` — Per-route timeout budgets in `LocalApiServer` (`local_api/mod.rs`):** Replaced the flat `15 s` `write_timeout` with `route_timeout(path, write_timeout, remote_workers)` (SSE unbounded, `/api/v1/pairing/join` `>= 30 s`, `/api/v1/pairing/confirm` `>= 100 s`, `/api/v1/bench-net/run` scaled `90..=300 s`).
- **`C2` — Strict mutual exclusion between LAN benchmarks and active inference (`coordinator.rs`, `net_bench.rs`, `worker.rs`):** `Coordinator::try_acquire_worker_slot` skips Workers with active benchmarks and `BenchGuard::drop` wakes queued requests via `queue_notify.notify_waiters()`; `WorkerAgent` coordinates `bench_in_progress: Arc<AtomicBool>` with `in_flight` (`SeqCst`) and `WorkerNetBenchSession::Drop` to reject concurrent `InferenceRequest`s with `WireErrorCode::WorkerBusy` (`retryable: true`) across all sessions.
- **`C3` — Disk-first config persistence (`local_api/routes.rs`):** `persist_router_config_if_set` validates and writes `router_config.json` before mutating `Coordinator` in RAM, mapping `CoreError::NewerSchema` (`D18`) to `409 Conflict` (`config_newer_schema`).
- **`R1` — Bounded secondary `503` semaphore (`local_api/mod.rs`):** Added `busy_semaphore` (`DEFAULT_LOCAL_API_MAX_BUSY_CONNS = 16`) so saturated `LocalApiServer` instances immediately drop excess TCP sockets without spawning unbounded tasks.
- **`R2` — Cancel pending SAS on dialog close/unmount (`ui/src/components/AddPcDialog.tsx`):** Tracks `sasPendingSessionIdRef` and sends best-effort `api.confirmPairing(sessionId, false)` when closing or unmounting before confirmation (cleared before explicit approve/reject to prevent duplicate calls).
- **`R3` — Safe disk fallback in `peers revoke` (`local_api/client.rs`, `cli/peers.rs`):** Added `revoke_peer_via_local_api_or_fallback` and `LocalRevokeAttempt` to warn on `stderr` and revoke directly in `paired_peers.json` when `local.token` is corrupt, stale, timed out, or rejected with `401`/`403`, while still propagating genuine daemon domain errors (`node_revoke_failed`/`invalid_node_id`).
- **`R4` — Live `mdns_enabled` & `preferred_lan_interface` coherence (`local_api/`, `cli/serve.rs`, `LoadAndNetworkPanel.tsx`):** Separated CLI `--no-mdns` (`force_disable_mdns`) from `cfg.mdns_enabled`, added `NetworkConfigHook` to reconcile `MdnsAnnouncer` live in `serve.rs`, returned `restart_required` from `POST /api/v1/config/network`, and displayed a bilingual warning when restart is required.
- **`R5` — Zero-copy `NetBenchBulk` send/decode & deterministic parallel bench tests (`mtls.rs`, `heartbeat.rs`, `coordinator.rs`, `net_bench.rs`, `stage4_net_bench.rs`):** Added `OutboundWireFrame::SharedNetBenchBulk` (`Arc<str>`, `Arc<[u8]>`) with reusable `frame_scratch` (keeping single-write TLS 1.3 record framing intact) and in-place `raw.drain(..header_len)` decoding, and serialized throughput tests in `stage4_net_bench.rs` via `BENCH_THROUGHPUT_LOCK` while keeping the `>= 800 Mbps` `Green` threshold under parallel `cargo test --workspace`.
- **`R6` — Safe JSON escaping & CRLF stripping in recipes (`ui/src/lib/recipes.ts`):** Serialized `generic` `curl` payloads with `JSON.stringify` before shell single-quote escaping, and stripped `\r`/`\n` across interpolated values (`open_webui`, `continue`, `generic`).
- **`R7` — Hardened `crates/speedia-router/build.rs`:** Rejected symlinked `ui/dist` directories and failed `release` builds when `ui/dist/index.html` is missing unless `SPEEDIA_ALLOW_EMPTY_UI=1` is set.
- **`O2`, `O3`, `O4` — CLI symmetry & UI polish:** Added symmetric `conflicts_with = "open_panel"` on `--no-ui` (`cli/mod.rs`); added visible `role="alert"` error handling in agent revoke/delete (`AgentsAndRecipesPanel.tsx`) and alias delete (`AliasesPanel.tsx`) confirmation dialogs; added bilingual `skipped_busy` badge (`nodes.benchSkippedBusy`) in `NodesSection.tsx`.
- **Tests:** Added `crates/speedia-router-net/tests/stage6a_audit2_regressions.rs` (5 tests covering `C1`, `C2`, `C3`, `R1`, `R4`), `r3_peers_revoke_falls_back_to_disk_on_corrupt_or_unauthorized_local_token_and_o2_conflict` in `cli_smoke.rs`, and `ui/src/__tests__/audit2-regressions.test.tsx` (3 tests covering `R6`, `R2`, `O3`, `R4`, `O4` + `axe-core` WCAG 2.1 AA).

### Added — Stage 6: Advanced Mode UI, Full i18n, WCAG 2.1 AA (`axe-core`) & Embedded Web Panel (`build.rs`)
- **Core & local control API extensions (`speedia-router-core`, `speedia-router-net::local_api`):**
  - Added atomic `AgentStore::update_agent` (rename, update/clear `pinned_model` and `max_tokens_cap`, strict validation) with unit coverage.
  - Added `local_api/assets.rs` (`EmbeddedAsset`, `find_embedded_asset`, `serve_embedded_asset`) serving compile-time embedded UI assets strictly from memory to authenticated browser sessions with full security headers and traversal rejection.
  - Added `local_api/advanced_routes.rs` exposing `GET /api/v1/config` (observation), `GET /api/v1/bench-net/history` (observation), `POST /api/v1/config/aliases` (rejecting reserved built-ins), `POST /api/v1/config/network`, `PATCH /api/v1/agents/{id}` (distinguishing omitted vs explicit `null`), `POST /api/v1/doctor` (strict `LanPolicy` pre-check), and `POST /api/v1/session/bootstrap` (strictly `NativeToken`-only; rejects browser cookies with `403`).
  - Extended `GET /api/v1/status` with queue/network config fields and emitted `agents_changed` SSE events on agent create/patch/revoke/delete.
- **Compile-time embedded Web Panel & `--open-panel` (`speedia-router`):**
  - Added D28-compliant `crates/speedia-router/build.rs` (skipping symlinks via `symlink_metadata`, dotfiles, and `.map` files) generating `EMBEDDED_UI_ASSETS` in memory (`src/embedded_ui.rs`).
  - Wired `EMBEDDED_UI_ASSETS` into `LocalApiServer` when `!args.no_ui` (leaving `--no-ui` completely listener-free and token-free).
  - Added `--open-panel` (conflicts with `--no-ui`) validating strict `http://127.0.0.1:<port>/?t=<hex>` loopback URLs before invoking `rundll32`/`open`/`xdg-open` without logging tokens.
- **Advanced Mode UI, deterministic formatting, full `es`/`en` parity & WCAG 2.1 AA (`ui/`):**
  - Built 6 cohesive components under `ui/src/components/advanced/`: `AliasesPanel` (built-in + custom `fallback_chain` editor with tool-support badges), `AgentsAndRecipesPanel` (`+ App / Agente`, one-time secret banner, edit/revoke/delete confirmations, and copyable recipes for `OpenCode`, `VS Code + Continue`, `Cline / Roo Code`, `Open WebUI`, and `Generic` with 8 GB GPU safe `max_tokens`), `LoadAndNetworkPanel` (`max_in_flight_per_worker`, `max_queue_depth`, physical LAN interface selector, filtered virtual-adapter disclosure, `mdns_enabled`, optional `hourly_net_bench`, and `net_bench_history.json` table), `LiveObservabilityPanel` (`RTT`/`TTFT`/`tok/s`/queues/`Waiting`/per-app counters/metadata-only activity with zero prompt text), `DoctorPanel`, and `AdvancedModePanel`.
  - Extended `ui/src/lib/format.ts` (`formatTokPerSec`, `formatApprox`, `formatTimestamp`), added pure `ui/src/lib/recipes.ts`, added `<h1 className="sr-only">` heading anchor in `App.tsx`, and achieved 100% non-empty `es`/`en` key parity in `es.json` and `en.json`.
  - Added `axe-core ^4.14.1` (`MPL-2.0`, `devDependencies`), `a11y-wcag.test.tsx` (mathematical CSS contrast verification >= 4.5:1 / 3.0:1 across light and dark tokens + **0 `axe-core` WCAG 2.1 AA violations** across Simple View, Advanced Mode, and modals), `advanced-mode.test.tsx`, `stage6_advanced_api.rs`, and embedded-UI/`--no-ui` CLI smoke coverage.
- **CI workflow (`.github/workflows/ci.yml`):**
  - Built `ui/dist` before Rust `clippy`, `tests`, and `check-macos` jobs using SHA-pinned `actions/setup-node`, and renamed the UI job to `UI Typecheck, Test, A11y & Build`.
- **Fixed:** `Dialog.tsx` now stores `onClose` in a ref (`useEffect` dependent strictly on `[open]`) and skips stealing initial focus if an element inside the dialog is already focused, preventing focus loss when typing in modal form fields; also added `useId()` ARIA IDs and a `Tab`/`Shift+Tab` focus trap.

### Added — Stage 5: Hardened Local Control API (`hyper 1.x`) & Unique UI Simple View (`ui/`)
- **Minimal Coordinator hooks (`speedia-router-net::coordinator`):**
  - Added `Coordinator::nodes_snapshot()` and `Coordinator::set_node_paused()` (sending `WireMessage::SetPaused(PauseControl { paused })` over live mTLS sessions or pausing in-process local Workers without altering `PeerStatus::Active` in `paired_peers.json`).
- **Hardened strictly loopback local control API (`crates/speedia-router-net/src/local_api/`):**
  - Bound strictly to `127.0.0.1:<port>` (disabled under `--no-ui`), with `hyper 1.13.1` configured using `TokioTimer::new()`, `header_read_timeout`, `max_headers`, total header-size check (`431`), `max_buf_size >= 8192`, `keep_alive(false)`, `Limited` body cap (`413`), body/write timeouts, and concurrency `Semaphore` returning explicit `503` responses under saturation.
  - Implemented `auth.rs` enforcing single-use 32-byte RAM bootstrap token (`?t=<token>` -> `302 Found` to `/` + `HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`), constant-time secret verification (`subtle::ConstantTimeEq`), mandatory `X-SpeedIA-Router-CSRF` on cookie-authenticated mutations, exact `Host: 127.0.0.1:<port>` / `Origin` / `Sec-Fetch-Site` D41 validation (rejecting `cross-site` and `same-site` cross-port requests), zero CORS headers, strict CSP + `Cache-Control: no-store` on every response, 5-failure/60s lockout (`429`), hot token rotation immediately closing open SSE streams, and explicit `observation` vs `administration` scopes.
  - Added owner-only `local.token` persistence/cleanup and `try_revoke_peer_via_local_api` client helper (`client.rs`), rejecting browser `Origin` or non-`none` `Sec-Fetch-Site` headers on native token auth.
  - Implemented scoped routes (`routes.rs`): `GET /api/v1/session`, `POST /api/v1/session/rotate`, observation (`GET /api/v1/status`, `/api/v1/nodes`, `/api/v1/metrics`, `/api/v1/events` SSE with zero idle polling), and administration (`POST /api/v1/config/preset`, `/api/v1/config/advanced-mode`, `/api/v1/nodes/{id}/pause|resume|revoke`, `/api/v1/pairing/start|join|confirm`, `/api/v1/bench-net/run`, `GET/POST /api/v1/agents`, `POST /api/v1/agents/{id}/revoke`, `DELETE /api/v1/agents/{id}`).
- **CLI integration (`speedia-router`):**
  - Added `--web-panel-port <PORT>` to `serve`, launching `LocalApiServer` when `!args.no_ui` (and skipping it cleanly with `--no-ui`).
  - Wired `peers revoke` to call `try_revoke_peer_via_local_api` when `local.token` is present so running daemons immediately disconnect revoked mTLS Workers.
- **Unique UI scaffold & complete Simple View (`ui/` — React 19 + TypeScript + Vite 8 + Tailwind CSS v4):**
  - Implemented exact semantic tokens, dark/light anti-FOUC theme (`public/theme-init.js`), and `coss ui` primitives (`Frame`, `Button`, `Badge`, `TrafficLightBadge`, `Alert`, `Dialog`, `Empty`, `SegmentedControl`, `Switch`) from `docs/design/SPEEDIA_DESIGN_SYSTEM.md` with zero inline styles/scripts and zero external CDNs.
  - Integrated official brand SVGs from `assets/brand/router/` via Vite `@brand` alias (`assetsInlineLimit: 0`) and `i18next` + `react-i18next` bilingual `es`/`en` parity.
  - Built Simple View: `Header` (with Advanced Mode switch anchor), `LocalEndpointCard` (`data-copy-state`), `PresetSelector` (3 presets + preferred node picker), `NodesSection` (traffic-light status, pause/resume, revoke confirmation dialog), `AddPcDialog` (mDNS + manual IP:port + Windows Firewall Private Network hint + Flow A code/SAS confirmation + Flow B CLI token), and `NetworkBenchCard` (Green/Yellow/Red verdict).
- **CI, Dependabot & Tests:**
  - Added SHA-pinned `ui` job (`actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38 # v6.5.0`) to `.github/workflows/ci.yml` and `npm` (`/ui`) updates to `.github/dependabot.yml`.
  - Added `stage5_local_api.rs`, `TRACE`-level `stage5_log_privacy.rs`, extended `cli_smoke.rs` (`--web-panel-port`, `--no-ui`), `ui/src/__tests__/simple-view.test.tsx`, and `ui/src/__tests__/csp-and-parity.test.ts`.
- **Fixed:** `formatDecimal` in `ui/src/lib/format.ts` no longer strips trailing zeros from integer values when `digits === 0` (e.g. `920 Mbps`).

### Added — Stage 4: Honest LAN Network Benchmark, Passive Heartbeat (`O2`) & Live Metrics
- **Protocol wire messages (`speedia-router-protocol`, keeping `NETWORK_VERSION = "0.1.0"`):**
  - Added bounded active benchmark envelopes (`NetBenchStart`, `NetBenchReady`, `NetBenchProbe`, `NetBenchProbeAck`, `NetBenchBulk`, `NetBenchWindowAck`, `NetBenchFinish`, `NetBenchResult`) with strict validation caps (`MAX_NET_BENCH_PAYLOAD_BYTES = 245_760`, `MAX_NET_BENCH_CHUNKS = 16_384`, `MAX_NET_BENCH_PROBES = 200`) and length-only `Debug` formatting for `NetBenchBulk`.
- **Pure verdict classifier, bounded `NetBenchStore` & live `MetricsRegistry` (`speedia-router-core`):**
  - Added `net_bench.rs` with exact Section 6.3 threshold classifier (`Green`/`OptimalLan`/`phase2_eligible`, `Yellow`/`WifiOrLimitedBandwidth`, `Red`/`HighJitter`/`HighLatency`/`PacketLossOrErrors`, `SkippedBusy`), `compute_rtt_stats` (`p50`, `p95`, mean consecutive jitter), bilingual (`en`/`es`) `explain_net_verdict`, and D18-protected atomic `NetBenchStore` (`net_bench_history.json`, max 168 samples per node).
  - Added `metrics.rs` with thread-safe in-memory `MetricsRegistry` (per-node `rtt_ms`, `rtt_passive_ms`, `ttft_ms`, `tokens_per_sec`, `in_flight`, `queued`, `requests_ok`, `requests_err`, `last_waiting`, `last_bench`; per-agent aggregate counters; bounded `recent_activity` ring buffer of 64 entries — zero prompt text, responses, or secrets) and pure token-counting helpers (`count_sse_chunk_tokens`, `estimate_buffered_completion_tokens`, `compute_tokens_per_sec`).
  - Added `NodeMetrics::record_tokens_per_sec` in `routing.rs` feeding live measured throughput into `RoutingPreset::Fastest`.
- **Passive heartbeat (`O2`), active encrypted `net_bench` & hourly scheduler (`speedia-router-net`):**
  - Added `heartbeat.rs` (`DEFAULT_HEARTBEAT_INTERVAL = 5s`, `DEFAULT_HEARTBEAT_TIMEOUT = 3s`, `DEFAULT_HEARTBEAT_MAX_MISSED = 3`) using `Weak<Coordinator>`, consuming the initial ticker tick, skipping pings during active benchmarks, updating `rtt_passive_ms`/`rtt_ms` from `Ping`/`Pong`, and transitioning stalled Workers to `Offline`.
  - Added raw binary fast-path frame tag `0x01` in `mtls.rs` for `NetBenchBulk` incompressible payloads (avoiding JSON/base64 bloat and CPU overhead while keeping JSON `WireMessage` compatibility).
  - Added `net_bench.rs` implementing Worker-side `WorkerNetBenchSession` (zero-copy message handoff, rejects busy/paused nodes with `WorkerBusy`), standalone `run_net_bench_over_session`/`run_net_bench_to_addr`, Coordinator `bench_remote_worker`, and anti-interference optional hourly scheduler (`run_hourly_bench_cycle`, `spawn_hourly_net_bench`) skipping active inference nodes with `SkippedBusy`.
  - Wired live inference metrics and `WaitingStatus` tracking in `coordinator.rs`.
- **CLI & hermetic CI suites (`speedia-router` & `tests/fixtures`):**
  - Added `speedia-router bench-net [--node <node_id>] [--json]` and extended `speedia-router status --metrics [--json]` (plus hourly scheduler startup in `serve`).
  - Extended `FaultProxy` with `FaultMode::RateLimited` and reusable zero-allocation TLS record buffers.
  - Added hermetic `stage4_net_bench.rs` (Green / Yellow ~150 Mbps / Red latency / Red jitter, heartbeat RTT & offline transition, hourly `SkippedBusy` + idle `Green`, live metrics), standalone `TRACE`-level `stage4_log_privacy.rs` (zero leaks across logs, `LiveMetricsSnapshot` JSON, `net_bench_history.json`, and `api_agents.json`), and extended `cli_smoke.rs`.

### Refactored & Cleaned — Stage 3C: Audit 1 Remediation (Structural Decomposition & License Allowlist)
- **`O1` — Structural decomposition of `speedia-router/src/main.rs` and `speedia-router-net/src/pairing.rs` (zero behavior changes):**
  - Split `crates/speedia-router/src/main.rs` (down from 2,071 to 168 lines) into cohesive submodules under `crates/speedia-router/src/cli/`: `mod.rs`, `info_status.rs`, `pair.rs`, `peers.rs`, `agents.rs`, `serve.rs`, and `tests.rs`.
  - Converted `crates/speedia-router-net/src/pairing.rs` (2,074 lines) into the directory module `crates/speedia-router-net/src/pairing/`: `mod.rs`, `codes.rs`, `state.rs`, `tls.rs`, `server.rs`, and `client.rs`, preserving 100% of the public API re-exported from `crates/speedia-router-net/src/lib.rs` (zero caller changes).
- **`O4` — Pruned unused licenses from `deny.toml`:**
  - Removed `Apache-2.0 WITH LLVM-exception`, `Zlib`, `0BSD`, `CC0-1.0`, and `MIT-0` from `[licenses].allow` so `cargo deny check` reports zero `license-not-encountered` warnings.

### Fixed & Hardened — Stage 3B: Audit 1 Remediation (Coordinator, mTLS Framing, Routing & Agent Policies)
- **`C2` — Framed JSON-in-JSON pre-validation & isolated `writer_task` error handling:**
  - Added `WireMessage::validate_framed_size()` in `speedia-router-protocol` and updated `Coordinator::execute_plan` to validate the fully JSON-escaped `WireMessage` envelope against `MAX_WIRE_FRAME_BYTES` before enqueuing (returning `CoordinatorError::PayloadTooLarge` / HTTP `413` without dropping the remote mTLS link).
  - Hardened `Coordinator`'s mTLS `writer_task` to drop local `NetError::Protocol`/`FrameTooLarge` frames per request, notifying the pending caller with `WireErrorCode::PayloadTooLarge` instead of closing the Worker session.
- **`C3` (Coordinator side) — Strict `PeerRole::Worker` enforcement & inventory anti-spoofing:**
  - Enforced `PeerRole::Worker` on both the pinned peer record and `Hello`/`HelloAck` (plus live `PeerStore` active/fail-closed checks) in `Coordinator::register_remote_session`.
  - Dropped `WireMessage::InventoryUpdate` frames whose `node_id` does not match the authenticated mTLS peer identity, and normalized mismatched `Waiting.node_id` values.
- **`C4` — Eliminated lost wakeup race in `Coordinator::acquire_any_candidate`:**
  - Pinned and enabled `queue_notify.notified()` before checking `try_acquire_worker_slot` so queued requests wake immediately upon permit release without stalling until `queue_wait_timeout`.
- **`R2` + `O2` — Live outbound session revocation & concurrent bounded peer reconnection:**
  - Added `RemoteWorkerLink::disconnect()` and `Coordinator::revoke_peer(node_id, revoked_at_unix_ms)` to atomically revoke in `PeerStore`, evict the active remote slot, abort reader/writer tasks, clear pending maps, and wake queued requests.
  - Updated `Coordinator::spawn_peer_connector` to reconcile external `PeerStore` revocations (and fail-closed states) and reconnect offline active Workers concurrently via a bounded `JoinSet` (`MAX_CONCURRENT_PEER_RECONNECTS = 8`), preserving learned metrics and `in_flight_local` across reconnects.
- **`R3` — Remote cancel propagation on `DispatchHandle::drop`:**
  - Added `completed: bool` tracking to `DispatchHandle::Remote`, sending `CancelReason::ClientDisconnected` in `Drop` when unfinished (covering prefill before first token and `stream: false`) and marking `StreamCommit::NonStreamBuffered` completions cleanly.
- **`R5` — Enabled `Light -> Heavy` promotion with affinity in `Balanced` mode:**
  - Added `AffinityTable::high_water_weight` and updated `RoutingEngine::plan_chat` to apply stored conversation affinity only when `prev_weight == Some(weight)`.
- **`R6` — Leak-free lifecycle for `Coordinator::register_local_worker`:**
  - Updated `register_local_worker` to accept `shutdown_rx: watch::Receiver<bool>`, hold `Weak<Coordinator>` (eliminating the `Arc` reference cycle), poll at `WorkerAgent::inventory_refresh_interval()`, and return its `JoinHandle<()>`.
- **`R8` — Complete token cap clamping in `apply_agent_policy_to_chat_body`:**
  - Extended clamping to `n_predict` (for `llama-server`) and overwrote non-integer (float), negative, and invalid values in `max_tokens`, `max_completion_tokens`, and `n_predict` with `cap`, ensuring `n_predict` alone does not bypass setting `max_tokens: cap`.
- **`O3` — Post-override configuration validation in `run_serve`:**
  - Applied `--bind` (when port != 0), `--llama-port`, and `--ollama-port` overrides to `RouterConfigV1` and called `cfg.validate()` before starting identity/storage/network initialization.
- Enhanced `tests/fixtures/fake_llama_server.rs` with deterministic `prefill_gate` / `wait_for_request_start`, added `crates/speedia-router-net/tests/stage3b_audit1_regressions.rs`, and added `o3_serve_rejects_port_collision_and_invalid_overrides` to `cli_smoke.rs`.

### Fixed & Hardened — Stage 3A: Audit 1 Remediation (LAN Security, Pairing, mTLS Roles & Worker)
- **`C1` — Non-blocking TCP accept & concurrent bounded handshakes:**
  - Added `MtlsServer::accept_pending()` returning `PendingMtlsHandshake` with `complete_handshake(self)`, updated `MtlsServer::accept_session()` to drive handshakes concurrently via `JoinSet`, and switched `run_worker`, `run_serve`, and Stage 3 test loops to spawn handshakes off the accept loop.
  - Updated `PairingServer::accept_one_attempt()` to run incoming TLS 1.3 pairing handshakes concurrently under `attempt_semaphore` so silent TCP clients cannot head-of-line block legitimate peers.
- **`C3` (pairing, mTLS, and Worker) — Strict `PeerRole` enforcement:**
  - Added `default_allowed_peer_roles` and `PairingConfig::allowed_peer_roles` (with `PairingRejectCode::Unauthorized`), enforcing allowed roles on both server and client before consuming pairing credentials or persisting to `paired_peers.json`.
  - Enforced `peer_hello.role == peer.role` in both `PendingMtlsHandshake::complete_handshake` and `connect_mtls` (mapping `WireErrorCode::Unauthorized` to `NetError::Unauthorized`).
  - Restricted `WorkerAgent::serve_session` strictly to `PeerRole::Coordinator`, rejecting unauthorized roles with `WireErrorCode::Unauthorized` and `NetError::Unauthorized`.
- **`R1` — `OpenAiApiServer` HTTP/1.1 hardening:**
  - Configured `hyper 1.13.1` `http1::Builder` with `TokioTimer::new()`, `header_read_timeout` (default `10s`), `max_headers` (default `64`), `max_buf_size` (default `32 KiB`, clamped to `>= 8 KiB`), and `keep_alive(false)` so slowloris or idle local sockets promptly release `conn_semaphore`.
- **`R4` — Non-blocking `WorkerAgent` inventory probing & concurrency cap:**
  - Moved all `probe_inventory().await` calls off `WorkerAgent::serve_session`'s `tokio::select!` loop onto a guarded background task publishing via `watch::channel` (triggered by timer and `Notify`), and moved `resolve_target().await` inside the spawned inference task (racing against `cancel_rx`).
  - Added `WorkerConfig::max_active_requests` (default `8`) with atomic reservation returning `WireErrorCode::WorkerBusy` (`retryable: true`) when exceeded, and updated `set_paused(false)` to report `Ready` for cold-only model inventories.
- **`R7` — Burn manual pairing window on SAS rejection & secret hygiene:**
  - Closed/burned the manual pairing window immediately on `PairingSasRejected` and prevented concurrent Flow A SAS prompts via `sas_in_progress`.
  - Zeroized `manual_code` in `pair_join_manual` and `secret_b64` in `pair_join_cli_token` immediately after transmission, and checked token expiration against `clock.now_unix_ms()` before opening TCP (after private-LAN address validation).
  - Updated `run_pair_listen` to exit cleanly when a manual window is burned/closed by SAS rejection.
- Added deterministic regression test suite `crates/speedia-router-net/tests/stage3a_audit1_regressions.rs` covering `C1`, `C3` (pairing/mTLS/Worker), `R1`, `R4`, and `R7`.

### Added — Stage 3: Coordinator, Intelligent Routing, OpenAI Loopback API & Fault Proxy
- Implemented pure routing, config persistence, and fail-closed agent key store in `speedia-router-core`:
  - `config_store`: `load_router_config` / `save_router_config` for `speedia.router_config.v1` with D18 newer-schema read-only protection and corruption quarantine.
  - `agent_store`: fail-closed `AgentStore` for `api_agents.json` (`speedia.router_agents.v1`) with CSPRNG `spdr-<slug>-<random>` keys returned once in redacted `Zeroizing` wrapper (`AgentApiKey`), SHA-256-only persistence, constant-time verification (`subtle::ConstantTimeEq`), CRUD (`create`, `rename`, `revoke`, `delete`), aggregate request counters (never prompts), and `apply_agent_policy_to_chat_body` (`max_tokens`/`max_completion_tokens` clamping and `pinned_model`).
  - `routing`: pure zero-I/O `RoutingEngine` with strictly monotonic `Light`/`Heavy` classifier + per-conversation high-water mark, salted in-memory `AffinityTable` (no prompt text retained, TTL + bounded eviction), all 3 Simple Mode presets (`Balanced`, `Fastest`, `PreferredNode`), built-in aliases (`auto`, `speedia/fast`, `speedia/heavy`), custom `fallback_chain` rules, strict `tools` capability enforcement (`ToolsUnsupported`), embeddings routing (`EmbeddingsUnsupported`), and saturation/wait hints (`Queued`, `LoadingModel`).
- Added in-process local execution hook `WorkerAgent::execute_local_inference` for single-process `mode = both` without duplicating pause, `tools`, `in_flight`, cold-load, or cancellation logic.
- Implemented `Coordinator` (`speedia-router-net::coordinator`):
  - Manages both in-process local Workers and mTLS-connected remote Workers with automatic background reconnection (`spawn_peer_connector`).
  - Enforces bounded per-worker concurrency (`max_in_flight_per_worker`) and bounded queues (`max_queue_depth`, HTTP `429`), emitting structured `WaitingStatus` events (`Queued`, `LoadingModel`, `FailoverRetry`).
  - Performs transparent automatic failover across candidates on disconnect, timeout, `5xx`, or retryable `WireError` **before** the first token.
  - Terminates mid-stream worker disconnects cleanly with an explicit `event: error` SSE frame (`upstream_disconnected`) without hanging or splicing another model mid-sentence.
- Implemented strictly loopback (`127.0.0.1`) OpenAI-compatible HTTP API server (`speedia-router-net::openai_api`, `hyper 1.x`):
  - Enforces loopback `Host` header validation (anti-DNS-rebinding), zero CORS headers, `Cache-Control: no-store`, bounded body reads/timeouts, connection semaphore, fail-closed HTTP `503` when `api_agents.json` is corrupt, and constant-time `spdr-*` bearer/`x-api-key` verification.
  - Serves `GET /v1/models`, `POST /v1/chat/completions` (streaming SSE + non-streaming + `tools` passthrough + immediate cancel propagation via `CoordinatorSseBody::drop`), and `POST /v1/embeddings` (`501` when unavailable).
- Extended `speedia-router` CLI with `serve --mode coordinator|worker|both`, `agents {create|list|rename|revoke|delete}`, and `status [--json]`.
- Added deterministic TLS 1.3 record-level fault-injector proxy (`tests/fixtures/fault_proxy.rs`: `PassThrough`, seeded `LatencyAndJitter`, `CutBeforeFirstToken`, `CutAfterServerFrames`, `HangAfterClientRequest`) and hermetic Stage 3 CI suites (`stage3_coordinator.rs`, dedicated `TRACE`-level `stage3_log_privacy.rs`, and extended `cli_smoke.rs`).

### Added — Stage 2: Worker Agent (`llama.cpp` + `Ollama`), Virtual-Adapter Filter, mDNS & Doctor
- Extended `speedia-router-protocol` (still 100% pure, no network/FS):
  - Added `ModelCapabilityOverride` and backwards-compatible `LocalEnginesConfig::model_overrides` in `speedia.router_config.v1` with strict validation (duplicate/zero-context/count checks).
  - Added typed inference wire frames (`RequestInventory`, `InferenceRequest`, `InferenceResponseStart`, `InferenceChunk`, `InferenceEnd`, `InferenceKind`) with bounded payload caps (`MAX_INFERENCE_BODY_BYTES = 229_376`, `MAX_INFERENCE_CHUNK_BYTES = 32_768`) and redacted `Debug` implementations hiding prompt bodies and streamed output.
- Added tolerant, strictly read-only `SpeedIA-Desktop` metadata loader (`speedia-router-core::desktop`):
  - `DesktopReadOnlyPaths::load_snapshot_tolerant()`, `DesktopSnapshot`, and `parse_desktop_engine_ports()` extract loopback-only ports from flat, nested, or URL `engine.json` formats and validate optional `hw_profile.json` (`speedia-hw-profile` v1) without ever writing, creating, or quarantining Desktop files.
- Added full-duplex `MtlsSession::into_split()` (`MtlsSessionReader` / `MtlsSessionWriter` with `recv_message_idle` slowloris-safe body timeout and shared revocation/permit guards).
- Implemented strictly loopback (`127.0.0.1`) passive local engine connectors (`speedia-router-net::engines`):
  - `validate_loopback_engine_addr` / `LoopbackEngineEndpoint` reject non-`127.0.0.1` destinations.
  - `LlamaServerClient` (`/health`, optional `/props` & `/slots`, `/v1/models`, streaming SSE `/v1/chat/completions`, `/v1/embeddings`) and `OllamaClient` (`/api/tags`, `/api/ps`, cached `/api/show`, cold-load streaming `/v1/chat/completions`, `/v1/embeddings`).
  - `Utf8StreamBuffer` preserves split multi-byte UTF-8 sequences across chunk boundaries; `loopback_stream_inference` races every async stage against `cancel_rx` to immediately abort upstream loopback TCP sockets.
- Implemented `WorkerAgent` (`speedia-router-net::worker`):
  - Advertises live `WorkerInventory` with engines, models, `tools`/`embeddings` capabilities, optional `hw_profile`, and `in_flight` count.
  - Supports manual "Pause node" (`set_paused` / `WireMessage::SetPaused`) with graceful drain (in-flight requests finish; new requests receive `WireErrorCode::WorkerPaused` retryable error).
  - Emits `Waiting(LoadingModel)` for cold Ollama models, rejects unsupported `tools` requests with `WireErrorCode::ToolsUnsupported`, and immediately cancels upstream generation on `WireMessage::Cancel` or mTLS session drop/revocation.
- Implemented cross-platform LAN interface filtering (`speedia-router-net::lan_interfaces`), optional mDNS presence discovery (`speedia-router-net::mdns` for `_speedia-router._tcp.local.`, `--no-mdns` zero-socket mode, presence-only `requires_pairing: true`), and reusable `doctor` diagnostics (`speedia-router-net::doctor` with Windows Firewall Private vs. Public Network guidance).
- Updated `speedia-router` CLI: replaced `pair listen` IP heuristic with `select_system_lan_interfaces`, added `--interface` and `--no-mdns` to `pair listen`, and added `doctor [--json]`, `discover [--json]`, and `worker` subcommands.
- Added deterministic loopback fixtures (`tests/fixtures/fake_llama_server.rs`, `tests/fixtures/fake_ollama.rs`) and hermetic Stage 2 CI integration suites (`stage2_worker.rs`, dedicated `TRACE`-level `stage2_log_privacy.rs`, and extended `cli_smoke.rs`).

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
