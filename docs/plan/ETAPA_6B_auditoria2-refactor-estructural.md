# SpeedIA Router — Etapa 6B: Remediación Auditoría 2 (Refactor estructural)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/design/SPEEDIA_DESIGN_SYSTEM.md`, `docs/plan/PROGRESO.md` y `docs/audit/AUDITORIA_2_etapas_4_6.md`. Asegúrate de que la Etapa 6A ya esté completada. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** ejecutar un **refactor estructural puro (cero cambios de comportamiento)** para descomponer los tres archivos más grandes crecidos en Etapas 4–6 (`O1`) antes de iniciar la integración con Tauri 2 (`Etapa 7`).

---

## Tareas

- [ ] **`O1` — Descomposición de `crates/speedia-router-net/src/coordinator.rs` (~2,400 líneas):**
  - Convertir `coordinator.rs` en un módulo de directorio `crates/speedia-router-net/src/coordinator/`:
    - `coordinator/mod.rs` (struct `Coordinator`, constructores, `status_snapshot`, `metrics_snapshot`, `set_router_config`, re-exports públicos idénticos).
    - `coordinator/session.rs` (`RemoteWorkerLink`, `register_remote_session`, `connect_remote_worker`, `revoke_peer`, `spawn_peer_connector`, `register_local_worker`, `set_node_paused`).
    - `coordinator/dispatch.rs` (`execute_chat`, `execute_embeddings`, `execute_plan`, `acquire_any_candidate`, `DispatchHandle`, streaming SSE + métricas).
    - `coordinator/bench.rs` (`bench_remote_worker`, `run_hourly_bench_cycle`, `spawn_hourly_net_bench`, `remote_worker_ids`).
  - *Invariante:* preservar el 100 % de la API pública re-exportada desde `crates/speedia-router-net/src/lib.rs` (cero cambios en consumidores) y mantener `#![deny(clippy::unwrap_used)]`.
- [ ] **`O1` — Descomposición de `crates/speedia-router-net/src/local_api/routes.rs` (~1,530 líneas):**
  - Extraer submódulos cohesivos bajo `crates/speedia-router-net/src/local_api/`:
    - `routes.rs` (dispatcher principal, helpers HTTP/JSON/seguridad, rutas config/preset/agents/bench/nodes).
    - `pairing_routes.rs` (`PendingPairingSession`, `handle_pairing_start`, `handle_pairing_join`, `handle_pairing_confirm`).
    - `sse.rs` (`ActiveSseBody`, `handle_events_sse`, `format_sse_frame`).
    - `views.rs` (`SanitizedAgentSummary`, `NodeCardView`, `build_nodes_payload`, `build_status_payload`).
- [ ] **`O1` — Descomposición de `ui/src/components/advanced/AgentsAndRecipesPanel.tsx` (~740 líneas):**
  - Extraer los diálogos modales a componentes propios bajo `ui/src/components/advanced/` (p. ej. `AgentFormDialog.tsx` y `AgentRecipesDialog.tsx`, manteniendo confirmaciones limpias), dejando `AgentsAndRecipesPanel.tsx` claro y `< 400` líneas.
- [ ] **Alcance acotado:** no alterar lógica, umbrales, textos i18n ni aserciones de tests; no refactorizar otros archivos no listados aquí.

---

## Criterios de aceptación (verificables en CI)

1. **Cero cambios de comportamiento:** toda la suite Rust y UI (incluidos los tests de regresión de Etapa 6A) pasa sin modificar sus aserciones.
2. API pública de `speedia-router-net` preservada íntegramente (cero cambios en firmas externas ni rupturas en tests/CLI).
3. Cada nuevo submódulo de `coordinator/`, `local_api/` y `ui/src/components/advanced/` tiene responsabilidad única y tamaño manejable.
4. `ui`: `npm run typecheck`, `npm run build`, `npm run test` (**0 violaciones `axe-core` WCAG 2.1 AA** y cero inline/CDN) y `npm audit --audit-level=moderate` en verde.
5. Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde (`0` deps nuevas, `0` `aws-lc`).

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales (compila `ui/dist` antes de Cargo para el embebido).
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y marca `O1` como `Completada (Etapa 6B)` en `docs/audit/AUDITORIA_2_etapas_4_6.md`.
3. Haz commit con Conventional Commits (si el usuario no indicó lo contrario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. El repositorio quedará listo para iniciar la Etapa 7.
