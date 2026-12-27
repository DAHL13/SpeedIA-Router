# SpeedIA Router — Etapa 4: Medidor honesto de red LAN y métricas en vivo

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` (Secciones 6.3 y 8) y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** implementar el principio **«medir, no suponer»** aplicado a la red LAN: latido pasivo ligero, prueba sintética activa bajo demanda sobre el túnel mTLS real, veredicto semáforo honesto (Verde/Amarillo/Rojo + elegibilidad para Fase 2), interruptor opcional de medición horaria en Modo Avanzado (saltando inferencia activa) y métricas en vivo (`RTT`, `TTFT`, `tok/s`, colas) con cero datos sensibles.

---

## Tareas

- [ ] **Latido pasivo ligero (*heartbeat*) sobre mTLS (cierra `O2` de Auditoría 1):**
  - Intercambio periódico diminuto (`WireMessage::Ping` → `Pong`, cuyo manejo de `Pong` ya existe en `Coordinator`) dentro de la conexión mTLS existente para detectar nodos caídos rápidamente y actualizar `rtt_passive_ms` (promedio móvil acotado) y el `rtt_ms` en vivo de Workers remotos sin generar carga perceptible en Wi-Fi.
  - Cuando un Worker deja de responder latidos tras el umbral configurado, pasa a estado `offline` y el enrutador de Etapa 3 deja de considerarlo candidato hasta que reconecte.
- [ ] **Prueba sintética activa bajo demanda (`bench-net`) sobre el enlace mTLS real:**
  - Protocolo dedicado sobre mTLS que mide durante ~3–5 s por nodo (nunca en paralelo con inferencia activa sobre ese mismo nodo):
    - `rtt_p50_ms` y `rtt_p95_ms` (sondas cortas repetidas).
    - `jitter_ms` (dispersión de latencia).
    - `bandwidth_mbps` (transferencia sostenida acotada en bytes aleatorios incompresibles sobre el túnel mTLS cifrado, midiendo el rendimiento real con cifrado).
  - **Clasificador puro de veredicto (`speedia-router-core`):**
    - `Green` (óptimo para Modo A + `phase2_eligible = true`): `bandwidth_mbps >= 800.0`, `rtt_p95_ms < 2.5`, `jitter_ms < 1.0`, `loss == 0`.
    - `Yellow` (excelente para Modo A; no recomendado para partir modelo en Fase 2): red doméstica estable que no alcanza umbral de cable rápido.
    - `Red` (red inestable/congestionada): `jitter_ms >= 15.0` o `rtt_p95_ms >= 50.0` o fallos/pérdidas durante la prueba.
  - Cada resultado incluye código de motivo traducible (`es`/`en`) para explicar al usuario **por qué** obtuvo ese veredicto y qué acción tomar.
- [ ] **Medición horaria opcional (Modo Avanzado, apagada por defecto):**
  - Planificador ligero que solo se activa si `hourly_net_bench == true` en `router_config.json`.
  - **Regla anti-interferencia:** antes de probar un nodo, verifica si hay inferencia activa (`in_flight > 0`) en ese nodo; si está ocupado, **salta** o pospone el ciclo sin molestar la generación en curso.
  - Persistencia atómica en `net_bench_history.json` (`speedia.router_net_bench.v1`), acotada a máx. 168 muestras por nodo y protegida por `D18`.
- [ ] **Registro de métricas en vivo de inferencia (en RAM, sin texto de prompts):**
  - Por nodo: `rtt_ms`, `ttft_ms` (media móvil), `tokens_per_sec` real medido, `in_flight`, `queued`, `requests_ok`, `requests_err`, último estado `Waiting`.
  - Por agente/clave: `requests_total`, `requests_err`, `last_seen_unix_ms` y actividad reciente acotada (solo timestamp, agente, nodo elegido, modelo, `ttft_ms`, `tok/s`, estado — **jamás** texto del prompt ni de la respuesta).
  - Alimentar estas métricas reales al preset `Máxima velocidad` de Etapa 3 y a la detección de saturación.
- [ ] **Modularidad (guardrail post-Etapa 3C):**
  - `crates/speedia-router-net/src/coordinator.rs` ya ronda las 1,898 líneas y el binario `speedia-router` quedó modularizado en `crates/speedia-router/src/cli/`.
  - Implementa la lógica de Etapa 4 en módulos dedicados (p. ej. `crates/speedia-router-core/src/net_bench.rs` y `metrics.rs`; `crates/speedia-router-net/src/net_bench.rs` y `heartbeat.rs` o submódulo de `coordinator/`; `crates/speedia-router/src/cli/bench.rs` y extensión de `cli/info_status.rs`), dejando solo el cableado mínimo en `coordinator.rs` y `main.rs`.
- [ ] **Comandos CLI:**
  - `speedia-router bench-net [--node <node_id>] [--json]`
  - `speedia-router status --metrics [--json]`

---

## Criterios de aceptación (verificables en CI)

1. **Clasificador de veredicto (tests unitarios):** los umbrales `Green` / `Yellow` / `Red` y `phase2_eligible` se evalúan determinísticamente con casos borde exactos.
2. **Prueba hermética con proxy inyector de fallos:**
   - Enlace limpio de baja latencia y alto caudal → veredicto `Green` (`phase2_eligible = true`).
   - Enlace con *jitter* inyectado (`>= 20 ms`) o latencia alta (`>= 60 ms`) → veredicto `Red`.
   - Enlace con latencia moderada y ancho de banda limitado (ej. simulando Wi-Fi ~150 Mbps) → veredicto `Yellow` (`phase2_eligible = false`).
3. **Regla anti-interferencia horaria:** con `hourly_net_bench = true` y una petición streaming en curso en el Worker, el ciclo horario **se salta** y registra `skipped_busy` sin introducir tráfico de benchmark durante el stream.
4. **Historial acotado y `D18`:** `net_bench_history.json` trunca al tope de 168 entradas por nodo, persiste atómicamente y respeta esquemas futuros.
5. **Auditoría de privacidad:** las salidas de `status --metrics --json`, `net_bench_history.json` y logs jamás contienen texto de prompts, respuestas ni secretos.
6. `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y marca `O2` como `Completada (Etapa 4)` en `docs/audit/AUDITORIA_1_etapas_0_3.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 5.
