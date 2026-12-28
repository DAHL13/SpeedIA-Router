# SpeedIA Router — Etapa 7A: Remediación Auditoría 3 (Tauri, bandeja, supervisor y locks)

> **Contexto:** resuelve los 9 hallazgos de `docs/audit/AUDITORIA_3_etapa_7.md` (`C1`, `R1`–`R5`, `O1`–`O3`) detectados tras la Etapa 7 (`55d3259`), dejando lista la base antes del empaquetado MVP de la Etapa 8.

## Tareas

- [x] `C1` — Cierre sin deadlock AB-BA entre `RunEvent::Exit` y `tray-sync` (`initiate_clean_exit`, `stop_async`, `stop_and_join`).
- [x] `R1` — Recarga automática de `local.token` ante `401` (nunca en `429`) en `LocalDaemonClient` y re-bootstrap WebView tras rotación o 11 h.
- [x] `R2` — Estado desconectado real en bandeja (`TraySnapshot::stopped`, `is_daemon_alive`, `set_on_exit`) cuando `speedia-router` sale externamente.
- [x] `R3` — Conservar `preferred_node_id` al cambiar presets desde la bandeja (`resolve_tray_preset_target`).
- [x] `R4` — Sincronización bidireccional RAM ↔ `pause_control.json` (incluido flush al cerrar).
- [x] `R5` — Fallo rápido e informativo en `DaemonSupervisor` si `router_config.json` está en `mode: "worker"`.
- [x] `O1` — `InstanceLock::is_held` / `is_app_held` estrictamente de solo lectura en Windows y Unix.
- [x] `O2` — `[profile.dev.package.ring] opt-level = 3` en `Cargo.toml`.
- [x] `O3` — `Limited` (128 KiB) en `local_api/client.rs`, comparación por igualdad en `pause_control.json` y helper compartido `speedia_router_core::browser`.
- [x] Tests de regresión (`instance_lock`, `browser`, `tray`, `containment_and_lock`, `cli_smoke`).

## Criterios de aceptación

1. **0** dependencias nuevas en `Cargo.lock` (`458` deps, `0` `aws-lc`, `0` `zbus`).
2. Aislamiento bidireccional intacto (`0` GUI en `speedia-router`, `0` red/TLS en `speedia-router-app`).
3. `ui` (`typecheck`, `build`, `test`, `npm audit`), `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo build -p speedia-router -p speedia-router-app`, `cargo test --workspace` (paralelo en `debug`, incluyendo `stage4_net_bench` y las regresiones 7A), `cargo audit` y `cargo deny check` en verde.
