# SpeedIA Router — Etapa 3A: Remediación Auditoría 1 (Seguridad LAN, pairing, roles mTLS y Worker)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/plan/PROGRESO.md` y `docs/audit/AUDITORIA_1_etapas_0_3.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** cerrar los hallazgos de frontera de red, emparejamiento, autorización por rol del Worker y responsividad de `WorkerAgent` y `OpenAiApiServer` detectados en Auditoría 1 (`C1`, `C3` lado pairing/mTLS/Worker, `R1`, `R4` y `R7`), añadiendo tests de regresión deterministas.

---

## Tareas

- [ ] **`C1` — Accept TCP no bloqueante y handshakes concurrentes acotados (`mtls.rs`, `pairing.rs`, `main.rs`):**
  - En `crates/speedia-router-net/src/mtls.rs`: separar `listener.accept()` (validación `lan_policy.validate_peer_addr` + adquisición de permiso de `conn_semaphore`) del handshake TLS 1.3 y el intercambio `Hello`/`HelloAck` (por ejemplo, devolviendo un `PendingMtlsHandshake` con método `complete_handshake(self)` o exponiendo un helper concurrente). Actualizar los bucles `accept` en `crates/speedia-router/src/main.rs` (`run_worker` línea 1181 y `run_serve` línea 1653) para que cada handshake corra en su propia tarea Tokio.
  - En `crates/speedia-router-net/src/pairing.rs`: evitar que un cliente TCP silencioso bloquee `accept_one_attempt` o el bucle de escucha de emparejamiento (spawnear handshakes acotados bajo `attempt_semaphore`). Mantener ergonómica la API usada por `stage1_security.rs`.
- [ ] **`C3` (lado pairing, mTLS y Worker) — Enforcement estricto de `PeerRole`:**
  - En `PairingConfig` / `PairingServer` (`pairing.rs`): añadir `allowed_peer_roles: Vec<PeerRole>` (con valor por defecto seguro según el rol del servidor, p. ej. un servidor `Worker` acepta `[PeerRole::Coordinator]`) y rechazar roles no permitidos con error explícito antes de persistir en `paired_peers.json`.
  - En `MtlsServer::accept_session` y `connect_mtls` (`mtls.rs`): rechazar con `NetError::Unauthorized` (y `WireErrorCode::Unauthorized` en el servidor) cuando `peer_hello.role != peer.role`.
  - En `WorkerAgent::serve_session` (`crates/speedia-router-net/src/worker.rs`): exigir `session.peer().role == PeerRole::Coordinator` (o rol de control permitido) antes de aceptar `SetPaused` o `InferenceRequest`; rechazar sesiones no autorizadas limpiamente.
- [ ] **`R1` — Endurecimiento HTTP/1.1 de `OpenAiApiServer` (`openai_api.rs`):**
  - En `crates/speedia-router-net/src/openai_api.rs`: configurar `http1::Builder::new()` con `header_read_timeout(Duration::from_secs(10))`, `max_headers(64)`, `max_buf_size(32 * 1024)` y limitar keep-alive (`keep_alive(false)` o timeout de inactividad por conexión) para impedir que 64 sockets locales inactivos agoten `conn_semaphore`.
  - *Cuidado:* revisar si algún test existente en `stage3_coordinator.rs` o `stage3_log_privacy.rs` reutiliza una conexión `hyper` HTTP/1.1 para varias peticiones; si ocurre, usar timeout de inactividad corto o ajustar el helper para mantener todos los tests verdes.
- [ ] **`R4` — Inventario no bloqueante y límite de concurrencia en `WorkerAgent` (`worker.rs`):**
  - Mover `probe_inventory().await` fuera del `tokio::select!` principal de `serve_session` hacia una tarea en segundo plano que publique snapshots vía `watch::channel<WorkerInventory>`, disparable por timer y por `Notify` (para `SetPaused` / `RequestInventory`). Así, un timeout loopback de 2 s en Windows jamás bloqueará `Cancel`, `Ping` ni nuevas peticiones.
  - Añadir `max_active_requests: usize` en `WorkerConfig` (valor por defecto razonable, p. ej. `4` u `8`) y rechazar el exceso en `dispatch_inference` con `WireErrorCode::WorkerBusy` (`retryable: true`).
- [ ] **`R7` — Quemar código manual en rechazo SAS + higiene de secretos (`pairing.rs`):**
  - En Flujo A (`PairingServer`), cuando ocurra `PairingSasRejected`, cerrar/invalidar inmediatamente la ventana manual en `PairingState` para que un MITM que observó el código no pueda repetir prompts SAS.
  - En `pair_join_manual`, ejecutar `zeroize()` sobre `req.code` inmediatamente después de serializarlo/enviarlo.
  - En `pair_join_cli_token`, comprobar `clock.now_unix_ms() > parsed.expires_at_unix_ms` *antes* de abrir conexión TCP y devolver `NetError::PairingWindowExpired`.

---

## Criterios de aceptación (verificables en CI)

1. **Test de regresión `C1`:** un cliente TCP silencioso conectado a `MtlsServer` (y a `PairingServer`) no impide que un segundo peer legítimo complete handshake y mensajería inmediatamente (`< 1 s`).
2. **Test de regresión `C3` (lado pairing/mTLS/Worker):** un `Hello` con `role != peer.role` es rechazado por `MtlsServer`; un peer autenticado con rol `Observer` o `Worker` es rechazado en `WorkerAgent::serve_session`; y `PairingServer` rechaza roles fuera de `allowed_peer_roles`.
3. **Test de regresión `R1`:** un cliente local slowloris/con cabeceras colgadas en `OpenAiApiServer` expira limpiamente y no bloquea `conn_semaphore`.
4. **Test de regresión `R4`:** `WorkerAgent::serve_session` responde `Ping`/`Cancel` en `< 200 ms` aunque exista un puerto loopback cerrado/lento siendo sondeado, y rechaza con `WorkerBusy` cuando se supera `max_active_requests`.
5. **Test de regresión `R7`:** un rechazo SAS en Flujo A quema el código manual (el siguiente intento falla por ventana cerrada/expirada), y un token CLI expirado falla localmente sin marcar TCP.
6. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde (0 coincidencias de `aws-lc` en `Cargo.lock`).

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y la tabla de estado en `docs/audit/AUDITORIA_1_etapas_0_3.md` (`C1`, `C3` parcial, `R1`, `R4`, `R7`).
3. Haz commit con Conventional Commits (si el usuario no indicó lo contrario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 3B.
