# SpeedIA Router — Progreso

Este archivo es la memoria del proyecto entre conversaciones. Léelo al empezar tu etapa y actualízalo al terminar.

## Estado de las etapas

| Etapa | Fase | Estado |
| --- | --- | --- |
| 0 — Base del repositorio y contratos | MVP | Completada |
| 1 — Seguridad LAN, mTLS y emparejamiento dual | MVP | Pendiente |
| 2 — Worker (`llama.cpp` + `Ollama`) y mDNS | MVP | Pendiente |
| 3 — Coordinador, enrutamiento y API OpenAI + simulador CI | MVP | Pendiente |
| 4 — Medidor honesto de red LAN y métricas | MVP | Pendiente |
| 5 — API local endurecida (`hyper`) y UI Vista Simple | MVP | Pendiente |
| 6 — UI Modo Avanzado, i18n, WCAG AA y embebido | MVP | Pendiente |
| 7 — App ligera Tauri 2 + bandeja y CLI `--no-ui` | MVP | Pendiente |
| 8 — Auditoría integral, empaquetado y MVP `v0.1.0` | MVP | Pendiente |
| 9 — TOTP opcional y puerta segura `SpeedIA Mobile` | Post-MVP (Fase 1.1) | Pendiente |
| 10 — Modo B experimental (`rpc-server` tunelizado por mTLS) | Fase 2 experimental | Pendiente |

Estados posibles: `Pendiente` · `En curso` · `Completada`.

## Repositorio oficial

- **URL / Remoto `origin`:** `https://github.com/DAHL13/SpeedIA-Router.git` (`https://github.com/DAHL13/SpeedIA-Router`)

## Última etapa completada

**Etapa 0 — Base del repositorio y contratos** (2026-12-26).

## Activos y documentos iniciales ya preparados

- `docs/plan/00_CONTEXTO_ROUTER.md` — Fuente de verdad de arquitectura, seguridad LAN y decisiones cerradas (`R1`–`R12`).
- `docs/plan/ETAPA_0_base.md` … `docs/plan/ETAPA_10_fase2-sharding-rpc.md` — Plan paso a paso con criterios verificables en CI.
- `docs/plan/PROMPTS.md` — Prompts de arranque por etapa.
- `docs/design/SPEEDIA_DESIGN_SYSTEM.md` — Sistema de diseño oficial del ecosistema SpeedIA.
- `assets/brand/router/*.svg` — 11 archivos SVG oficiales de la variante `Orbital-S router`.

## Cómo compilar, ejecutar y probar

Comandos verificados en Windows x64 (MSVC, PowerShell 5.1) en Etapa 0:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo test --workspace
cargo run -q -p speedia-router -- --version
cargo run -q -p speedia-router -- info
cargo run -q -p speedia-router -- info --json
cargo audit
cargo deny check
```

## Verificaciones reales

### Etapa 0 (Windows x64 MSVC, 2026-12-26)

- **Toolchain host:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1`, `clippy 0.1.100`, `rustfmt 1.11.0-stable`, `cargo-deny 0.22.3`, `cargo-audit 0.23.0`, `git 2.55.0.windows.5`.
- **Versiones resueltas en `Cargo.lock`:** `clap 4.6.10`, `directories 6.0.0`, `ring 0.17.14`, `rustls 0.23.49`, `serde 1.0.230`, `serde_json 1.0.157`, `thiserror 2.0.24`, `tracing 0.1.45`, `tracing-subscriber 0.3.24`, `windows 0.62.2`. Confirmado `0` coincidencias de `aws-lc` en `Cargo.lock`.
- **Hallazgos reales de API / toolchain:**
  - `rustls 0.23.49` marca `rustls::crypto::ring::default_provider()` como `#[deprecated(since = "0.23.48", note = "no support for post-quantum algorithms")]`. Se encapsuló con `#[allow(deprecated)]` únicamente en `speedia_router_net::ring_crypto_provider()` para cumplir la Regla 8 (build Windows MSVC sin `cmake`/`nasm` y sin `aws-lc-rs`, además prohibido en `deny.toml`).
  - `rustls` con `default-features = false, features = ["ring", "std"]` compila exclusivamente con TLS 1.3 (`TLS12` ni siquiera entra en compilación); además `tls13_only_versions()` usa un `static` propio `[&rustls::version::TLS13]` para blindar TLS 1.3 incluso ante unificación de features de crates transitivos.
  - Rust `1.100.1` habilita el aviso `cargo::unused_dependencies` por defecto, por lo que `speedia-router-net` mantiene únicamente `rustls` y `thiserror` en Etapa 0 (añadirá `speedia-router-protocol` y `speedia-router-core` en Etapa 1 al usar sus tipos).
  - En `clap 4.6.10` sin feature `string`, `Command::version(...)` requiere `&'static str`; se resolvió con `OnceLock<String>` sobre `formatted_version()` evitando fugas o features innecesarios.
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`EXIT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`EXIT=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`EXIT=0`).
  - `cargo test --workspace`: **31 pruebas en verde** (18 en `speedia-router-protocol`, 9 en `speedia-router-core`, 1 en `speedia-router-net`, 1 unitaria + 2 integración CLI en `speedia-router`).
  - `cargo run -q -p speedia-router -- --version`: `speedia-router 0.1.0 (network protocol 0.1.0)`.
  - `cargo audit`: 0 vulnerabilidades sobre 94 dependencias (1691 advisories cargados).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`EXIT=0`).
  - `.github/workflows/ci.yml` y `.github/dependabot.yml` validados con PyYAML (`YAML_OK`); 11 SVGs en `assets/brand/router/` y `docs/design/SPEEDIA_DESIGN_SYSTEM.md` intactos.

## Decisiones tomadas durante la implementación

- **Puertos por defecto iniciales:** `4667` (API OpenAI `127.0.0.1`), `4668` (LAN mTLS), `4669` (Panel Web / API local `127.0.0.1`) · elegidos distintos y libres por encima de 1024 para evitar colisiones con `llama-server` (`8080`) y `ollama` (`11434`) · Etapa 0.
- **Separación de clave privada en `speedia.router_identity.v1`:** `node_identity.json` guarda el certificado PEM, huella SHA-256 y nombre de archivo simple `private_key_file` (sin separadores ni `..`), manteniendo el material privado en archivo separado solo-propietario (`node_identity.key`) · evita fugas accidentales al depurar o leer metadatos · Etapa 0.
- **Bloqueo explícito de `aws-lc-*` en `deny.toml`:** `aws-lc-rs`, `aws-lc-sys` y `aws-lc-fips-sys` añadidos a `[bans].deny` · refuerza mecánicamente la Regla 8 en CI · Etapa 0.
- **Dependabot sin entrada `npm` en Etapa 0:** `.github/dependabot.yml` monitoriza `github-actions` y `cargo`; la entrada `/ui` (`npm`) se añadirá en Etapa 5 al crear el directorio `ui/` · evita errores de Dependabot sobre un directorio aún inexistente · Etapa 0.

## Pendientes / Deuda técnica detectada

- Añadir la entrada `package-ecosystem: "npm"` (`directory: "/ui"`) en `.github/dependabot.yml` y el job `ui` en `.github/workflows/ci.yml` al iniciar la Etapa 5.
- En Etapa 1, añadir `speedia-router-protocol` y `speedia-router-core` a `crates/speedia-router-net/Cargo.toml` al implementar mTLS, identidades Ed25519 y `paired_peers.json`.
- Cuando se autorice `git push`, verificar la primera ejecución remota de `.github/workflows/ci.yml` en GitHub Actions (`windows-latest`, `ubuntu-latest`, `macos-latest`).
