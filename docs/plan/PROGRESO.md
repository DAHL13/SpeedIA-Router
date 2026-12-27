# SpeedIA Router — Progreso

Este archivo es la memoria del proyecto entre conversaciones. Léelo al empezar tu etapa y actualízalo al terminar.

## Estado de las etapas

| Etapa | Fase | Estado |
| --- | --- | --- |
| 0 — Base del repositorio y contratos | MVP | Completada |
| 1 — Seguridad LAN, mTLS y emparejamiento dual | MVP | Completada |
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

**Etapa 1 — Seguridad LAN, mTLS y emparejamiento dual** (2026-12-26).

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
cargo run -q -p speedia-router -- pair --help
cargo run -q -p speedia-router -- peers --help
cargo audit
cargo deny check
```

## Verificaciones reales

### Etapa 1 (Windows x64 MSVC, 2026-12-26)

- **Versiones nuevas resueltas en `Cargo.lock` (total 129 dependencias):** `base64 0.23.1` (`default-features = false, features = ["std"]`), `getrandom 0.2.17`, `rcgen 0.14.12` (`default-features = false, features = ["crypto", "pem", "ring", "zeroize"]`), `ring 0.17.14`, `rustls 0.23.49`, `rustls-pki-types 1.16.0` (`features = ["std"]`), `subtle 2.6.1`, `time 0.3.55`, `tokio 1.55.0`, `tokio-rustls 0.26.6` (`default-features = false, features = ["ring"]`), `zeroize 1.9.2`. Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgos reales de API / toolchain:**
  - `tokio-rustls 0.26.6` habilita por defecto `default = [logging, tls12, aws_lc_rs]`; se desactivó con `default-features = false, features = ["ring"]` para cumplir estrictamente TLS 1.3 y Regla 8 sin `aws-lc-rs`.
  - `rcgen 0.14.12` usa `ring` por defecto y ofrece feature `zeroize`; la generación de claves Ed25519 funciona con `KeyPair::generate_for(&rcgen::PKCS_ED25519)` sin `cmake`/`nasm`.
  - `rustls 0.23.49` expone `CertifiedKey::from_der` + `keys_match()` y `rustls_pki_types::pem::PemObject::from_pem_slice`, permitiendo validar al arrancar que `node_identity.key` coincide con el certificado PEM y es Ed25519 sin crates PEM extra.
  - En `rustls 0.23.49`, `ServerConfig` emite 2 tickets TLS 1.3 por defecto; se fijó `send_tls13_tickets = 0`, `session_storage = Arc::new(NoServerSessionStorage {})` y `ClientConfig::resumption = Resumption::disabled()` para impedir que un nodo revocado reanude sesión por PSK saltándose `verify_client_cert`.
  - Para los tests herméticos anti-fuga de logs (`Criterion 7`), colocar `log_privacy.rs` en su propio binario de test de integración permite instalar un `tracing_subscriber` global en nivel `TRACE` que captura eventos de todos los hilos/tareas de Tokio sin perder trazas de tareas `tokio::spawn`.
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`EXIT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`EXIT=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`EXIT=0`).
  - `cargo test --workspace`: **55 pruebas en verde** (18 en `speedia-router-protocol`, 12 en `speedia-router-core`, 9 unitarias + 8 integración de seguridad en `stage1_security.rs` + 1 privacidad de logs `TRACE` en `log_privacy.rs` en `speedia-router-net`, 2 unitarias + 5 integración CLI en `speedia-router`).
  - `cargo audit`: 0 vulnerabilidades sobre 129 dependencias (1691 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`EXIT=0`).
  - `speedia-router pair --help` y `speedia-router peers --help`: verificados en verde.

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
- **Derivación de `node_id` y formato SAS (Etapa 1):** `node_id` usa los primeros 16 caracteres hexadecimales en minúscula del SHA-256 DER del certificado (64 bits, compacto para CLI y conforme a `is_valid_node_id`); el código SAS de Flujo A exporta 4 bytes vía RFC 5705 (`speedia-router-pair-sas-v1` + huellas SHA-256 ordenadas lexicográficamente) formateados como `XXXX-XXXX` hexadecimal en mayúsculas (32 bits de verificación visual).
- **Reanudación TLS 1.3 deshabilitada (Etapa 1):** `send_tls13_tickets = 0`, `NoServerSessionStorage` y `Resumption::disabled()` garantizan handshake mutuo Ed25519 completo en cada reconexión para que `revoke_peer` jamás pueda evadirse con tickets previos.
- **Confirmación SAS concurrente en Flujo A (Etapa 1):** el servidor de emparejamiento ejecuta la confirmación local y la lectura de confirmación del cliente con `tokio::join!` para que ambas pantallas muestren el SAS al mismo tiempo sin bloqueos mutuos, sin transmitir nunca el SAS por la red.
- **Bandera `allow_loopback_for_tests` aislada de producción (Etapa 1):** solo existe en la API Rust (`LanPolicy::with_loopback_for_tests()`); el binario CLI `speedia-router` usa siempre `LanPolicy::strict_private_lan()` y rechaza WAN y loopback en producción. Se añadió `--data-dir <DIR>` global para pruebas CLI aisladas y escenarios multi-instancia.
- **Detección local de IP LAN sin internet en `pair listen` (Etapa 1):** cuando se enlaza en `0.0.0.0` sin `--advertise`, `detect_private_lan_ip()` consulta únicamente rutas UDP locales RFC 1918 (`10.255.255.254:1`, `192.168.0.1:1`, `172.16.0.1:1`, cero paquetes enviados, cero IPs públicas) y exige `--advertise` explícito si no hay IP privada.

## Pendientes / Deuda técnica detectada

- Añadir la entrada `package-ecosystem: "npm"` (`directory: "/ui"`) en `.github/dependabot.yml` y el job `ui` en `.github/workflows/ci.yml` al iniciar la Etapa 5.
- En Etapa 2, reemplazar la heurística de detección de IP LAN de `pair listen` por la enumeración real de interfaces físicas filtrando adaptadores virtuales (WSL, Hyper-V, Docker, loopback) y ofrecer descubrimiento mDNS.
- En Etapas 3 y 5, conectar `speedia-router peers revoke <node_id>` con la API de control local del demonio en ejecución (cuando haya una instancia activa) para propagar la desconexión en vivo al proceso demonio además de actualizar `paired_peers.json`.
- Cuando se autorice `git push`, verificar la ejecución remota de `.github/workflows/ci.yml` en GitHub Actions (`windows-latest`, `ubuntu-latest`, `macos-latest`).
