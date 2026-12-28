# SpeedIA Router — Auditoría 2 (post-Etapas 4–6)

- **Fecha:** 2026-12-27
- **Rango auditado:** `b85b2a0..c4fb8dd` (`HEAD`: `c4fb8dd` en `main`, Etapas 4–6)
- **Alcance:** `speedia-router-protocol`, `speedia-router-core`, `speedia-router-net`, binario `speedia-router`, `build.rs`, `ui/`, `.github/workflows/ci.yml` y `.github/dependabot.yml`.
- **Veredicto:** **Request changes — remediar en Etapas 6A–6B antes de iniciar la Etapa 7.**

El trabajo de las Etapas 4–6 es muy sólido en seguridad perimetral y calidad de frontend (cero dependencias Rust nuevas, `0` vulnerabilidades en `cargo audit` y `npm audit`, mitigación D41 real, CSP estricta sin estilos/scripts inline, 0 violaciones WCAG 2.1 AA en `axe-core` y 5 suites `TRACE` anti-fugas). Sin embargo, la auditoría detectó **3 hallazgos Critical**, **7 Required** y **4 Optional/Estructurales** que deben corregirse antes de empaquetar la app Tauri en Etapa 7.

---

## 1. Verificación automatizada sobre `c4fb8dd`

| Check | Resultado | Notas |
| --- | --- | --- |
| `ui`: `npm run typecheck` | OK (`0`) | 0 errores TypeScript |
| `ui`: `npm run test` | OK (`0`) | **4 archivos, 8 pruebas** (paridad `es`/`en`, cero inline/CDN y **0 violaciones `axe-core` WCAG 2.1 AA**) |
| `ui`: `npm run build` | OK (`0`) | `dist/` compilado en 1.04 s (JS 426.22 kB, CSS 37.40 kB, 4 SVGs propios) |
| `ui`: `npm audit --audit-level=moderate` | OK (`0`) | **0 vulnerabilidades** |
| `cargo fmt --all -- --check` | OK (`0`) | Sin diferencias |
| `cargo clippy --workspace --all-targets -- -D warnings` | OK (`0`) | 0 warnings |
| `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` | OK (`0`) | 0 `unwrap()` en producción |
| `cargo test --workspace` | OK (`0`) | **132 passed, 0 failed** (paralelo en esta ejecución; ver `R5`) |
| `cargo audit` | OK (`0`) | 0 vulnerabilidades / 149 deps (**0 deps Rust nuevas en Etapas 4–6**) |
| `cargo deny check` | OK (`0`) | `advisories ok, bans ok, licenses ok, sources ok` |
| Búsqueda `aws-lc` en `Cargo.lock` | OK (`0`) | 0 coincidencias |

---

## 2. Tabla de seguimiento de remediación

| ID | Severidad | Resumen | Fase asignada | Estado |
| --- | --- | --- | --- | --- |
| `C1` | Critical | `DEFAULT_LOCAL_API_WRITE_TIMEOUT` (15 s) corta `pairing/confirm` (95 s) y `bench-net/run` multi-nodo | Etapa 6A | Completada |
| `C2` | Critical | `bench_remote_worker` no bloquea nuevas inferencias entrantes durante la prueba activa | Etapa 6A | Completada |
| `C3` | Critical | `persist_router_config_if_set` muta `Coordinator` en RAM antes de guardar en disco (`D18`/E/S) | Etapa 6A | Completada |
| `R1` | Required | Rama `503` de `LocalApiServer::serve` hace `tokio::spawn` sin límite secundario | Etapa 6A | Completada |
| `R2` | Required | Cerrar `AddPcDialog` durante confirmación SAS deja colgada la sesión pendiente y el Worker | Etapa 6A | Completada |
| `R3` | Required | `speedia-router peers revoke` falla si queda un `local.token` obsoleto/corrupto tras un crash | Etapa 6A | Completada |
| `R4` | Required | Desconexión entre `mdns_enabled` / `preferred_lan_interface` en UI y el proceso `serve` vivo | Etapa 6A | Completada |
| `R5` | Required | Inestabilidad de `stage4_net_bench` en CI paralelo + `payload.clone()` redundante de 128 KiB | Etapa 6A | Completada |
| `R6` | Required | Escape JSON incompleto en receta `generic` (`curl`) y `\r`/`\n` en `open_webui` / `continue` | Etapa 6A | Completada |
| `R7` | Required | `build.rs` no verifica si `ui/dist` es symlink y permite builds `release` con UI vacía en silencio | Etapa 6A | Completada |
| `O1` | Optional | Archivos grandes (`coordinator.rs` 2,393, `local_api/routes.rs` 1,531, `AgentsAndRecipesPanel.tsx` 740) | Etapa 6B | Completada (Etapa 6B) |
| `O2` | Optional | Declarar conflicto explícito `conflicts_with = "no_ui"` en `--open-panel` | Etapa 6A | Completada |
| `O3` | Optional | Errores silenciados en diálogos de borrado/revocación (`AgentsAndRecipesPanel`, `AliasesPanel`) | Etapa 6A | Completada |
| `O4` | Optional | Etiqueta específica para `skipped_busy` en tarjeta de nodo (`NodesSection.tsx`) | Etapa 6A | Completada |

---

## 3. Catálogo detallado de hallazgos

### Critical

#### `C1` — `DEFAULT_LOCAL_API_WRITE_TIMEOUT` (15 s) corta `pairing/confirm` (95 s) y `bench-net/run` multi-nodo
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router-net/src/local_api/mod.rs:364-379`, `crates/speedia-router-net/src/local_api/routes.rs:1079-1116`, `crates/speedia-router-net/src/local_api/routes.rs:1252`, `crates/speedia-router-net/src/local_api/routes.rs:1337`.
- **Causa raíz e impacto:** `LocalApiServer::serve` envuelve toda ruta distinta de `/api/v1/events` con un timeout plano de `15 s` (`write_timeout`). Sin embargo, `POST /api/v1/pairing/confirm` espera hasta `95 s` a que el usuario confirme el SAS en la otra PC, `POST /api/v1/bench-net/run` corre pruebas secuenciales de ~3–5 s por Worker remoto (excediendo `15 s` con varios nodos o enlaces lentos), y `POST /api/v1/pairing/join` compite contra el mismo tope de `15 s`. El servidor aborta con `408 Request Timeout`.
- **Corrección:** Asignar presupuestos de timeout por categoría de ruta (`write_timeout` para rutas estándar, `30 s` para `/api/v1/pairing/join`, `100 s` para `/api/v1/pairing/confirm`, y presupuesto acotado multi-nodo para `/api/v1/bench-net/run`).

#### `C2` — `bench_remote_worker` no bloquea nuevas inferencias entrantes durante la prueba activa
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router-net/src/coordinator.rs:530-595`, `crates/speedia-router-net/src/coordinator.rs:1375-1399`, `crates/speedia-router-net/src/worker.rs:740-805`, `crates/speedia-router-net/src/net_bench.rs:135-165`.
- **Causa raíz e impacto:** `bench_remote_worker` comprueba `in_flight_local == 0` y marca `link.hb_state.bench_active = true`, pero `Coordinator::try_acquire_worker_slot` nunca consulta `bench_active` y `WorkerAgent::dispatch_inference` nunca verifica `bench_session.active_bench_id.is_some()`. Una petición OpenAI concurrente durante un `bench-net` se despacha sobre el mismo enlace mTLS saturado con chunks de 128 KiB, rompiendo la regla «nunca en paralelo con inferencia activa» y distorsionando latencia y veredicto.
- **Corrección:** Devolver `None` en `try_acquire_worker_slot` mientras `bench_active` sea `true` y despertar `queue_notify.notify_waiters()` en `BenchGuard::drop`; en `WorkerAgent`, rechazar nuevas inferencias con `WireErrorCode::WorkerBusy` (`retryable: true`) mientras haya un benchmark activo.

#### `C3` — `persist_router_config_if_set` muta `Coordinator` en RAM antes de guardar en disco
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router-net/src/local_api/routes.rs:647-670`.
- **Causa raíz e impacto:** Ejecuta primero `state.coordinator.set_router_config(cfg.clone())` y después `save_router_config(path, cfg)`. Ante un esquema futuro (`CoreError::NewerSchema` / `D18`) o un fallo de escritura en disco, la API devuelve `500`, pero la configuración rechazada ya quedó aplicada en memoria.
- **Corrección:** Validar `cfg.validate()` primero, persistir con `save_router_config` *antes* de mutar `Coordinator` (mapeando `CoreError::NewerSchema` a `409 Conflict` claro), y actualizar memoria únicamente si la escritura atómica tuvo éxito.

---

### Required

#### `R1` — Rama de saturación `503` en `LocalApiServer::serve` sin límite secundario
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router-net/src/local_api/mod.rs:331-352`.
- **Causa raíz e impacto:** Al agotarse los 32 permisos de `conn_semaphore`, cada conexión entrante adicional hace `tokio::spawn` de un servidor `hyper::http1` durante `2 s` sin cota secundaria, permitiendo agotamiento de tareas/FDs desde un proceso local agresivo.
- **Corrección:** Proteger la rama `503` con un segundo semáforo acotado (p. ej. 16 slots); si también está lleno, cerrar `tcp` inmediatamente (`drop(tcp)`).

#### `R2` — Cerrar `AddPcDialog` durante confirmación SAS deja colgada la sesión pendiente
- **Fase:** Etapa 6A
- **Ubicación:** `ui/src/components/AddPcDialog.tsx:41-46`.
- **Causa raíz e impacto:** Al cerrar el modal (`×`, `Escape` o fondo) mientras `sasPending !== null`, `handleClose` solo limpia el estado de React sin llamar a `api.confirmPairing(sasPending.pairingSessionId, false)`, dejando el Worker remoto colgado hasta 90 s sin quemar inmediatamente la ventana manual (`R7` de Auditoría 1).
- **Corrección:** Enviar `api.confirmPairing(id, false)` (best-effort) al cerrar o desmontar cuando exista `sasPending`.

#### `R3` — `speedia-router peers revoke` falla si queda un `local.token` obsoleto o corrupto
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router/src/cli/peers.rs:58-75`, `crates/speedia-router-net/src/local_api/client.rs:64-169`.
- **Causa raíz e impacto:** Si un crash dejó un `local.token` corrupto o si otro proceso responde `401`/`403` en ese puerto, `try_revoke_peer_via_local_api` devuelve `Err(...)` y `run_peers_revoke` aborta sin actualizar `paired_peers.json`.
- **Corrección:** Solo abortar ante error de dominio válido del demonio; ante `local.token` corrupto/obsoleto, `401`/`403`, timeout o fallo de transporte, emitir advertencia y completar la revocación en disco con `PeerStore::revoke_peer`.

#### `R4` — Desconexión entre `mdns_enabled` / `preferred_lan_interface` en Modo Avanzado y `serve` vivo
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router/src/cli/serve.rs:395-410`, `crates/speedia-router-net/src/local_api/routes.rs:1032`, `ui/src/components/advanced/LoadAndNetworkPanel.tsx`.
- **Causa raíz e impacto:** `serve.rs` fija `enable_mdns_discovery: cfg.mdns_enabled` una sola vez al arrancar; activar mDNS luego desde UI no surte efecto. Además, desactivar `mdns_enabled` o cambiar `preferred_lan_interface` no detiene/recrea `MdnsAnnouncer` ni informa al usuario que requiere reinicio.
- **Corrección:** Separar el bloqueo explícito `--no-mdns` (`force_disable_mdns`) de `cfg.mdns_enabled`, reconciliar `MdnsAnnouncer` en vivo o devolver `restart_required: true` con aviso bilingüe (`es`/`en`) en `LoadAndNetworkPanel`.

#### `R5` — Inestabilidad de `stage4_net_bench` en CI paralelo y copia de 128 KiB por chunk
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router-net/src/net_bench.rs:406-415`, `crates/speedia-router-net/tests/stage4_net_bench.rs:195-218`, `.github/workflows/ci.yml:87`.
- **Causa raíz e impacto:** En runners debug con CPU compartida, `stage4_net_bench` ya cayó a `685.9` y `746.25 Mbps` (< `800 Mbps`) durante `cargo test --workspace` paralelo. Además, `execute_bench_protocol` clona `128_000` bytes por chunk en cada iteración.
- **Corrección:** Evitar la copia redundante por chunk (sin añadir dependencias nuevas a `speedia-router-protocol`) y serializar los tests de caudal en `stage4_net_bench.rs` mediante un `tokio::sync::Mutex` de proceso manteniendo intacto el umbral real de `800 Mbps`.

#### `R6` — Escape JSON incompleto en receta `generic` (`curl`) y `\r`/`\n` en `open_webui` / `continue`
- **Fase:** Etapa 6A
- **Ubicación:** `ui/src/lib/recipes.ts:78-135`.
- **Causa raíz e impacto:** `escapedModel` solo escapa comilla simple de shell y se interpola dentro de un literal JSON (`"model":"${escapedModel}"`); un modelo/alias con `"` o `\` genera JSON inválido. En `open_webui` y `continue` no se eliminan saltos `\r`/`\n`.
- **Corrección:** Serializar el cuerpo JSON de `curl` con `JSON.stringify(...)` antes de escapar comillas simples de shell, y eliminar `\r`/`\n` en los valores de `open_webui` y `continue`.

#### `R7` — `build.rs` no valida si `ui/dist` es symlink y permite builds `release` con UI vacía
- **Fase:** Etapa 6A
- **Ubicación:** `crates/speedia-router/build.rs:100-124`.
- **Causa raíz e impacto:** `collect_assets` omite symlinks internos pero no comprueba `symlink_metadata(&dist_dir)`. En `PROFILE=release`, si falta `ui/dist/index.html`, genera `EMBEDDED_UI_ASSETS = &[]` solo con `cargo:warning`.
- **Corrección:** Verificar que `dist_dir` no es symlink antes de recorrerlo y abortar en `PROFILE == "release"` cuando falte `ui/dist/index.html` salvo opt-in explícito `SPEEDIA_ALLOW_EMPTY_UI=1`.

---

### Optional / Estructurales

- **`O1` (Etapa 6B) — Archivos grandes antes de Etapas 7–9:** `coordinator.rs` (**2,393** líneas), `local_api/routes.rs` (**1,531** líneas) y `AgentsAndRecipesPanel.tsx` (**740** líneas). Descomponer en submódulos cohesivos sin cambios de comportamiento.
- **`O2` (Etapa 6A) — Conflicto explícito `--no-ui --open-panel`:** añadir `conflicts_with = "no_ui"` a `--open-panel` en `crates/speedia-router/src/cli/mod.rs` / `serve.rs`.
- **`O3` (Etapa 6A) — Errores visibles en diálogos de borrado/revocación:** añadir `try/catch` + `Alert` en `onRevokeAgent`/`onDeleteAgent` (`AgentsAndRecipesPanel.tsx:669-733`) y `handleConfirmDelete` (`AliasesPanel.tsx:148-159`).
- **`O4` (Etapa 6A) — Etiqueta específica de `skipped_busy`:** mostrar etiqueta bilingüe específica en `ui/src/components/NodesSection.tsx:114-121` cuando `node.last_bench.reason === 'skipped_busy'`.

---

## 4. Fortalezas verificadas (Etapas 4–6)

- **Disciplina de dependencias:** 0 crates Rust nuevos (149 totales, 0 `aws-lc`), `npm audit` en 0 vulnerabilidades.
- **Seguridad del Panel Web local:** mitigación D41 (`Host`, `Origin`, rechazo `cross-site` y `same-site`), cookie `HttpOnly; SameSite=Strict`, CSRF en tiempo constante, `?t=` de un solo uso en RAM, `local.token` bloqueado para cabeceras de navegador, lockout 5/60 s, rotación en caliente que corta SSE abiertos, CSP sin `'unsafe-inline'` y separación `observation` vs `administration`.
- **Privacidad `TRACE`:** 5 suites dedicadas (`stage1`–`stage5`) verificando cero fugas de prompts, respuestas, tokens, cookies ni claves `spdr-*`.
- **UI, diseño y accesibilidad:** cumplimiento real de `SPEEDIA_DESIGN_SYSTEM.md`, 0 estilos/scripts inline, 0 CDNs externos, paridad 100 % `es`/`en` y **0 violaciones WCAG 2.1 AA en `axe-core`** en claro/oscuro.
