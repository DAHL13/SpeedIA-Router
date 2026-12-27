# SpeedIA Router — Enrutador privado de IA en LAN y orquestador multi-nodo

[Read in English (README.md)](README.md)

**SpeedIA Router** es un enrutador ligero de IA en red local (licencia MIT) que une 2–3+ PCs domésticas o de oficina con `llama.cpp` u `Ollama` detrás de una sola API local compatible con OpenAI en `127.0.0.1` — con cifrado mTLS TLS 1.3 obligatorio en la LAN, cero telemetría, cero tráfico hacia internet y medición honesta de red.

> **Estado:** Etapa 0 completada (base del repositorio, contratos versionados puros `speedia.router_*.v1`, validador compartido `speedia-hw-profile` v1, persistencia atómica endurecida con protección `D18`, verificación `rustls`/`ring`, CLI `info`/`--version` y puertas de seguridad/licencias en CI). Transporte mTLS, emparejamiento, Worker, enrutador y UI se construyen secuencialmente en las Etapas 1–8 — consulta [`docs/plan/PROGRESO.md`](docs/plan/PROGRESO.md).

---

## Principios fundamentales

- **Medir, no vender humo:**
  - **Fase 1 (MVP — Modo A: Enrutador Inteligente en LAN):** aprovecha la GPU de tu PC de escritorio desde tu portátil al 100 % de velocidad nativa, mantiene modelos distintos listos en varios equipos, atiende peticiones en paralelo sin colas en un solo nodo, ofrece *failover* automático y mide `RTT`, *jitter* y ancho de banda real sobre el túnel mTLS cifrado.
  - **Fase 2 (Experimental — Modo B, Etapa 10):** tuneliza `llama.cpp rpc-server` por mTLS para sumar memoria en un modelo que no cabe en una sola PC, condicionado a métricas reales de LAN y advertencias honestas de rendimiento.
- **Cero telemetría y solo red local privada:** Las APIs de clientes (`/v1/*`) y control local (`/api/*`) escuchan estrictamente en `127.0.0.1`. Los enlaces entre nodos exigen mTLS TLS 1.3 (`rustls` + `ring`, *certificate pinning* mutuo Ed25519) únicamente en rangos privados RFC 1918 / ULA / link-local. Jamás abre UPnP ni contacta servidores externos.
- **Desacoplado de SpeedIA Desktop:** Integración opcional de solo lectura con metadatos locales de `SpeedIA-Desktop` (`engine.json` y `speedia-hw-profile` v1); `llama-server` y `ollama serve` permanecen estrictamente en `127.0.0.1`.

---

## Arquitectura del workspace

| Crate | Responsabilidad |
| --- | --- |
| `crates/speedia-router-protocol` | 100 % puro (sin red ni disco): `NETWORK_VERSION`, contratos JSON versionados (`speedia.router_*.v1`), validador estricto `speedia-hw-profile` v1 y mensajes *wire* tipados. |
| `crates/speedia-router-core` | Resolución de rutas (`ProjectDirs` + `portable.flag`, sin fallback a `%TEMP%`), lector de solo lectura de `SpeedIA-Desktop`, escritura atómica, permisos solo-propietario (`0o700`/`0o600` Unix, DACL NTFS Windows), cuarentena `.corrupt.*.bak` y protección de esquema futuro (`D18`). |
| `crates/speedia-router-net` | Capa de transporte LAN privada construida sobre `rustls` con el proveedor criptográfico `ring` (solo TLS 1.3, nunca `aws-lc-rs`). |
| `crates/speedia-router` | Binario unificado CLI y demonio `speedia-router`. |

---

## Activos de marca y sistema de diseño

- **Sistema de diseño:** [`docs/design/SPEEDIA_DESIGN_SYSTEM.md`](docs/design/SPEEDIA_DESIGN_SYSTEM.md) (paleta **Petróleo & Cian** sobre superficies Zinc, arquitectura **coss ui** `Frame`/`FramePanel`, modo claro/oscuro nativo, CSP estricta, WCAG 2.1 AA, bilingüe `es`/`en`).
- **SVGs oficiales de marca (variante `Orbital-S` router):** [`assets/brand/router/`](assets/brand/router/) (11 activos SVG oficiales en claro, oscuro y monocromo).

---

## Compilar, probar y verificar desde el código fuente

### Requisitos previos

- **Rust** (`stable`, edición 2024, con `rustfmt` y `clippy`).
- **Windows:** Microsoft C++ Build Tools (no requiere `cmake` ni `nasm` — `rustls` usa `ring`).
- **Auditoría (opcional localmente, obligatoria en CI):** `cargo-audit` y `cargo-deny`.

### Comandos

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo audit
cargo deny check

# Ejecutar la CLI
cargo run -p speedia-router -- --version
cargo run -p speedia-router -- info
cargo run -p speedia-router -- info --json
```

---

## Documentación y políticas

- [Contexto del proyecto y plan de arquitectura](docs/plan/00_CONTEXTO_ROUTER.md)
- [Registro de progreso por etapas](docs/plan/PROGRESO.md)
- [Sistema de diseño](docs/design/SPEEDIA_DESIGN_SYSTEM.md)
- [Política de seguridad y modelo de amenazas LAN](SECURITY.md)
- [Guía para contribuir (en inglés)](CONTRIBUTING.md)
- [Historial de cambios (CHANGELOG)](CHANGELOG.md)
- [Licencia (MIT)](LICENSE)
- Repositorio: <https://github.com/DAHL13/SpeedIA-Router>
