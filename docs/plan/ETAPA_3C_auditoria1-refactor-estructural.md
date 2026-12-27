# SpeedIA Router — Etapa 3C: Remediación Auditoría 1 (Refactor estructural)

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/plan/PROGRESO.md` y `docs/audit/AUDITORIA_1_etapas_0_3.md`. Asegúrate de que las Etapas 3A y 3B ya estén completadas. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** ejecutar un **refactor estructural puro (cero cambios de comportamiento)** para descomponer los dos archivos más grandes antes de iniciar las Etapas 4 y 5 (`O1`), y limpiar las advertencias menores de licencias no usadas en `deny.toml` (`O4`).

---

## Tareas

- [ ] **`O1` — Descomposición de `crates/speedia-router/src/main.rs` (> 2,000 líneas):**
  - Extraer submódulos cohesivos bajo `crates/speedia-router/src/cli/`:
    - `cli/mod.rs` (definiciones `clap` `Cli`/`Commands`, helpers compartidos: `resolve_paths`, `build_async_runtime`, `version_banner`).
    - `cli/info_status.rs` (`run_info`, `run_status`, `run_doctor_cmd`, `run_discover`).
    - `cli/pair.rs` (`run_pair_listen`, `run_pair_join`).
    - `cli/peers.rs` (`run_peers_list`, `run_peers_revoke`).
    - `cli/agents.rs` (`run_agents_*`).
    - `cli/serve.rs` (`run_worker`, `run_serve`).
  - Meta: dejar `main.rs` como punto de entrada fino (~80–150 líneas) y cada submódulo claramente por debajo de ~500 líneas.
- [ ] **`O1` — Descomposición de `crates/speedia-router-net/src/pairing.rs` (> 1,800 líneas):**
  - Convertir `pairing.rs` en un módulo de directorio `crates/speedia-router-net/src/pairing/`:
    - `pairing/mod.rs` (re-exports públicos idénticos, tipos y constantes).
    - `pairing/codes.rs` (códigos manuales, `CliPairingToken`, `ParsedPairingToken`, derivación SAS RFC 5705 y structs de wire).
    - `pairing/state.rs` (`PairingState`: bloqueos anti-fuerza-bruta, expiración, quema por rechazo SAS y consumo de un solo uso).
    - `pairing/server.rs` (`PairingServer` TLS y flujo concurrente de aceptación).
    - `pairing/client.rs` (`pair_join_manual`, `pair_join_cli_token`).
  - *Invariante:* preservar el 100 % de la API pública re-exportada desde `crates/speedia-router-net/src/lib.rs` (cero cambios en consumidores) y mantener `#![deny(clippy::unwrap_used)]` limpio.
- [ ] **`O4` — Limpieza menor en `deny.toml`:**
  - Comprobar la salida de `cargo deny check` y retirar únicamente las licencias listadas como `license-not-encountered` (`0BSD`, `Apache-2.0 WITH LLVM-exception`, `CC0-1.0`, `MIT-0`, `Zlib`) si siguen sin uso.
- [ ] **Alcance acotado:** no refactorizar `coordinator.rs`, `routing.rs`, `engines.rs`, `storage.rs` ni `mtls.rs` en esta etapa (se dividirán incrementalmente si alguna etapa futura los hace crecer de forma notable).

---

## Criterios de aceptación (verificables en CI)

1. **Cero cambios de comportamiento:** toda la suite existente (incluidos los tests de regresión de Etapas 3A y 3B) pasa sin modificar su lógica ni sus aserciones.
2. `crates/speedia-router/src/main.rs` y cada submódulo de `cli/` y `pairing/` tienen límites claros y un tamaño manejable.
3. API pública de `speedia-router-net` preservada íntegramente (sin rupturas en tests ni binario CLI).
4. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` (sin warnings `license-not-encountered` evitables) y `cargo audit` en verde (0 coincidencias de `aws-lc` en `Cargo.lock`).
5. `speedia-router --version`, `speedia-router info --json`, `speedia-router pair --help`, `speedia-router serve --help`, `speedia-router status --json` siguen funcionando idénticos.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md`, `CHANGELOG.md` y la tabla de estado en `docs/audit/AUDITORIA_1_etapas_0_3.md` (`O1`, `O4`).
3. Haz commit con Conventional Commits (si el usuario no indicó lo contrario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. El repositorio quedará listo para iniciar la Etapa 4.
