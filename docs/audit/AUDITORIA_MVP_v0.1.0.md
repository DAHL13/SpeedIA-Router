# SpeedIA Router — Auditoría Integral Pre-Release MVP `v0.1.0` (Etapa 8)

- **Fecha:** 2026-12-27
- **Versión auditada:** `0.1.0` (`NETWORK_VERSION = "0.1.0"`, commit base `15e33d8` + remediaciones de Etapa 8)
- **Alcance:** Auditoría adversarial integral extremo a extremo sobre el workspace completo:
  1. Seguridad LAN, transporte mTLS TLS 1.3 (`rustls` + `ring`), filtro IP privado, emparejamiento dual, `WorkerAgent`, conectores locales `llama.cpp`/`Ollama`, mDNS y persistencia endurecida (`crates/speedia-router-protocol`, `crates/speedia-router-core`, `crates/speedia-router-net`).
  2. Frontera HTTP local `/v1/*` (`openai_api.rs`), API de control `/api/*` (`local_api/`), `Coordinator`, `heartbeat`, `net_bench` y Panel Web único (`ui/`).
  3. Binario CLI/demonio (`crates/speedia-router`), shell de escritorio Tauri 2 (`src-tauri/`), `InstanceLock`, lanzador de navegador, empaquetado multiplataforma (`scripts/`), CI/CD (`.github/workflows/`) y licencias/cadena de suministro (`Cargo.lock`, `deny.toml`, `ui/package-lock.json`, `THIRD_PARTY_LICENSES.txt`).
- **Veredicto:** **APROBADO PARA MVP `v0.1.0` — 0 hallazgos Critical, High o Medium sin resolver.**

---

## 1. Matriz de verificación de invariantes (Sección 5 de `00_CONTEXTO_ROUTER.md`)

| Invariante | Estado | Evidencia / Tests de regresión en CI |
| --- | --- | --- |
| `llama.cpp` y `Ollama` estrictamente en `127.0.0.1` en todas las rutas | **Cumplida** | `engines.rs` rechaza no-`127.0.0.1` y no sigue redirecciones `30x`; `desktop.rs` valida `host`/`bind`/`address`/`hostname` junto a `port`; test `stage8_engine_30x_redirect_never_followed_and_over_128_models_truncated_cleanly`. |
| Filtro LAN privada entrante y saliente (incl. IPv4-mapped IPv6, multicast y link-local) | **Cumplida** | `LanPolicy` en `lan_filter.rs`, `mtls.rs`, `pairing/` y `doctor.rs` rechaza `::ffff:8.8.8.8`, `::ffff:127.0.0.1`, `::ffff:169.254.169.254`, `224.0.0.1`, `ff02::1`; test `stage8_ipv4_mapped_ipv6_multicast_link_local_rejected_end_to_end`. |
| Emparejamiento dual anti-MITM y anti-fuerza bruta (120 s, lockout 5 fallos, SAS exporter, no reutilización, `subtle`) | **Cumplida** | `pairing/{codes,state,server,client}.rs`: `ensure_gate_open()` antes de metadatos, rechazo SAS local corta de inmediato (< 500 ms) aunque un MITM retenga el socket, `Zeroizing`/zeroize en secretos, Flow B bloqueado con `sas_in_progress`; tests `stage1_security_and_pairing.rs`, `stage3a_audit1_regressions.rs`, `stage8_flow_a_sas_rejection_aborts_immediately_even_when_mitm_peer_stalls`. |
| Revocación inmediata de sesiones activas (entrantes, salientes y reconciliada desde disco) | **Cumplida** | `InboundSessionTerminator` enlazado en `Coordinator::revoke_peer` (`mode = both`) + `PeerStore::reload_from_disk_if_changed()` con ticker de 500 ms en `worker`/`both`; test `stage8_live_inbound_and_disk_reconciled_revocation_terminates_active_sessions`. |
| Panel Web `hyper` y API `/v1/*` endurecidos (DNS rebinding, CSRF, D41, 0 CORS, CSP estricta, *fail-closed*) | **Cumplida** | Validación estricta de `Host` único + puerto exacto (`bound_port`), rechazo de `Origin` y `Sec-Fetch-Site` no permitidos, headers duplicados rechazados, cookies `HttpOnly; SameSite=Strict` + `X-SpeedIA-Router-CSRF`, CSP sin inline (`axe-core` + `csp-and-parity.test.ts`), rotación de token expulsa SSE bloqueados, alertas visibles *fail-closed* en UI; tests `stage5_local_api.rs`, `stage8_openai_and_local_api_dns_rebinding_csrf_duplicate_headers_and_fail_closed`, `stage8_stalled_sse_evicts_on_rotation_and_concurrent_config_updates_stay_consistent`. |
| Privacidad: 0 prompts, respuestas, claves, tokens, códigos PIN/SAS o rutas locales innecesarias | **Cumplida** | `path_label(path)` y `CoreError::public_message()` eliminan rutas locales con nombre de usuario de logs y respuestas HTTP; test aislado a nivel `TRACE` `stage8_zero_secrets_prompts_or_local_paths_leak_in_trace_logs_or_http_errors` + suites `stage1`–`stage5` `log_privacy`. |
| Concurrencia, cancelación, aislamiento de clientes lentos y estabilidad | **Cumplida** | `reader_task` dedicado y *cancel-safe* en `WorkerAgent::serve_session`, `route_pending_nonblocking` en `Coordinator` sin bloqueo HoL, `Weak<Coordinator>` sin ciclos `Arc`, watchdog de benchmark inactivo (15 s) y `NetBenchFinish` siempre enviado, serialización de escrituras de configuración (`config_write_lock`) y `NetBenchStore` *disk-first*; test `stage8_concurrent_cancel_slow_client_isolation_reconnects_and_cancelled_bench_recovery`. |
| Cadena de suministro, licencias MIT/permisivas y workflows CI/Release | **Cumplida** | `cargo deny check` (`0`), `cargo audit` (`0` vulns / 458 deps), `npm audit --audit-level=moderate` (`0` vulns), 0 `aws-lc`, 0 `zbus`, `THIRD_PARTY_LICENSES.txt` sincronizado y embebido en todos los paquetes, `.github/workflows/{ci,release}.yml` con `permissions: {}` y 100 % de acciones fijadas por SHA-40. |

---

## 2. Catálogo completo de hallazgos y remediaciones (Etapa 8)

### 2.1 Hallazgo Crítico (1 encontrado -> 1 remediado)

| ID | Módulo | Hallazgo | Remediación aplicada | Estado |
| --- | --- | --- | --- | --- |
| `C-1` | `src-tauri/tauri.conf.json`, `scripts/` | La configuración de empaquetado carecía de metadatos de distribución (`publisher`, `license`, `licenseFile`, `resources` para `LICENSE` y `THIRD_PARTY_LICENSES.txt`, configuración NSIS per-user `es`/`en` y WiX `upgradeCode`), y no existían scripts reproducibles de empaquetado ni workflow `release.yml`. | Actualizado `src-tauri/tauri.conf.json` (validado con `tauri-build`), añadidos `scripts/generate-third-party-licenses.py`, `THIRD_PARTY_LICENSES.txt`, `scripts/installers/{windows.nsi,windows.wxs}`, `scripts/package-windows.ps1`, `scripts/package-linux.sh` y `.github/workflows/release.yml`. | **Resuelto** |

### 2.2 Hallazgos Altos (8 encontrados -> 8 remediados)

| ID | Módulo | Hallazgo | Remediación aplicada | Estado |
| --- | --- | --- | --- | --- |
| `H-1` | `openai_api.rs` | `Host` no validaba el puerto exacto (`bound_port`) ni rechazaba cabeceras `Host` duplicadas, `Origin` o `Sec-Fetch-Site` en peticiones *simple POST* desde navegador. | Añadido `single_header_str` y `is_valid_loopback_host_for_port`, rechazo de cualquier `Origin` y `Sec-Fetch-Site != none`, y cabeceras `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer` y `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'`. | **Resuelto** |
| `H-2` | `coordinator/session.rs`, `coordinator/dispatch.rs` | `route_pending` hacía `tx.send().await` dentro de `reader_task`, permitiendo que un cliente SSE lento causara bloqueo *head-of-line* sobre el enlace mTLS compartido (congelando *heartbeats* y otros streams); además `reader_task`/`writer_task` retenían `Arc<Coordinator>` creando ciclo de referencias. | Sustituido por `route_pending_nonblocking` (`try_send` con expulsión limpia solo del consumidor lento + `Cancel`), envío acotado en `dispatch.rs`, y cambio a `Weak<Coordinator>` con `mark_link_offline_if_same` simétrico. | **Resuelto** |
| `H-3` | `local_api/auth.rs`, `local_api/sse.rs` | `Sec-Fetch-Site` usaba lista negra (aceptando valores compuestos/desconocidos); las cabeceras duplicadas (`Host`/`Origin`/`X-SpeedIA-Router-CSRF`) tomaban solo la primera; la difusión SSE hacía `tx.send().await` bloqueando la rotación de tokens ante clientes colgados; `local.token` no se limpiaba al caer el servidor; y las cookies falsificadas en `GET` no contabilizaban en el lockout. | Cambiado a lista blanca estricta (`same-origin`/`none`), `single_header_str`, `try_send` en `sse.rs`, limpieza de `local.token` en `Drop`, `token_file_lock` en rotación y contabilidad de lockout en cookies inválidas. | **Resuelto** |
| `H-4` | `pairing/server.rs`, `pairing/client.rs` | En Flujo A, `tokio::join!` bloqueaba hasta 100 s si un MITM retenía su `ManualConfirm` aunque el operador local ya hubiese rechazado el SAS. | Sustituido por `tokio::select!` de cortocircuito: el rechazo local quema la ventana y cierra en `< 500 ms`, con drenado acotado de 50 ms para evitar RST prematuro en Windows. | **Resuelto** |
| `H-5` | `peer_store.rs`, `mtls.rs`, `coordinator/session.rs`, `cli/serve.rs` | En modo `worker`/`--no-ui` (sin `LocalApiServer`), ejecutar `peers revoke` en CLI no desconectaba sesiones mTLS entrantes ya activas; y en `mode = both`, `Coordinator::revoke_peer` solo cerraba enlaces salientes. | Añadido `InboundSessionTerminator`, `PeerStore::reload_from_disk_if_changed()` (con *hash* SHA-256 de disco y *fail-closed* ante corrupción), `MtlsServer::reconcile_revocations_from_disk()` en `accept_pending` + ticker de 500 ms en `worker`/`both`, y enlace de `InboundSessionTerminator` en `Coordinator`. | **Resuelto** |
| `H-6` | `src-tauri/src/supervisor.rs` | La variable de entorno `SPEEDIA_ROUTER_BIN` permitía redirigir la ruta del binario hijo incluso en compilaciones `release`. | Restringido estrictamente a `#[cfg(any(debug_assertions, test))]`; además propagado `--data-dir` en modo portable si el demonio reside en otro directorio. | **Resuelto** |
| `H-7` | `crates/speedia-router-core/src/browser.rs` | `open_loopback_panel_url` aceptaba `expected_port == 0`, hacía *fallback* a `rundll32.exe` en `PATH` en Windows y heredaba `stdio` del proceso padre. | Rechaza puerto `0`, resuelve `System32\rundll32.exe` mediante Win32 `GetSystemDirectoryW` verificando que no es *symlink* (sin *fallback* a `PATH`), usa `/usr/bin/open` en macOS y desacopla `Stdio::null()`. | **Resuelto** |
| `H-8` | `crates/speedia-router-net/src/worker.rs` | `WorkerAgent::serve_session` sondeaba `reader.recv_message_idle()` directamente dentro de `tokio::select!` junto a `pause_rx`, `inv_rx` y `bench_watchdog`; al dispararse cualquier rama a mitad de un frame TLS multi-registro (como un bloque de 128 KiB), la cancelación de la lectura no *cancel-safe* corrompía el flujo binario. | Extraído a un `reader_task` dedicado protegido por `AbortTaskGuard` enviando mensajes decodificados por `mpsc::channel(64)` (100 % *cancel-safe* en `tokio::select!`). Verificado con `stage4_net_bench`. | **Resuelto** |

### 2.3 Hallazgos Medios (16 encontrados -> 16 remediados)

| ID | Módulo | Hallazgo | Remediación aplicada | Estado |
| --- | --- | --- | --- | --- |
| `M-1` | `storage.rs`, `error.rs`, `paths.rs`, `desktop.rs`, `instance_lock.rs`, `local_api/` | Mensajes de error y advertencias incluían `path.display()` (exponiendo el nombre de usuario del sistema operativo en logs y respuestas HTTP). | Introducido `path_label(path)` (solo nombre de archivo) y `CoreError::public_message()`, más `core_error_response` en `local_api` mapeando *fail-closed* a `503` y `D18` a `409`. Verificado por `stage8_log_privacy`. | **Resuelto** |
| `M-2` | `storage.rs`, `paths.rs`, `instance_lock.rs` | Posible TOCTOU de *symlink* entre `symlink_metadata` y `File::open` en Unix; `paths.rs` usaba `!path.exists()` que sigue *symlinks* colgantes; `InstanceLock::is_held` en Unix pedía `try_lock` exclusivo pudiendo chocar con arranque concurrente. | Validación `dev`/`ino` tras abrir en Unix, `fs::symlink_metadata(&path).is_err()` en `paths.rs`, y `try_lock_shared()` + reintento breve + `restrict_file_permissions` en `instance_lock.rs`. | **Resuelto** |
| `M-3` | `net_bench.rs` (core & net), `worker.rs`, `coordinator/bench.rs` | `NetBenchStore::record_sample` escribía RAM antes que disco (carrera ante fallo/concurrencia); cancelar o fallar un benchmark tras `NetBenchReady` podía dejar `bench_in_progress = true` en el Worker. | `record_sample` cambiado a *disk-first* bajo lock de escritura; `execute_bench_protocol` y `BenchGuard::drop` envían siempre `NetBenchFinish`; watchdog de 15 s (`expire_if_idle`) en Worker. | **Resuelto** |
| `M-4` | `local_api/{routes,advanced_routes}.rs` | Mutaciones concurrentes de `router_config.json` (preset, modo avanzado, aliases, red) hacían lectura-modificación-escritura sin serialización, pudiendo perder cambios entre sí. | Añadido `config_write_lock` + `update_router_config_serialized` cubriendo todas las rutas de configuración. | **Resuelto** |
| `M-5` | `local_api/pairing_routes.rs` | Falta de `deny_unknown_fields` en `PairingJoinBody`; posible superación de `MAX_PENDING_PAIRING_SESSIONS` bajo concurrencia; tareas de emparejamiento sin abortar en `Drop`. | Añadido `deny_unknown_fields`, reserva atómica `in_flight_pairing`, `Zeroizing<String>` en secretos y `AbortTaskOnDrop` + `PendingPairingSession::Drop`. | **Resuelto** |
| `M-6` | `local_api/client.rs`, `src-tauri/src/local_client.rs` | Falta de validación estricta del token/método/ruta (riesgo de inyección CRLF si un archivo `local.token` estuviese corrupto), falta de *deadline* global en `local_client.rs` y ausencia de zeroize en buffers temporales de respuesta. | Validación estricta de token/método/ruta, validación `HTTP/1.` y `\r\n` en *chunks*, *deadline* global `IO_TIMEOUT`, buffers `Zeroizing`, comprobación exacta de `queried_port` en `issue_bootstrap_url` y saneado de errores (`<= 256` chars sin CTL/BiDi). | **Resuelto** |
| `M-7` | `pairing/{codes,state,server}.rs` | `PairingTokenWirePayload.s` no se zeroizaba; `Rejected.message` no filtraba controles BiDi; Flow B no verificaba `ensure_gate_open()` antes de metadatos ni contaba secretos malformados como intentos fallidos; el servidor persistía el puerto efímero del cliente en `last_lan_addr`. | Añadido `Drop` con `zeroize()`, saneado de `Rejected.message` (CTL/BiDi + 256 chars), `ensure_gate_open()` primero, conteo de fallos en Flow B, bloqueo con `sas_in_progress` y `last_lan_addr: None` en servidor. | **Resuelto** |
| `M-8` | `worker.rs`, `engines.rs` | Un motor local con `> 128` modelos fallaba al serializar `WorkerInventory`; `sanitize_error_message`/`sanitize_content_type` no filtraban caracteres Unicode BiDi; códigos de estado HTTP extremos no estaban acotados; errores `Protocol`/`FrameTooLarge` en `writer_task` del Worker cerraban la sesión mTLS entera. | Truncado determinista a `MAX_MODELS_PER_INVENTORY` (priorizando modelos `loaded == true`), filtrado BiDi, acotado de estado `100..=599` (fallback `502`) y aislamiento de errores de frame en `writer_task`. | **Resuelto** |
| `M-9` | `mtls.rs`, `heartbeat.rs` | `read_wire_message_idle` permitía bloqueo indefinido enviando 1–3 bytes del prefijo de longitud; `HeartbeatLinkState::on_pong` reseteaba `missed_pongs` incluso ante `Pong` no solicitados o con `seq` desconocido. | Lectura de bytes `1..4` del prefijo acotada bajo `body_timeout`; `on_pong` exige coincidencia exacta en `pending_pings.remove(&seq)`. | **Resuelto** |
| `M-10` | `coordinator/{session,dispatch}.rs` | `register_remote_session` aceptaba sesiones con el propio `node_id`; `in_flight_local` dependía de lock en vez de CAS atómico por slot; `DispatchHandle::Remote` se construía después de `outbound_tx.send().await`. | Rechazo de propio `node_id`, `Arc<AtomicUsize>` con `compare_exchange_weak` por slot, y construcción previa de `DispatchHandle::Remote`. | **Resuelto** |
| `M-11` | `mdns.rs` | `disable_interface(IfKind::All)` ignoraba error; fallo en arranque podía filtrar `ServiceDaemon`; `browse_lan_nodes` no tenía tope de entradas ni filtraba BiDi en nombres TXT. | Propagación de error, `DaemonCleanupGuard`, tope `MAX_DISCOVERED_LAN_NODES = 64` y saneado BiDi. | **Resuelto** |
| `M-12` | `desktop.rs` | `engine.json` leía `port` sin validar campos hermanos `host`/`bind`/`address`/`hostname` ni esquemas `HTTP://` en mayúsculas, pudiendo asumir `127.0.0.1` para un motor ligado a otra IP. | Validación de campos hermanos de host (rechazo si no es loopback), normalización *case-insensitive* de esquema y advertencia explícita ante IPv6 sin puerto. | **Resuelto** |
| `M-13` | `cli/serve.rs`, `cli/pair.rs`, `crates/speedia-router/build.rs` | `serve --mode worker` / `--no-ui` dejaba un `local.token` obsoleto en disco si existía de una sesión previa; `--mode worker --open-panel` no se rechazaba; `mode = both` no anunciaba `PeerRole::Worker` en mDNS; secretos en `pair.rs` sin `Zeroizing`; `build.rs` no validaba contención `canonical.starts_with(canonical_root)`. | Eliminación de `local.token` obsoleto en `worker`/`--no-ui`, rechazo de `--mode worker --open-panel`, anuncio `PeerRole::Worker` en `both`, `Zeroizing` en `pair.rs` y validación estricta de ruta canónica + pánico en `release` ante error de lectura en `build.rs`. | **Resuelto** |
| `M-14` | `src-tauri/src/{lib,tray,supervisor}.rs` | `is_allowed_panel_url` fallaba para puerto `80` y no rechazaba puerto `0`; `--data-dir ""` era aceptado; fallos fatales de arranque en Windows release (`windows_subsystem = "windows"`) eran invisibles; `maybe_rebootstrap_and_show_window` carecía de guardia anti-reentrada y `detect_windows_locale` de chequeo de longitud. | Corregido `is_allowed_panel_url`, rechazado `--data-dir ""`, añadido `report_fatal_startup_error` (`speedia-router-app.log` + `MessageBoxW` localizado salvo `SPEEDIA_NO_MESSAGEBOX`), `rebootstrap_in_flight: AtomicBool`, manejo limpio de `RunEvent::ExitRequested { code: Some(_) }` y chequeo de límites en `detect_windows_locale`. | **Resuelto** |
| `M-15` | `ui/src/{App.tsx,AgentsAndRecipesPanel.tsx,i18n/}` | El estado *fail-closed* (`peers_fail_closed` / `agents_fail_closed`) no mostraba una alerta prominente en la vista principal; revocar/borrar un agente recién creado dejaba visible su `oneTimeSecret` en memoria. | Añadidos banners `<Alert variant="error">` bilingües (`es`/`en`) en `App.tsx` y limpieza inmediata de `oneTimeSecret` al revocar o borrar ese agente. | **Resuelto** |
| `M-16` | `.github/workflows/ci.yml` | Faltaba `timeout-minutes` en todos los jobs, `--locked` en comandos `cargo` y verificación simétrica en Windows del árbol de dependencias sin LAN/TLS/`zbus`/`reqwest` en `speedia-router-app`. | Añadidos `timeout-minutes`, `--locked` en todo el CI y verificación `cargo tree --locked -p speedia-router-app` en ambos sistemas operativos (Linux y Windows). | **Resuelto** |

### 2.4 Notas informativas documentadas

- **`[I-1]` Lanzamiento de navegador externo (`--open-panel` / bandeja):** Pasar el token de un solo uso `http://127.0.0.1:<port>/?t=<hex>` al lanzador del SO (`System32\rundll32.exe` / `/usr/bin/open` / `xdg-open`) es inherente al lanzamiento de navegadores externos en sistemas multiusuario; el riesgo está mitigado porque el token es de un solo uso, en memoria RAM, expira al consumirse con redirección `302 Found` a `/`, está ligado a `127.0.0.1` y nunca se registra en logs. Documentado explícitamente en `SECURITY.md` recomendando la ventana integrada de `speedia-router-app` para máximo aislamiento local.

---

## 3. Verificación automatizada final y cadena de suministro

*(Resultados verificados en host Windows x64 tras aplicar todas las remediaciones de Etapa 8)*

| Verificación | Comando | Resultado |
| --- | --- | --- |
| UI Typecheck | `cd ui && npm run typecheck` | **OK (`0`)** |
| UI Tests + WCAG 2.1 AA (`axe-core`) + CSP | `cd ui && npm run test` | **OK (`0`)** — 5 archivos / 11 tests, 0 violaciones `axe-core` |
| UI Build | `cd ui && npm run build` | **OK (`0`)** — 0 scripts/estilos inline |
| UI Supply Chain | `cd ui && npm audit --audit-level=moderate` | **OK (`0`)** — 0 vulnerabilidades |
| Rust Format | `cargo fmt --all -- --check` | **OK (`0`)** |
| Rust Clippy (all targets) | `cargo clippy --locked --workspace --all-targets -- -D warnings` | **OK (`0`)** |
| Rust Clippy (prod `unwrap_used`) | `cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` | **OK (`0`)** |
| Rust Tests (workspace completo) | `cargo test --locked --workspace` | **OK (`0`)** — **167 passed, 0 failed** en 29 targets (incluye `stage8_security_audit` 7/7 y `stage8_log_privacy` 1/1 a nivel `TRACE`) |
| Rust Licencias & Bans | `cargo deny check` | **OK (`0`)** — `advisories ok, bans ok, licenses ok, sources ok` |
| Rust Vulnerabilidades (RustSec) | `cargo audit` | **OK (`0`)** — 0 vulnerabilidades / 458 dependencias |
| Prohibiciones `Cargo.lock` | Búsqueda `aws-lc` y `zbus` en `Cargo.lock` | **OK (`0`)** — 0 coincidencias |
| Aislamiento bidireccional `cargo tree` | `speedia-router` (0 GUI/Tauri) y `speedia-router-app` (0 LAN/TLS/`zbus`/`reqwest`) | **OK (`0`)** |
| Sincronización de licencias de terceros | `python scripts/generate-third-party-licenses.py --check` | **OK (`0`)** — 453 crates Rust + 10 paquetes UI runtime, 0 GPL/AGPL |
| Validación de workflows CI/Release | Validador Python `PyYAML` + regex SHA-40 sobre `ci.yml` y `release.yml` | **OK (`0`)** — `permissions: {}`, 36 acciones SHA-40 (23 en `ci.yml`, 13 en `release.yml`), 0 `${{` en `run:`, 0 `--clobber` |
| Sintaxis script Linux | `bash -n scripts/package-linux.sh` | **OK (`0`)** — terminaciones LF verificadas |
| Empaquetado Windows x64 + `SHA256SUMS.txt` | `powershell -File scripts\package-windows.ps1` | **OK (`0`)** — 4 artefactos (`setup.exe` 5.52 MB, `.msi` 6.14 MB, `-portable.zip` 8.04 MB, `-cli.zip` 4.44 MB) + hashes verificados |
| Prueba smoke de ZIP portable aislado | Extracción en temp aislado -> arranque `speedia-router-app.exe` -> `/api/v1/status` 200 + `data/` aislado -> apagado limpio | **OK (`0`)** — 0 procesos huérfanos |

---

## 4. Conclusión

Todos los criterios de aceptación de la **Etapa 8** quedan verificados y en verde con **0 hallazgos Critical, High o Medium pendientes**. El proyecto **SpeedIA Router `v0.1.0` (MVP)** queda listo para validación manual en 2 PCs reales (`docs/manual-testing.md`) y posterior creación de tag / publicación cuando el mantenedor lo indique explícitamente.

---

## 5. Revisión independiente de cierre post-Etapa 8 (`3fd69e6`)

Tras una revisión independiente sobre `3fd69e6` (con **167/167** tests en paralelo, `clippy`, `cargo audit`, `cargo deny`, `ui`, `generate-third-party-licenses.py --check` y 4/4 hashes SHA-256 en verde), se corrigieron 5 detalles adicionales antes de publicar `v0.1.0`:

- **`C1` — `.github/workflows/release.yml`:** añadido paso `Ensure NSIS and WiX v3 installers are available` en `package-windows` (`choco install nsis` / `wixtoolset 3.14.1` si faltan, ya que `windows-2025` / `windows-latest` no preinstala NSIS).
- **`R1` — Puerto por defecto en documentación:** corregido `127.0.0.1:4100` → `127.0.0.1:4667` (`DEFAULT_OPENAI_API_PORT`) en `README.md`, `README.es.md` y `docs/manual-testing.md`.
- **`R2` — Flag inexistente en documentación:** eliminado `--cli-token` de `pair listen` en `README.md`, `README.es.md` y `docs/manual-testing.md` (el comando imprime ambos flujos a la vez).
- **`O1` — CI de licencias:** añadido `python3 scripts/generate-third-party-licenses.py --check` al job `security-audit` en `.github/workflows/ci.yml`.
- **`O2` — Parser SPDX compuesto:** actualizada `requires_forbidden_copyleft` en `scripts/generate-third-party-licenses.py` para evaluar conjunciones `AND` y paréntesis anidados antes de disyunciones `OR`.
