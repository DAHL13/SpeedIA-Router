# SpeedIA Router — Etapa 3B: Remediación Auditoría 1 (Coordinador, framing mTLS, enrutador y políticas)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/plan/PROGRESO.md` y `docs/audit/AUDITORIA_1_etapas_0_3.md`. Asegúrate de que la Etapa 3A ya esté completada. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** corregir los hallazgos de transporte, orquestación, ciclo de vida, enrutamiento y políticas de agente en el `Coordinator` y `speedia-router-core` (`C2`, `C3` lado Coordinator, `C4`, `R2`, `R3`, `R5`, `R6`, `R8`, `O2` reconexión concurrente y `O3`), junto con sus tests de regresión deterministas.

---

## Tareas

- [ ] **`C2` — Pre-validación de framing JSON-en-JSON sin tumbar el enlace mTLS (`wire.rs`, `coordinator.rs`):**
  - En `crates/speedia-router-net/src/coordinator.rs`: antes de enviar `WireMessage::InferenceRequest` por `link.outbound_tx`, serializar/validar la longitud real del `WireMessage` contra `MAX_WIRE_FRAME_BYTES` (usando el helper de `crates/speedia-router-protocol/src/wire.rs`). Si excede el límite por escape JSON-en-JSON, devolver `CoordinatorError::PayloadTooLarge` (HTTP `413`) limpiamente sin tocar el enlace mTLS.
  - Endurecer `writer_task` (`coordinator.rs:547-557`) para que un error local de serialización o `FrameTooLarge` registre un `warn` y descarte solo ese frame en lugar de ejecutar `break` y cerrar la sesión del Worker.
- [ ] **`C3` (lado Coordinator) — Validación de rol y anti-spoofing de `InventoryUpdate.node_id` (`coordinator.rs`):**
  - En `Coordinator::register_remote_session`: exigir `session.peer().role == PeerRole::Worker` (devolver `NetError::Unauthorized` en caso contrario).
  - En el manejo de `WireMessage::InventoryUpdate(inv)` (`coordinator.rs:577-583`): verificar `inv.node_id == reader_peer_id`; si no coincide, registrar `warn` y descartar (o cerrar la sesión por no autorizada) para impedir suplantación en `WorkerSlot::to_snapshot()`.
- [ ] **`C4` — Eliminar carrera *lost wakeup* en `acquire_any_candidate` (`coordinator.rs`):**
  - En `crates/speedia-router-net/src/coordinator.rs:943-990`: crear, pinear (`tokio::pin!`) y habilitar (`notified.as_mut().enable()`) el future `self.queue_notify.notified()` *antes* de llamar a `try_acquire_worker_slot(...)`, esperando luego con `timeout(remaining, notified)`.
- [ ] **`R2` + `O2` (reconexión concurrente) — Revocación en vivo y reconexión no bloqueante (`coordinator.rs`):**
  - Añadir `Coordinator::revoke_peer(&self, node_id: &str, revoked_at_unix_ms: u64) -> Result<PairedPeerV1, NetError>` que revoque en `self.peers`, retire/marque offline el `WorkerSlot` activo (soltando `RemoteWorkerLink` para que su `Drop` aborte `reader_task`/`writer_task` de inmediato) y notifique a la cola.
  - En `spawn_peer_connector` (`coordinator.rs:688-737`): (a) reconciliar los slots activos contra `PeerStore` para desconectar cualquier peer que ya no esté `Active`; (b) reconectar Workers offline de forma concurrente acotada (p. ej. `JoinSet` / tareas por peer) para que un Worker caído no retrase a los demás; (c) preservar métricas aprendidas o evitar pisar `in_flight_local` de un slot vivo al reconectar.
  - *Nota:* el `Ping` periódico para poblar `rtt_ms` remoto se delega al heartbeat de la Etapa 4 (`O2` parcial).
- [ ] **`R3` — Enviar `WireMessage::Cancel` en `DispatchHandle::drop` para Workers remotos (`coordinator.rs`):**
  - Añadir `completed: bool` a `DispatchHandle::Remote` (`coordinator.rs:302-318`), poniéndolo a `true` al finalizar limpiamente o tras `cancel_and_cleanup`/`unregister_only`. En `Drop`, si `!completed`, enviar `CancelReason::ClientDisconnected` con `link.send_cancel_best_effort(...)` antes de limpiar `pending`.
- [ ] **`R5` — Permitir promoción `Light → Heavy` con afinidad en modo `Balanced` (`routing.rs`):**
  - En `crates/speedia-router-core/src/routing.rs:525-667`: exponer el `high_water_weight` previo almacenado en `AffinityTable` y aplicar la afinidad en el Paso 5 de `plan_chat` únicamente cuando `weight == prev_weight`, permitiendo promocionar `Light → Heavy` y fijando después la afinidad en el nodo/modelo `Heavy`.
- [ ] **`R6` — Ciclo de vida limpio en `Coordinator::register_local_worker` (`coordinator.rs`, `main.rs`, tests):**
  - Cambiar `register_local_worker` para aceptar `shutdown_rx: watch::Receiver<bool>` (o usar `Weak<Coordinator>` y salir cuando `upgrade()` devuelva `None` o se active apagado) eliminando el ciclo de referencias `Arc<Coordinator>`. Actualizar sus llamadas en `main.rs` y `stage3_coordinator.rs`.
- [ ] **`R8` — Clamping completo de tokens en `apply_agent_policy_to_chat_body` (`agent_store.rs`):**
  - En `crates/speedia-router-core/src/agent_store.rs:465-492`: limitar también `n_predict` (cuando exista, para `llama-server`) además de `max_tokens` y `max_completion_tokens`, y sobrescribir con `Value::from(cap)` cualquier valor numérico no entero (float) o negativo en esas claves cuando `max_tokens_cap` esté activo.
- [ ] **`O3` — Validar `RouterConfigV1` tras overrides CLI en `run_serve` (`main.rs`):**
  - En `crates/speedia-router/src/main.rs:1467-1510`: llamar `cfg.validate().map_err(|err| err.to_string())?` después de aplicar `--openai-port`, `--preferred-node`, etc., para rechazar al arrancar colisiones como `--openai-port 4668`.

---

## Criterios de aceptación (verificables en CI)

1. **Test de regresión `C2`:** un prompt de ~200 KiB denso en comillas/código escapado devuelve HTTP `413` limpio sin desconectar `RemoteWorkerLink` ni afectar otra petición concurrente.
2. **Test de regresión `C3` (lado Coordinator):** `register_remote_session` rechaza peers con rol distinto de `Worker`, y un `InventoryUpdate` con `node_id` falsificado es ignorado/rechazado sin alterar el snapshot.
3. **Test de regresión `C4`:** bajo contención de cola, una petición en espera despierta inmediatamente (`< 200 ms`) al liberarse un permiso sin stall hasta `queue_wait_timeout`.
4. **Test de regresión `R2`:** `Coordinator::revoke_peer` cierra de inmediato la sesión mTLS activa del Worker remoto y evita que reciba nuevas peticiones.
5. **Test de regresión `R3`:** desconectar el cliente HTTP durante prefill (antes del primer token) o en `stream: false` envía `WireMessage::Cancel` y aborta `fake_llama_server`.
6. **Test de regresión `R5`:** en modo `Balanced`, Turno 1 (`Light`) usa el modelo rápido, Turno 2 (`Heavy`) promociona al modelo capaz y Turno 3 mantiene afinidad en el modelo capaz.
7. **Test de regresión `R6`:** la tarea en segundo plano de `register_local_worker` termina limpiamente al disparar `shutdown_rx` o liberar `Coordinator`.
8. **Test de regresión `R8` + `O3`:** `apply_agent_policy_to_chat_body` recorta `n_predict: 32768`, `max_completion_tokens: 32768.0` y negativos a `cap`; y `run_serve` rechaza `--openai-port 4668` (colisión con `lan_port`).
9. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde (0 coincidencias de `aws-lc` en `Cargo.lock`).

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y la tabla de estado en `docs/audit/AUDITORIA_1_etapas_0_3.md` (`C2`, `C3` completado, `C4`, `R2`, `R3`, `R5`, `R6`, `R8`, `O2` parcial, `O3`).
3. Haz commit con Conventional Commits (si el usuario no indicó lo contrario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 3C.
