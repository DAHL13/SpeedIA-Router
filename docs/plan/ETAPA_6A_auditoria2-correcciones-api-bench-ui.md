# SpeedIA Router — Etapa 6A: Remediación Auditoría 2 (Correcciones API local, bench, CLI y UI)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/design/SPEEDIA_DESIGN_SYSTEM.md`, `docs/plan/PROGRESO.md` y `docs/audit/AUDITORIA_2_etapas_4_6.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** corregir todos los hallazgos funcionales, de seguridad y de confiabilidad CI de la Auditoría 2 (`C1`–`C3`, `R1`–`R7` y `O2`–`O4`) con sus tests de regresión deterministas antes de ejecutar el refactor estructural (`Etapa 6B`) y pasar a Tauri (`Etapa 7`).

---

## Tareas

- [ ] **`C1` — Presupuestos de timeout por ruta en `LocalApiServer` (`local_api/mod.rs`):**
  - En `crates/speedia-router-net/src/local_api/mod.rs:364-379`, sustituir el timeout plano `write_timeout` (`15 s`) por un helper `route_timeout(path, write_timeout)`:
    - `/api/v1/events`: sin corte (SSE).
    - `/api/v1/pairing/confirm`: `write_timeout.max(Duration::from_secs(100))`.
    - `/api/v1/pairing/join`: `write_timeout.max(Duration::from_secs(30))`.
    - `/api/v1/bench-net/run`: `write_timeout.max(Duration::from_secs(90))` (o acotado proporcionalmente al número de nodos).
    - Resto de rutas: `write_timeout`.
  - Mantener intactos los tests de `stage5_local_api.rs` que usan timeouts cortos en rutas normales.
- [ ] **`C2` — Exclusión mutua estricta entre `net_bench` e inferencia activa (`coordinator.rs`, `worker.rs`, `net_bench.rs`):**
  - En `crates/speedia-router-net/src/coordinator.rs`: en `try_acquire_worker_slot`, devolver `None` cuando `WorkerBackend::Remote(link)` tenga `link.hb_state.bench_active.load(Ordering::Acquire) == true`; en `BenchGuard::drop`, además de limpiar `bench_active`, llamar `queue_notify.notify_waiters()` para despertar de inmediato peticiones en cola.
  - En `crates/speedia-router-net/src/net_bench.rs` y `crates/speedia-router-net/src/worker.rs`: exponer `WorkerNetBenchSession::is_active(&self) -> bool` y rechazar nuevas `InferenceRequest` en `WorkerAgent::dispatch_inference` con `WireErrorCode::WorkerBusy` (`retryable: true`) mientras haya un benchmark activo (usar `AtomicBool` `bench_in_progress` con guard `Drop` en `WorkerAgent` si se desea cubrir también benchmarks de otra sesión mTLS como CLI `bench-net`).
- [ ] **`C3` — Persistencia *disk-first* en `persist_router_config_if_set` (`local_api/routes.rs`):**
  - En `crates/speedia-router-net/src/local_api/routes.rs:647-670`: ejecutar `cfg.validate()` primero; si `state.router_config_path` existe, llamar `save_router_config(path, cfg)` **antes** de `state.coordinator.set_router_config(cfg.clone())`.
  - Mapear `CoreError::NewerSchema { .. }` a HTTP `409 Conflict` (`code: "config_newer_schema"`) sin mutar el estado en memoria de `Coordinator`.
- [ ] **`R1` — Semáforo acotado para respuestas `503` (`local_api/mod.rs`):**
  - En `crates/speedia-router-net/src/local_api/mod.rs:331-352`, añadir `busy_semaphore: Arc<Semaphore>` acotado (p. ej. `16` permisos). Si `conn_semaphore` y `busy_semaphore` están agotados, soltar `tcp` inmediatamente sin `tokio::spawn`.
- [ ] **`R2` — Cancelación SAS al cerrar `AddPcDialog` (`ui/src/components/AddPcDialog.tsx`):**
  - En `AddPcDialog.tsx:41-46`, rastrear `sasPending` (p. ej. con ref actualizada) para enviar `void api.confirmPairing(sessionId, false).catch(() => {})` al cerrar el modal (`×`, `Escape`, clic fuera) o desmontarlo mientras haya confirmación SAS pendiente.
- [ ] **`R3` — Fallback seguro a disco en `speedia-router peers revoke` (`cli/peers.rs`, `local_api/client.rs`):**
  - Distinguir errores de dominio reales del demonio (`404`/`400` peer inexistente) de fallos del canal local (`local.token` corrupto/obsoleto, `401`/`403`, timeout o error de conexión).
  - En fallos del canal local, emitir advertencia (`eprintln!("[warn] ...")` en modo texto, o aviso seguro sin corromper JSON en `--json`) y ejecutar `PeerStore::revoke_peer` directamente en `paired_peers.json`.
- [ ] **`R4` — Coherencia viva de `mdns_enabled` y `preferred_lan_interface` (`cli/serve.rs`, `local_api/`, `LoadAndNetworkPanel.tsx`):**
  - Separar `force_disable_mdns` (flag CLI `--no-mdns`) de `cfg.mdns_enabled`, evaluando `!state.force_disable_mdns && cfg.mdns_enabled` en `POST /api/v1/pairing/start`.
  - Reconciliar `MdnsAnnouncer` en vivo al cambiar `mdns_enabled` o `preferred_lan_interface` en `serve.rs`, o devolver `restart_required: true` en `POST /api/v1/config/network` mostrando aviso bilingüe (`es`/`en`) claro en `LoadAndNetworkPanel.tsx`.
- [ ] **`R5` — Evitar `payload.clone()` de 128 KiB y estabilizar `stage4_net_bench` en CI (`net_bench.rs`, `mtls.rs`, `stage4_net_bench.rs`):**
  - Eliminar la copia redundante de `128_000` bytes por chunk en el bucle de envío de `execute_bench_protocol` (`net_bench.rs:406-415`) sin añadir dependencias nuevas a `speedia-router-protocol` (p. ej. reutilizando el buffer o un helper de envío binario con `&[u8]` en `mtls.rs`).
  - Serializar los tests de caudal de `crates/speedia-router-net/tests/stage4_net_bench.rs` con un `OnceLock<tokio::sync::Mutex<()>>` local al archivo de test para que `cargo test --workspace` paralelo sea determinista manteniendo el umbral real de `800 Mbps`.
- [ ] **`R6` — Escape JSON y sanitización multilínea en recetas copiables (`ui/src/lib/recipes.ts`):**
  - En `generic` (`curl`), serializar el objeto JSON completo con `JSON.stringify(...)` antes de pasarlo por `sanitizeShellSingleQuoted`.
  - En `open_webui` y `continue`, eliminar `\r`/`\n` de los valores interpolados (`endpointUrl`, `apiKey`, `model`).
- [ ] **`R7` — Hardening de `crates/speedia-router/build.rs`:**
  - Comprobar `fs::symlink_metadata(&dist_dir)` para rechazar un `ui/dist` symlink.
  - Cuando `env::var("PROFILE").as_deref() == Ok("release")` y falte `ui/dist/index.html`, fallar explícitamente con `panic!` salvo que `SPEEDIA_ALLOW_EMPTY_UI=1` esté definido; mantener el warning no fatal en `debug`.
- [ ] **`O2`, `O3` y `O4` — Higiene menor CLI y UI:**
  - `O2`: añadir `conflicts_with = "no_ui"` a `--open-panel` en `crates/speedia-router/src/cli/mod.rs`.
  - `O3`: añadir `try/catch` + `Alert` visible ante fallos en revocar/borrar agente (`AgentsAndRecipesPanel.tsx:669-733`) y borrar alias (`AliasesPanel.tsx:148-159`).
  - `O4`: mostrar etiqueta específica traducida (`es`/`en`, paridad 100 %) en `NodesSection.tsx:114-121` cuando `node.last_bench.reason === 'skipped_busy'`.

---

## Criterios de aceptación (verificables en CI)

1. **Test `C1`:** `LocalApiServer` con `write_timeout = 200 ms` permite completar `pairing/confirm` (`> 300 ms`) y `bench-net/run` (`> 300 ms`) sin `408`, mientras una ruta normal lenta sí recibe `408`.
2. **Test `C2`:** durante `bench_remote_worker`, una petición OpenAI concurrente queda encolada (y despierta al terminar el benchmark); y un Worker con sesión `NetBench` activa responde `WorkerBusy` a una `InferenceRequest` directa.
3. **Test `C3`:** ante un `router_config.json` con esquema v2 (`D18`), `POST /api/v1/config/preset` y `POST /api/v1/config/network` responden `409 Conflict` y `Coordinator::router_config()` conserva intactos los valores previos.
4. **Test `R1`:** bajo saturación simultánea de `LocalApiServer`, las conexiones extra respetan el semáforo secundario sin tareas ilimitadas.
5. **Test `R2`:** cerrar `AddPcDialog` mientras muestra `sasPending` invoca `api.confirmPairing(sessionId, false)`.
6. **Test `R3`:** en `cli_smoke.rs`, un `local.token` corrupto o un `401` del puerto registrado no impiden que `peers revoke` revoque al peer en `paired_peers.json` emitiendo advertencia.
7. **Test `R4`:** `POST /api/v1/pairing/start` refleja el cambio en vivo de `mdns_enabled` cuando `--no-mdns` no fue fijado por CLI.
8. **Test `R5`:** `cargo test --workspace` **paralelo** (sin `--test-threads=1`) pasa `stage4_net_bench` con el umbral real `>= 800 Mbps`.
9. **Tests `R6` + `O2` + `O3` + `O4`:** pruebas unitarias para `recipes.ts` (comillas/barras/`\r\n`), error visible al fallar borrar alias/agente, badge `skipped_busy` con paridad `es`/`en` y **0 violaciones `axe-core` WCAG 2.1 AA**, más test CLI de conflicto `--no-ui --open-panel`.
10. `ui`: `npm run typecheck`, `npm run build`, `npm run test`, `npm audit --audit-level=moderate` en verde.
11. Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde (`0` deps nuevas en `Cargo.lock`, `0` `aws-lc`).

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y la tabla de estado en `docs/audit/AUDITORIA_2_etapas_4_6.md` (`C1`–`C3`, `R1`–`R7`, `O2`–`O4`).
3. Haz commit con Conventional Commits (si el usuario no indicó lo contrario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 6B.
