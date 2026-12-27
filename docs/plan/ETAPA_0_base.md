# SpeedIA Router — Etapa 0: Base del repositorio y contratos puros

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` (reglas, decisiones y arquitectura) y `docs/plan/PROGRESO.md` (estado actual). Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** crear el esqueleto compilable del workspace Rust (`MIT`), definir todos los contratos JSON versionados puros (incluido el contrato compartido `speedia-hw-profile` v1), fijar las puertas de seguridad/licencias y dejar el CI en verde en Windows y Linux.

---

## Tareas

- [ ] **Inicializar Git y workspace Rust (`Cargo.toml`):**
  - Inicializar el repositorio Git si aún no existe y configurar el remoto `origin` apuntando a **`https://github.com/DAHL13/SpeedIA-Router.git`** (sin hacer `git push` sin autorización del usuario).
  - `edition = "2024"`, `resolver = "3"`, `license = "MIT"`, `authors = ["DAHL13"]`, `repository = "https://github.com/DAHL13/SpeedIA-Router"`.
  - Crear los crates del núcleo:
    - `crates/speedia-router-protocol` (100 % puro, sin red ni sistema de archivos)
    - `crates/speedia-router-core` (lógica pura + persistencia atómica segura)
    - `crates/speedia-router-net` (esqueleto base de transporte, sin lógica de red aún)
    - `crates/speedia-router` (binario CLI `speedia-router` con subcomandos iniciales `info` / `--version` que muestren tanto la versión de la app como `NETWORK_VERSION`)
  - Configurar `#![deny(clippy::unwrap_used)]` en las bibliotecas y binarios de producción (permitido solo bajo `#[cfg(test)]`).
- [ ] **Definir `speedia-router-protocol`:**
  - Constante `NETWORK_VERSION: &str = "0.1.0"` independiente de `CARGO_PKG_VERSION`.
  - Contratos JSON versionados con `#[serde(deny_unknown_fields)]`, límites de longitud/tamaño y validación explícita:
    - `speedia.router_config.v1` (rol `coordinator`/`worker`/`both`, presets `balanced`/`fastest`/`preferred_node`, `advanced_mode = false`, mDNS, `hourly_net_bench = false`, límites de concurrencia).
    - `speedia.router_identity.v1`, `speedia.router_peers.v1` (roles `worker`/`coordinator`/`observer`/`controller`), `speedia.router_agents.v1`, `speedia.router_net_bench.v1`.
  - Parser y validador estricto del contrato compartido **`speedia-hw-profile` v1** (`schemaVersion == 1`, tope **4096 bytes**, rechazo de claves desconocidas/PII y caracteres de control, paridad 1:1 con `SpeedIA-Web/src/schemas/hw-profile.ts`).
  - Mensajes de protocolo *wire* tipados (handshake de capacidades, `Waiting` status, cancelación, errores tipados).
- [ ] **Utilidades base seguras en `speedia-router-core`:**
  - Resolución de rutas con `directories::ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA-Router")` + modo `portable.flag` (`data/{config,cache,logs}`), sin fallback a `%TEMP%` (D6).
  - Helper de lectura opcional (solo lectura) del directorio de `SpeedIA-Desktop` (`ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA")`).
  - Escritura atómica (`write_atomic_unique` con `sync_all` + reintento transitorio en Windows), lectura acotada en bytes, permisos solo-propietario (`0o700`/`0o600` Unix y DACL NTFS Windows), cuarentena `.corrupt.*.bak` y protección de esquema más nuevo (**D18**).
- [ ] **Política de dependencias y licencias (`deny.toml`):**
  - Configurar `deny.toml` con el mismo allowlist compatible con `MIT` de `SpeedIA-Desktop` (bloqueando explícitamente `GPL`/`AGPL`, wildcards y registros desconocidos).
  - Verificar que `rustls` (si se declara ya en `[workspace.dependencies]`) use exclusivamente el proveedor **`ring`**, nunca `aws-lc-rs`.
- [ ] **CI en GitHub Actions (`.github/workflows/ci.yml`):**
  - `permissions: {}` en raíz, `persist-credentials: false`, acciones fijadas por SHA de 40 caracteres.
  - Jobs: `fmt`, `clippy` (incluyendo `-D clippy::unwrap_used` sobre `--lib --bins`), `tests` en `windows-latest` y `ubuntu-latest`, `check` en `macos-latest`, y `security-audit` (`cargo audit` + `cargo deny check`).
- [ ] **Archivos base del repositorio:**
  - `LICENSE` (MIT), `.gitignore`, `.gitattributes`, `README.md`, `README.es.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md` y `.github/dependabot.yml` (enlazando correctamente a `https://github.com/DAHL13/SpeedIA-Router` para issues, avisos de seguridad y releases).
  - Confirmar que `assets/brand/router/*.svg` y `docs/design/SPEEDIA_DESIGN_SYSTEM.md` permanecen intactos y referenciados desde el README.

---

## Criterios de aceptación (verificables en CI)

1. `cargo fmt --all -- --check` pasa sin diferencias.
2. `cargo clippy --workspace --all-targets -- -D warnings` y `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` pasan con 0 avisos.
3. `cargo test --workspace` pasa en verde incluyendo tests unitarios de:
   - Todos los contratos `speedia.router_*.v1` (campos válidos, desconocidos rechazados, límites de tamaño).
   - Paridad del validador `speedia-hw-profile` v1 (rechazo > 4096 B, rechazo de `hostname`/`username`, rechazo de `dedicated` sin `vramGb > 0`, caracteres de control).
   - Escritura atómica, cuarentena `.corrupt.*.bak` y protección de esquema futuro `D18`.
   - Resolución de rutas estándar vs. `portable.flag`.
4. `cargo run -p speedia-router -- --version` imprime versión de app y `NETWORK_VERSION`.
5. `cargo deny check` y `cargo audit` pasan con 0 vulnerabilidades y 0 licencias prohibidas.
6. CI pasa en verde (o validado sintácticamente + ejecutado localmente en todas sus puertas si no hay remoto todavía).

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 1.
