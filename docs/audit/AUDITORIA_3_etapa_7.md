# SpeedIA Router — Auditoría 3 (post-Etapa 7)

- **Fecha:** 2026-12-27
- **Commit auditado:** `55d3259` (`HEAD` en `main`, Etapa 7)
- **Alcance:** `src-tauri/` (`speedia-router-app`), `crates/speedia-router-core/src/instance_lock.rs`, `crates/speedia-router-net/src/local_api/`, `crates/speedia-router/src/cli/`, `Cargo.toml`, `deny.toml` y `.github/workflows/ci.yml`.
- **Veredicto:** **Request changes — remediado en Etapa 7A antes de empaquetar el MVP en Etapa 8.**

La arquitectura de la Etapa 7 mantiene un aislamiento bidireccional ejemplar (`speedia-router` con 0 crates GUI/Tauri y `speedia-router-app` con 0 crates LAN/TLS/mTLS), sustituye `tauri-plugin-single-instance` por un lock *clean-room* (eliminando `zbus 5.19.1` / `RUSTSEC-2026-0724` y 31 crates), aplica capacidades Tauri mínimas (`permissions: []`, `withGlobalTauri: false`), usa iconos oficiales de `assets/brand/router/` y valida la contención de proceso con Job Object en test real de *hard kill*. Sin embargo, se detectaron **1 hallazgo Critical**, **5 Required** y **3 Optional** en concurrencia, ciclo de vida de sesión y borde de integración.

---

## 1. Verificación automatizada sobre `55d3259`

| Check | Resultado | Notas |
| --- | --- | --- |
| `ui`: `npm run typecheck` / `build` / `test` / `npm audit` | OK (`0`) | 0 errores TS, build 802 ms, **5 archivos / 11 pruebas** (0 violaciones `axe-core` WCAG 2.1 AA), 0 vulns |
| `cargo fmt --all -- --check` | OK (`0`) | Sin diferencias |
| `cargo clippy --workspace --all-targets -- -D warnings` | OK (`0`) | 0 warnings |
| `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` | OK (`0`) | 0 `unwrap()` en producción |
| `cargo build -p speedia-router` + `cargo tree -p speedia-router -e normal` | OK (`0`) | **0** dependencias GUI/Tauri/WebView/GTK |
| `cargo build -p speedia-router-app` + `cargo tree -p speedia-router-app -e normal` | OK (`0`) | **0** dependencias `speedia-router-net`/`rustls`/`mdns-sd`/`rcgen`/`aws-lc`/`zbus`/`reqwest` |
| `cargo test --workspace` (paralelo, `debug`) | OK (`0`) | **153 passed, 0 failed** |
| `cargo audit` | OK (`0`) | 0 vulnerabilidades y 0 warnings / 458 deps |
| `cargo deny check` | OK (`0`) | `advisories ok, bans ok, licenses ok, sources ok` |
| Búsqueda `aws-lc` en `Cargo.lock` | OK (`0`) | 0 coincidencias |

---

## 2. Tabla de seguimiento de remediación

| ID | Severidad | Resumen | Fase asignada | Estado |
| --- | --- | --- | --- | --- |
| `C1` | Critical | Posible deadlock AB-BA en `RunEvent::Exit` → `TrayController::stop()` → `handle.join()` en el hilo principal de UI | Etapa 7A | Completada (Etapa 7A) |
| `R1` | Required | `LocalDaemonClient` cachea `local.token` indefinidamente: rotar tokens rompe la bandeja y provoca lockout `429` cada 25 s; sin re-bootstrap WebView | Etapa 7A | Completada (Etapa 7A) |
| `R2` | Required | Si `speedia-router` muere externamente, `speedia-router-app` queda en bandeja con el último estado obsoleto | Etapa 7A | Completada (Etapa 7A) |
| `R3` | Required | Cambiar a «Equilibrado» o «Máxima velocidad» desde la bandeja borra `preferred_node_id` | Etapa 7A | Completada (Etapa 7A) |
| `R4` | Required | Desincronización de `pause_control.json` tras pausar/reanudar desde la bandeja o el Panel Web | Etapa 7A | Completada (Etapa 7A) |
| `R5` | Required | `speedia-router-app` espera 15 s y falla con timeout opaco cuando `router_config.json` está en `mode: "worker"` | Etapa 7A | Completada (Etapa 7A) |
| `O1` | Optional | `InstanceLock::is_held` / `is_app_held` puramente solo lectura (sin crear archivo lock ni adquirir temporalmente) | Etapa 7A | Completada (Etapa 7A) |
| `O2` | Optional | `[profile.dev.package.ring] opt-level = 3` en `Cargo.toml` para eliminar inestabilidad de `stage4_net_bench` en `debug`/CI | Etapa 7A | Completada (Etapa 7A) |
| `O3` | Optional | `Limited` en respuestas HTTP de `local_api/client.rs`, comparación por igualdad en `pause_control.json` y helper compartido `browser.rs` con ruta absoluta en Windows y reaper en Unix | Etapa 7A | Completada (Etapa 7A) |

---

## 3. Catálogo de hallazgos y remediación aplicada

- **`C1`:** Se separó `TrayController::stop_async()` (no bloqueante, llamado desde `RunEvent::Exit`) de `stop_and_join()` (ejecutado exclusivamente en un hilo `app-shutdown` desde `initiate_clean_exit` antes de `app.exit(0)`, con el event loop aún activo), comprobando `exiting` antes de cada llamada de UI en `tray-sync`.
- **`R1`:** `LocalDaemonClient` almacena `token_path`, estado protegido con `Mutex` y `token_generation: AtomicU64`; recarga `local.token` del disco y reintenta **una sola vez** ante `401` (nunca ante `429`). `TrayController` re-emite bootstrap en segundo plano al abrir la ventana si `token_generation` cambió o si la sesión WebView supera 11 h.
- **`R2`:** `DaemonSupervisor` expone `is_daemon_alive()` y `set_on_exit(...)` (invocado de inmediato si el hijo ya salió), notificando a `tray-sync` para pasar la bandeja a `TraySnapshot::stopped(...)` («Estado: Servicio detenido» / «Status: Service stopped») con controles dependientes del demonio deshabilitados.
- **`R3`:** `resolve_tray_preset_target` preserva `preferred_node_id` al elegir `Balanced` o `Fastest`, y preselecciona `first_selectable_node_id` al cambiar a `PreferredNode` sin selección previa.
- **`R4`:** `spawn_runtime_control_sync_task` sincroniza bidireccionalmente RAM ↔ `pause_control.json` (incluyendo flush al apagar) para que pausar/reanudar desde bandeja o Web Panel persista entre reinicios.
- **`R5`:** `DaemonSupervisor::start_with_binary_and_hook` inspecciona `router_config.json` antes de lanzar el hijo y falla de inmediato con mensaje claro si `mode == NodeMode::Worker`.
- **`O1`:** `InstanceLock::is_held` / `is_app_held` usan `OpenMutexW(SYNCHRONIZE, ...)` en Windows y lectura sin `.create(true)` en Unix.
- **`O2`:** Añadido `[profile.dev.package.ring] opt-level = 3` en `Cargo.toml`.
- **`O3`:** Añadido `http_body_util::Limited` (128 KiB) en `local_api/client.rs`, comparación por igualdad `last_seen_ctrl != Some(ctrl)` en `pause_control.json`, y módulo compartido `speedia_router_core::browser` con ruta absoluta `%SystemRoot%\System32\rundll32.exe` en Windows y hilo *reaper* en Unix.
