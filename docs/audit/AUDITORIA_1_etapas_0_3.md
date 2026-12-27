# SpeedIA Router — Auditoría 1 (post-Etapa 3)

- **Fecha:** 2026-12-27
- **Commit base auditado:** `9b9c4b1` (`main`, Etapas 0–3)
- **Alcance:** `speedia-router-protocol`, `speedia-router-core`, `speedia-router-net`, binario `speedia-router`, tests de integración, `Cargo.toml`, `deny.toml` y `.github/workflows/ci.yml`.
- **Veredicto:** **Request changes — remediar en Etapas 3A–3C antes de iniciar la Etapa 4.**

La base criptográfica, de almacenamiento y de privacidad es sólida para esta etapa (TLS 1.3 exclusivo con `rustls` + `ring`, cero `aws-lc`, SAS RFC 5705, DACL NTFS protegida en Windows, `0o600`/`0o700` en Unix, D18, almacenes *fail-closed* y tres suites `TRACE` anti-fugas). Sin embargo, el núcleo de red, emparejamiento y orquestación presenta **4 hallazgos Critical**, **8 Required** y **4 Optional/Estructurales** que deben corregirse antes de construir `net_bench` (Etapa 4) y el servidor local `/api/*` + UI (Etapa 5).

---

## 1. Verificación automatizada sobre `9b9c4b1`

| Check | Resultado | Notas |
| --- | --- | --- |
| `cargo fmt --all -- --check` | OK (`0`) | Sin diferencias |
| `cargo clippy --workspace --all-targets -- -D warnings` | OK (`0`) | 0 warnings |
| `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` | OK (`0`) | 0 `unwrap()` en producción |
| `cargo test --workspace` | OK (`0`) | **94 passed, 0 failed** (incluye MITM TLS 1.3 y privacidad `TRACE`) |
| `cargo audit` | OK (`0`) | 149 dependencias analizadas, 0 vulnerabilidades |
| `cargo deny check` | OK (`0`) | `advisories ok, bans ok, licenses ok, sources ok` (avisos no bloqueantes: duplicados transitivos de `syn`, `windows-sys`, `windows-link` y 5 licencias permitidas sin usar en `deny.toml`) |
| Búsqueda `aws-lc` en `Cargo.lock` | OK (`0`) | 0 referencias a `aws-lc-*` |

---

## 2. Tabla de seguimiento de remediación

| ID | Severidad | Resumen | Fase asignada | Estado |
| --- | --- | --- | --- | --- |
| `C1` | Critical | DoS por bloqueo head-of-line en `MtlsServer::accept_session` y `PairingServer::accept_one_attempt` | Etapa 3A | Completada (Etapa 3A) |
| `C2` | Critical | Doble escape JSON-en-JSON desborda `MAX_WIRE_FRAME_BYTES` y tumba el enlace mTLS del Worker | Etapa 3B | Completada (Etapa 3B) |
| `C3` | Critical | Falta verificación de `PeerRole` (pairing, mTLS, Worker, Coordinator) y `InventoryUpdate.node_id` falsificable | Etapa 3A + 3B | Completada (Etapas 3A + 3B) |
| `C4` | Critical | Carrera *lost wakeup* en `Coordinator::acquire_any_candidate` (stalls de 30 s) | Etapa 3B | Completada (Etapa 3B) |
| `R1` | Required | `OpenAiApiServer` sin timeouts HTTP/1.1, `max_headers`, `max_buf_size` ni límite de keep-alive | Etapa 3A | Completada (Etapa 3A) |
| `R2` | Required | Sin revocación en vivo para sesiones mTLS salientes del `Coordinator` | Etapa 3B | Completada (Etapa 3B) |
| `R3` | Required | `DispatchHandle::drop` no envía `WireMessage::Cancel` a Workers remotos | Etapa 3B | Completada (Etapa 3B) |
| `R4` | Required | `probe_inventory().await` inline congela `WorkerAgent::serve_session` 2 s cada 5 s en Windows + sin tope `active_requests` | Etapa 3A | Completada (Etapa 3A) |
| `R5` | Required | Afinidad en modo `Balanced` bloquea la promoción `Light → Heavy` | Etapa 3B | Completada (Etapa 3B) |
| `R6` | Required | Fuga de tarea en segundo plano (ciclo `Arc<Coordinator>`) en `register_local_worker` | Etapa 3B | Completada (Etapa 3B) |
| `R7` | Required | Flujo A no quema el código manual tras rechazo SAS + higiene menor (`zeroize` / caducidad previa) | Etapa 3A | Completada (Etapa 3A) |
| `R8` | Required | `apply_agent_policy_to_chat_body` no limita `n_predict` ni valores no enteros / negativos | Etapa 3B | Completada (Etapa 3B) |
| `O1` | Optional | Archivos > 1,000 líneas (`main.rs`, `pairing.rs`, etc.): descomponer antes de Etapas 4–5 | Etapa 3C | Completada (Etapa 3C) |
| `O2` | Optional | Reconexión secuencial en `spawn_peer_connector` (3B) + `Ping` periódico remoto (handoff Etapa 4) | Etapa 3B + Etapa 4 | Parcial (Etapa 3B: reconexión concurrente; pendiente `Ping` periódico en Etapa 4) |
| `O3` | Optional | Llamar `cfg.validate()` tras overrides CLI en `run_serve` | Etapa 3B | Completada (Etapa 3B) |
| `O4` | Optional | Limpiar 5 licencias sin usar en `deny.toml` (`0BSD`, `Apache-2.0 WITH LLVM-exception`, `CC0-1.0`, `MIT-0`, `Zlib`) | Etapa 3C | Completada (Etapa 3C) |

---

## 3. Catálogo detallado de hallazgos

### Critical

#### `C1` — DoS por bloqueo head-of-line en `MtlsServer::accept_session` y `PairingServer::accept_one_attempt`
- **Fase:** Etapa 3A
- **Ubicación:** `crates/speedia-router-net/src/mtls.rs:1000-1127`, `crates/speedia-router-net/src/pairing.rs:1047-1110`, `crates/speedia-router/src/main.rs:1181-1197`, `crates/speedia-router/src/main.rs:1653-1664`.
- **Causa raíz e impacto:** Tanto `MtlsServer::accept_session()` como `PairingServer::accept_one_attempt()` aceptan un socket TCP y ejecutan secuencialmente el handshake TLS 1.3 (5 s), la lectura de `Hello` / solicitud de emparejamiento (5 s) y el envío de `HelloAck` antes de volver al bucle `accept()`. Un solo host no autenticado en la LAN que abra un socket TCP sin enviar bytes bloquea durante 5–15 s a todo el servidor, anulando el semáforo de 64 conexiones.
- **Corrección:** Separar `listener.accept()` (validación de IP privada + adquisición de permiso del semáforo) del handshake TLS y el intercambio de `Hello`/`HelloAck`, despachando cada handshake en una tarea Tokio concurrente acotada. Aplicar el mismo patrón a `PairingServer`.

#### `C2` — Doble escape JSON-en-JSON desborda `MAX_WIRE_FRAME_BYTES` y tumba todo el enlace mTLS
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-protocol/src/wire.rs:13-19`, `crates/speedia-router-net/src/coordinator.rs:547-557`, `crates/speedia-router-net/src/coordinator.rs:1066-1085`.
- **Causa raíz e impacto:** `MAX_INFERENCE_BODY_BYTES` es `229_376` (224 KiB) y `MAX_WIRE_FRAME_BYTES` es `262_144` (256 KiB). Como `InferenceRequest.body_json` es un `String` serializado dentro del JSON de `WireMessage`, comillas, barras y saltos de línea en prompts con código o JSON se expanden un 25–100 %. Una petición válida de ~190 KiB supera el chequeo local `body_json.len() <= MAX_INFERENCE_BODY_BYTES`, entra en `outbound_tx` y falla `writer.send_message(&msg)` en `writer_task`, ejecutando `break` y cerrando toda la sesión mTLS del Worker para todas las peticiones en curso.
- **Corrección:** Validar el tamaño del `WireMessage` ya serializado contra `MAX_WIRE_FRAME_BYTES` *antes* de encolarlo (devolviendo `CoordinatorError::PayloadTooLarge` / HTTP `413` limpio), y endurecer `writer_task` para que un error de serialización o de tamaño local descarte únicamente ese frame sin cerrar el enlace.

#### `C3` — Falta verificación de rol (`PeerRole`) y `InventoryUpdate.node_id` falsificable sobre mTLS
- **Fase:** Etapa 3A (pairing, mTLS, Worker) + Etapa 3B (Coordinator)
- **Ubicación:** `crates/speedia-router-net/src/pairing.rs:1104-1255`, `crates/speedia-router-net/src/mtls.rs:1058-1072`, `crates/speedia-router-net/src/mtls.rs:1240-1250`, `crates/speedia-router-net/src/worker.rs:490-575`, `crates/speedia-router-net/src/coordinator.rs:534-585`.
- **Causa raíz e impacto:**
  1. `PairingServer` persiste el `role` auto-declarado por el cliente sin restringir roles permitidos.
  2. `MtlsServer::accept_session` y `connect_mtls` validan `peer_hello.node_id == peer.node_id`, pero nunca `peer_hello.role == peer.role`.
  3. `WorkerAgent::serve_session` no exige `session.peer().role == PeerRole::Coordinator` antes de ejecutar `SetPaused` o `InferenceRequest`.
  4. `Coordinator::register_remote_session` no exige `session.peer().role == PeerRole::Worker`, y al recibir `WireMessage::InventoryUpdate(inv)` (`coordinator.rs:577-583`) nunca verifica `inv.node_id == reader_peer_id`, permitiendo suplantar el `node_id` de otro nodo en `WorkerSlot::to_snapshot()`.
- **Corrección:** Restringir roles permitidos durante el emparejamiento; verificar `peer_hello.role == peer.role` en ambos lados de mTLS; exigir rol autorizado en `WorkerAgent::serve_session` y `Coordinator::register_remote_session`; y rechazar/ignorar `InventoryUpdate` cuando `inv.node_id != reader_peer_id`.

#### `C4` — Carrera *lost wakeup* en `Coordinator::acquire_any_candidate` (stalls de 30 s)
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-net/src/coordinator.rs:943-990`.
- **Causa raíz e impacto:** El bucle comprueba `try_acquire_worker_slot()` y luego ejecuta `self.queue_notify.notified().await`. `Notify::notify_waiters()` no guarda permiso si ningún waiter se ha registrado aún; si un Worker queda libre en esa ventana, la petición duerme hasta agotar `queue_wait_timeout` (30 s) y devuelve `503 Busy` con el Worker ocioso.
- **Corrección:** Crear, pinear (`tokio::pin!`) y habilitar (`notified.as_mut().enable()`) el future `Notified` *antes* de intentar `try_acquire_worker_slot()`.

---

### Required

#### `R1` — `OpenAiApiServer` sin timeouts HTTP/1.1 ni límite de cabeceras o keep-alive
- **Fase:** Etapa 3A
- **Ubicación:** `crates/speedia-router-net/src/openai_api.rs:170-180`.
- **Causa raíz e impacto:** `http1::Builder::new().serve_connection(...)` no configura `header_read_timeout`, `max_headers` ni `max_buf_size`, y deja keep-alive abierto indefinidamente. 64 sockets locales lentos o inactivos agotan permanentemente `conn_semaphore`.
- **Corrección:** Fijar `header_read_timeout`, `max_headers`, `max_buf_size` y desactivar o acotar por inactividad el keep-alive (verificando compatibilidad con los tests existentes de `stage3_coordinator.rs` y `stage3_log_privacy.rs`).

#### `R2` — Sin revocación en vivo para sesiones mTLS salientes del `Coordinator`
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-net/src/mtls.rs:1252-1270`, `crates/speedia-router-net/src/coordinator.rs:688-737`.
- **Causa raíz e impacto:** `connect_mtls` crea un `watch::channel(false)` desconectado (`_registration: None`). `Coordinator` no expone `revoke_peer(node_id)` y `spawn_peer_connector` solo omite peers revocados al reconectar: una sesión `RemoteWorkerLink` ya abierta sigue atendiendo peticiones tras revocar el peer.
- **Corrección:** Añadir `Coordinator::revoke_peer(node_id, revoked_at_unix_ms)` que revoque en `PeerStore`, desconecte/retire el `WorkerSlot` activo (abortando `reader_task`/`writer_task`) y notifique a la cola; reconciliar también revocaciones en `spawn_peer_connector`.

#### `R3` — `DispatchHandle::drop` no envía `WireMessage::Cancel` a Workers remotos
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-net/src/coordinator.rs:302-318`.
- **Causa raíz e impacto:** Si el cliente HTTP desconecta antes del primer token (carga de modelo / prefill) o durante `stream: false`, `Drop` aborta Workers locales pero en Workers remotos solo llama a `unregister_pending()`, dejando a la GPU remota generando hasta el final.
- **Corrección:** Mantener un flag `completed: bool` en `DispatchHandle::Remote` y enviar `CancelReason::ClientDisconnected` en `Drop` si `!completed`.

#### `R4` — `probe_inventory().await` inline congela `WorkerAgent::serve_session` + sin tope de concurrencia
- **Fase:** Etapa 3A
- **Ubicación:** `crates/speedia-router-net/src/worker.rs:490-585`, `crates/speedia-router-net/src/worker.rs:612-665`.
- **Causa raíz e impacto:** `serve_session` espera `self.probe_inventory().await` directamente dentro del bucle `tokio::select!` cada 5 s (y en cada `RequestInventory`/`SetPaused`). En Windows, un puerto loopback cerrado (`8080`/`11434`) consume los 2 s del timeout, congelando `Cancel`, `Ping` y nuevas peticiones el 40 % del tiempo. Además, `dispatch_inference` no acota `active_requests`.
- **Corrección:** Ejecutar el sondeo de inventario en una tarea en segundo plano que publique snapshots vía `watch` (notificable por `SetPaused`/`RequestInventory`), y añadir `max_active_requests` en `WorkerConfig` respondiendo `WireErrorCode::WorkerBusy`.

#### `R5` — Afinidad en modo `Balanced` bloquea la promoción `Light → Heavy`
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-core/src/routing.rs:525-667`.
- **Causa raíz e impacto:** Turno 1 (`Light`) fija afinidad en el modelo rápido; Turno 2 (`Heavy`) ordena primero el modelo grande, pero el Paso 5 mueve incondicionalmente la afinidad previa al índice 0, atrapando la conversación en el modelo pequeño.
- **Corrección:** Exponer el `high_water_weight` previo de `AffinityTable` y aplicar la afinidad solo cuando `weight == prev_weight` (permitiendo la promoción `Light → Heavy` y fijando después la nueva afinidad).

#### `R6` — Fuga de tarea en segundo plano sin apagado en `Coordinator::register_local_worker`
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-net/src/coordinator.rs:477-505`.
- **Causa raíz e impacto:** Spawnea un bucle infinito reteniendo `Arc<Coordinator>` y `Arc<WorkerAgent>` sin `shutdown_rx` ni `JoinHandle`, formando un ciclo de referencias que impide liberar `Coordinator`.
- **Corrección:** Pasar `shutdown_rx: watch::Receiver<bool>` (o usar `Weak<Coordinator>` + salida al fallar `upgrade()` o al dispararse `shutdown_rx`).

#### `R7` — Flujo A no quema el código manual tras rechazo SAS + higiene menor de secretos
- **Fase:** Etapa 3A
- **Ubicación:** `crates/speedia-router-net/src/pairing.rs:1185-1208`, `crates/speedia-router-net/src/pairing.rs:1477-1489`, `crates/speedia-router-net/src/pairing.rs:1609-1625`.
- **Causa raíz e impacto:** Un rechazo SAS en Flujo A (indicador de MITM activo) deja el código manual válido el resto de los 120 s; `req.code` no se limpia con `zeroize()` en `pair_join_manual`; y `pair_join_cli_token` no pre-comprueba `parsed.expires_at_unix_ms` antes de conectar TCP.
- **Corrección:** Cerrar/quemar la ventana manual al producirse `PairingSasRejected`, aplicar `zeroize()` sobre `req.code` tras enviarlo, y validar caducidad del token CLI contra `clock.now_unix_ms()` antes de marcar TCP.

#### `R8` — `apply_agent_policy_to_chat_body` no limita `n_predict` ni valores no enteros
- **Fase:** Etapa 3B
- **Ubicación:** `crates/speedia-router-core/src/agent_store.rs:465-492`.
- **Causa raíz e impacto:** Un cliente apuntando a `llama-server` puede enviar `"n_predict": 32768` junto a `"max_tokens": 256` o un float como `"max_completion_tokens": 32768.0` para evadir `max_tokens_cap`.
- **Corrección:** Aplicar clamping también a `n_predict` cuando esté presente, y sobrescribir con `cap` cualquier valor no entero o negativo en `max_tokens`, `max_completion_tokens` y `n_predict`.

---

### Optional / Estructurales

- **`O1` (Etapa 3C) — Tamaño de archivos > 1,000 líneas:** `main.rs` (2,028), `pairing.rs` (1,870), `coordinator.rs` (1,556), `routing.rs` (1,441), `engines.rs` (1,350), `storage.rs` (1,334), `mtls.rs` (1,272). Descomponer primero `main.rs` y `pairing.rs` antes de Etapas 4 y 5.
- **`O2` (Etapa 3B + Etapa 4) — Reconexión concurrente y `Ping` periódico:** `spawn_peer_connector` reconecta Workers en serie (corregir en Etapa 3B). `Coordinator` maneja `Pong` pero aún no envía `Ping` periódico (se resuelve con el heartbeat de la Etapa 4).
- **`O3` (Etapa 3B) — Validación de configuración tras overrides CLI:** en `run_serve` (`crates/speedia-router/src/main.rs:1467-1510`), llamar `cfg.validate()` tras aplicar `--openai-port`, `--preferred-node`, etc.
- **`O4` (Etapa 3C) — Limpieza menor de `deny.toml`:** retirar las 5 licencias permitidas sin uso (`0BSD`, `Apache-2.0 WITH LLVM-exception`, `CC0-1.0`, `MIT-0`, `Zlib`) solo tras verificar con `cargo deny check`.

---

## 4. Fortalezas verificadas

- **Criptografía y red:** TLS 1.3 exclusivo con `rustls` + `ring` (0 `aws-lc`), tickets/resumption desactivados para impedir evasión de revocación, SAS RFC 5705 vinculado a los SHA-256 ordenados de ambos certificados, manejo de IPv4-mapped IPv6 en `lan_filter.rs` y filtrado de adaptadores virtuales en `lan_interfaces.rs`.
- **Almacenamiento y aislamiento:** DACL NTFS protegida en Windows y `0o600`/`0o700` en Unix, escrituras atómicas, cuarentena ante corrupción, protección D18 contra esquemas futuros y lectura estrictamente *read-only* y tolerante de `SpeedIA-Desktop`.
- **Privacidad y pruebas:** `Zeroizing` + `Debug` redactado en secretos, tokens, prompts y chunks; 3 suites `TRACE` anti-fugas (`log_privacy`, `stage2_log_privacy`, `stage3_log_privacy`) y simulación real de MITM TLS 1.3 en `stage1_security.rs`.
