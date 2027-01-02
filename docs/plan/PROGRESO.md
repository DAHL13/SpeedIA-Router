# SpeedIA Router — Progreso

Este archivo es la memoria del proyecto entre conversaciones. Léelo al empezar tu etapa y actualízalo al terminar.

## Estado de las etapas

| Etapa | Fase | Estado |
| --- | --- | --- |
| 0 — Base del repositorio y contratos | MVP | Completada |
| 1 — Seguridad LAN, mTLS y emparejamiento dual | MVP | Completada |
| 2 — Worker (`llama.cpp` + `Ollama`) y mDNS | MVP | Completada |
| 3 — Coordinador, enrutamiento y API OpenAI + simulador CI | MVP | Completada |
| 3A — Auditoría 1 (1/3): Seguridad LAN, pairing, roles mTLS y Worker | MVP (Auditoría 1) | Completada |
| 3B — Auditoría 1 (2/3): Coordinador, framing mTLS, enrutador y políticas | MVP (Auditoría 1) | Completada |
| 3C — Auditoría 1 (3/3): Refactor estructural (`main.rs` y `pairing.rs`) | MVP (Auditoría 1) | Completada |
| 4 — Medidor honesto de red LAN y métricas | MVP | Completada |
| 5 — API local endurecida (`hyper`) y UI Vista Simple | MVP | Completada |
| 6 — UI Modo Avanzado, i18n, WCAG AA y embebido | MVP | Completada |
| 6A — Auditoría 2 (1/2): Correcciones API local, bench, CLI y UI | MVP (Auditoría 2) | Completada |
| 6B — Auditoría 2 (2/2): Refactor estructural (`coordinator`, `local_api/routes`, `AgentsAndRecipesPanel`) | MVP (Auditoría 2) | Completada |
| 7 — App ligera Tauri 2 + bandeja y CLI `--no-ui` | MVP | Completada |
| 7A — Auditoría 3: Correcciones Tauri, bandeja, supervisor y locks | MVP (Auditoría 3) | Completada |
| 8 — Auditoría integral, empaquetado y MVP `v0.1.0` | MVP | Completada |
| 9 — TOTP opcional y puerta segura `SpeedIA Mobile` | Post-MVP (Fase 1.1) | Pendiente |
| 10 — Modo B experimental (`rpc-server` tunelizado por mTLS) | Fase 2 experimental | Pendiente |

Estados posibles: `Pendiente` · `En curso` · `Completada`.

## Repositorio oficial

- **URL / Remoto `origin`:** `https://github.com/DAHL13/SpeedIA-Router.git` (`https://github.com/DAHL13/SpeedIA-Router`)

## Última etapa completada

**Etapa 8 — Auditoría integral, empaquetado multiplataforma y MVP `v0.1.0`** (2026-12-27).

## Activos y documentos iniciales ya preparados

- `docs/plan/00_CONTEXTO_ROUTER.md` — Fuente de verdad de arquitectura, seguridad LAN y decisiones cerradas (`R1`–`R12`).
- `docs/plan/ETAPA_0_base.md` … `docs/plan/ETAPA_10_fase2-sharding-rpc.md` — Plan paso a paso con criterios verificables en CI.
- `docs/audit/AUDITORIA_1_etapas_0_3.md` — Informe archivado de Auditoría 1 (`9b9c4b1`) y tabla de remediación asignada a `ETAPA_3A`–`ETAPA_3C`.
- `docs/plan/ETAPA_3A_auditoria1-red-seguridad-worker.md`, `ETAPA_3B_auditoria1-coordinador-enrutador.md`, `ETAPA_3C_auditoria1-refactor-estructural.md` — Fases de remediación de Auditoría 1 previas a Etapa 4.
- `docs/audit/AUDITORIA_2_etapas_4_6.md` — Informe archivado de Auditoría 2 (`c4fb8dd`) y tabla de remediación asignada a `ETAPA_6A`–`ETAPA_6B`.
- `docs/plan/ETAPA_6A_auditoria2-correcciones-api-bench-ui.md`, `ETAPA_6B_auditoria2-refactor-estructural.md` — Fases de remediación de Auditoría 2 previas a Etapa 7.
- `docs/audit/AUDITORIA_3_etapa_7.md` — Informe archivado de Auditoría 3 (`55d3259`) y remediación completa en `ETAPA_7A`.
- `docs/plan/ETAPA_7A_auditoria3-tauri-tray-supervisor.md` — Fase de remediación de Auditoría 3 previa a Etapa 8.
- `docs/audit/AUDITORIA_MVP_v0.1.0.md` — Reporte de auditoría adversarial integral pre-release MVP `v0.1.0` (0 hallazgos Critical/High/Medium sin resolver).
- `docs/manual-testing.md` — Guía paso a paso de validación manual en 2 PCs reales (Wi-Fi y Ethernet).
- `THIRD_PARTY_LICENSES.txt` + `scripts/generate-third-party-licenses.py` — Inventario determinista de licencias de terceros sincronizado con `Cargo.lock` y `ui/package-lock.json`.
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
cargo run -q -p speedia-router -- doctor
cargo run -q -p speedia-router -- doctor --json
cargo run -q -p speedia-router -- discover --no-mdns --json
cargo run -q -p speedia-router -- worker --help
cargo run -q -p speedia-router -- serve --help
cargo run -q -p speedia-router -- agents --help
cargo run -q -p speedia-router -- status --json
cargo run -q -p speedia-router -- status --metrics --json
cargo run -q -p speedia-router -- bench-net --help
cargo run -q -p speedia-router -- pause --help
cargo run -q -p speedia-router -- resume --help
cargo build -p speedia-router
cargo build -p speedia-router -p speedia-router-app
cargo test --release -p speedia-router-net --test stage4_net_bench
Set-Location ui; npm ci; npm run typecheck; npm run build; npm run test; npm audit --audit-level=moderate
cargo audit
cargo deny check
python scripts/generate-third-party-licenses.py --check
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1
# bash ./scripts/package-linux.sh  (Linux x86_64)
```

## Verificaciones reales

### Release v0.1.2 (Pre-release / Alpha — Windows x64 MSVC, 2027-01-02)

- **Alcance:** CLI interactivo guiado estilo terminal *inline* (`speedia-router` sin argumentos en TTY o `speedia-router menu`, con `--lang es|en` / `SPEEDIA_LANG`) enfocado en el Equipo 2 (Worker *headless*) y cobertura completa de Coordinador/Agentes: isotipo TrueColor **Orbital-S** (`18×20` píxeles → 9 filas desde el SVG oficial, fallback ASCII/`NO_COLOR`), detección automática `es`/`en` con cambio instantáneo `L`, spinners animados (`SpinnerGuard`/`with_spinner`/`clear_and_spin`), detección de doble clic en consola Windows (`GetConsoleProcessList`), 4 vistas conscientes de estado (primer inicio, menú diario, control de demonio activo y recuperación *fail-closed*), asistente PC 2 con emparejamiento visual + SAS + token 1-línea, consola viva Worker (`[P]`/`[R]`/`[Q]`) y Coordinador (`[O]`/`[P]`/`[Q]`), `pair join`, `bench-net`, gestión de agentes y configuración D18. Preservado comportamiento exacto sin TTY (`--help` código `2`) y `NETWORK_VERSION = "0.1.0"`.
- **Dependencias nuevas:** `crossterm 0.29.0` (MIT, `default-features = false`, `events`/`windows`/`bracketed-paste`, +8 crates transitivos en `Cargo.lock`: **466** dependencias totales) y **0** paquetes npm nuevos.
- **UI (`ui/`):** `npm run typecheck` (`0`), `npm run test` (**5 archivos, 13 pruebas en verde**, 0 violaciones `axe-core` WCAG 2.1 AA), `npm run build` (`0`, `dist/index.html` 0.80 kB, CSS 37.40 kB, JS 433.80 kB, 823 ms), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
- **Rust (`--locked`):** `cargo fmt --all -- --check` (`0`), `cargo clippy --locked --workspace --all-targets -- -D warnings` (`0`), `cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` (`0`), `cargo build --locked -p speedia-router` (`0`), `cargo test --locked --workspace` (todos en verde, incluyendo 7 unitarios y 15 `cli_smoke.rs` en `speedia-router`), `speedia-router --version` → `speedia-router 0.1.2 (network protocol 0.1.0)`.
- **Supply chain y aislamiento:** `cargo deny check` (`advisories ok, bans ok, licenses ok, sources ok`), `cargo audit` (`0` vulnerabilidades sobre **466** deps, 1729 advisories), `python scripts/generate-third-party-licenses.py --check` (`461` crates Rust, `10` paquetes UI runtime, LF estricto), `cargo tree --locked -p speedia-router -e normal` (`0` deps GUI/Tauri/WebView/GTK/`aws-lc`).

### Release v0.1.1 (Pre-release / Alpha — Windows x64 MSVC, 2026-12-30)

- **Alcance:** puente local de solo lectura con `SpeedIA-Desktop` (`speedia.engine_session.v1`, Bearer en loopback, rotación/reintento `401`, `desktop_config_dir`, `POST /api/v1/nodes/refresh`, `doctor` y badges `Esta PC`), endurecimiento contra *directory junctions* NTFS (`is_symlink_or_junction` + test real `mklink /J`), señales SSE en vivo de `in_flight` y contadores de agente (`Coordinator::nodes_changed_tx`) y eliminación del `+` duplicado en `advanced.agents.addBtn`. `NETWORK_VERSION = "0.1.0"` intacto.
- **Dependencias nuevas:** **0** crates Rust nuevos (`Cargo.lock`: **458** dependencias; solo versión de los 5 crates del workspace `0.1.0 -> 0.1.1`) y **0** paquetes npm nuevos.
- **UI (`ui/`):** `npm run typecheck` (`0`), `npm run build` (`0`, `dist/index.html` 0.80 kB, CSS 37.40 kB, JS 433.80 kB, 628 ms), `npm run test` (**5 archivos, 13 pruebas en verde**, 0 violaciones `axe-core` WCAG 2.1 AA, CSP OK), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
- **Rust (`--locked`):** `cargo fmt --all -- --check` (`0`), `cargo clippy --locked --workspace --all-targets -- -D warnings` (`0`), `cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` (`0`), `cargo build --locked -p speedia-router` (`0`), `cargo test --locked --workspace` (**178 passed, 0 failed** en 30 targets, incluyendo `desktop_bridge`, `rejects_windows_ntfs_directory_junction_without_reading_or_modifying_target`, `live_nodes_changed_signals_in_flight_transitions_and_agent_counters` y `stage8_log_privacy` a nivel `TRACE`), `speedia-router --version` → `speedia-router 0.1.1 (network protocol 0.1.0)`.
- **Supply chain y aislamiento:** `cargo deny check` (`advisories ok, bans ok, licenses ok, sources ok`), `cargo audit` (`0` vulnerabilidades sobre **458** deps, 1712 advisories), `python scripts/generate-third-party-licenses.py --check` (`453` crates Rust, `10` paquetes UI runtime), `cargo tree` (`0` deps GUI en `speedia-router`; `0` deps LAN/TLS/zbus/reqwest en `speedia-router-app`).
- **Empaquetado Windows x64 (`scripts/package-windows.ps1`, NSIS 3.13 + WiX 3.14.1) en `dist/release/` (gitignored):**
  - `SpeedIA-Router-0.1.1-windows-x64-setup.exe` (`5.60 MB`, SHA-256 `a67b191492a5b367f9105db34f430273185a35a2b1c93fcf08953b24cd950ae4`)
  - `SpeedIA-Router-0.1.1-windows-x64.msi` (`6.24 MB`, SHA-256 `c0f04e5e08f1d074eeb43daa16c8b167b265c7b97228e072e3c4a94265f914a8`)
  - `SpeedIA-Router-0.1.1-windows-x64-portable.zip` (`8.25 MB`, SHA-256 `4017695a16d5c283a5654946631d481768b3e13ba8f491f464cfacc86eddebe4`)
  - `SpeedIA-Router-0.1.1-windows-x64-cli.zip` (`4.65 MB`, SHA-256 `39ddccde1febef4e1dda07867be7a71aef9c7bd71a938547c3513cd3ed61d1d5`)
  - `SHA256SUMS.txt` con LF estricto y verificación SHA-256 inmediata en verde.
- **Workflow `release.yml`:** actualizado para marcar tags `v0.*` con `--prerelease` y título `SpeedIA-Router v0.1.1 (Pre-release / Alpha — Windows x64 + Linux x86_64 CLI)` (YAML válido, LF estricto, 0 `${{` en `run:`).

### Etapa 8 — Auditoría integral, empaquetado multiplataforma y MVP `v0.1.0` (Windows x64 MSVC, 2026-12-27)

- **Auditoría adversarial y remediación (`docs/audit/AUDITORIA_MVP_v0.1.0.md`):**
  - **1 Critical**, **8 High** (incluido bug de *cancel-safety* en `WorkerAgent::serve_session` expuesto por `stage4_net_bench`, resuelto con `reader_task` dedicado), y **16 Medium** encontrados y **100 % resueltos** (0 pendientes).
  - **Dependencias nuevas:** **0** crates externos nuevos en `Cargo.lock` (total **458** dependencias; `zeroize` enlazado directamente en `speedia-router` desde `[workspace.dependencies]`; **`0`** `aws-lc`, **`0`** `zbus`); **0** paquetes npm nuevos.
- **UI (`ui/`):**
  - `npm run typecheck` (`0`), `npm run build` (`0`, `dist/index.html` 0.80 kB, CSS 37.40 kB, JS 428.02 kB, 680 ms), `npm run test` (**5 archivos, 11 pruebas en verde**, 0 violaciones `axe-core` WCAG 2.1 AA, 0 estilos/scripts inline), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
- **Rust (workspace completo, `--locked`):**
  - `cargo fmt --all -- --check`: verde (`0`).
  - `cargo clippy --locked --workspace --all-targets -- -D warnings`: verde (`0`).
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`0`).
  - `cargo build --locked -p speedia-router`: verde (`0`).
  - `cargo test --locked --workspace` (**paralelo**): **167 passed, 0 failed** en 29 targets (incluye nuevas suites `stage8_security_audit` 7/7 y `stage8_log_privacy` 1/1 a nivel `TRACE` validando 0 fugas de prompts, respuestas, secretos, tokens y rutas locales).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`0`).
  - `cargo audit`: `0` vulnerabilidades sobre **458** dependencias (1695 advisories).
  - Aislamiento bidireccional: `cargo tree --locked -p speedia-router -e normal` (`0` deps GUI/Tauri) y `cargo tree --locked -p speedia-router-app -e normal` (`0` deps `speedia-router-net|rustls|tokio-rustls|mdns-sd|rcgen|aws-lc|zbus|reqwest`).
  - `python scripts/generate-third-party-licenses.py --check`: verde (`453` crates Rust + `10` paquetes UI runtime, 0 GPL/AGPL).
- **Empaquetado reproducible Windows x64 (`scripts/package-windows.ps1`, NSIS 3.13 + WiX 3.14.1) en `dist/release/` (gitignored):**
  - `SpeedIA-Router-0.1.0-windows-x64-setup.exe` (`5.52 MB`, SHA-256 `044ab0966f941897d7269a2cd2efa6f0f9db03725d1110bb438b194b531ecd8b`) — instalador por usuario sin admin, selector `es`/`en`.
  - `SpeedIA-Router-0.1.0-windows-x64.msi` (`6.14 MB`, SHA-256 `4df4b961f3b4a6b106614f6345cf6d3b041311086a661fd2e4e1a8cca9bc4e24`) — instalador per-user x64 WiX.
  - `SpeedIA-Router-0.1.0-windows-x64-portable.zip` (`8.04 MB`, SHA-256 `b38c7bc8f12a7c80ed8e4f8d4bb008a7531f4a6358093c683b7dfa312640eba4`) — incluye `portable.flag`, `speedia-router-app.exe`, `speedia-router.exe`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`.
  - `SpeedIA-Router-0.1.0-windows-x64-cli.zip` (`4.44 MB`, SHA-256 `43581998f3a3fa70f103828804e6524540d8a33dd9ecaffe502c5014ac0a57bc`) — incluye `speedia-router.exe`, `LICENSE`, `THIRD_PARTY_LICENSES.txt`.
  - `SHA256SUMS.txt` con terminaciones LF estrictas y verificación inmediata de todos los hashes en verde.
  - Prueba *smoke* aislada del ZIP portable en carpeta temporal (sin `--data-dir`): arrancó en `127.0.0.1:4669` creando `data/` aislado dentro del directorio extraído, respondió `200 OK` en `/api/v1/status`, cerró limpiamente vía `/api/v1/daemon/shutdown` eliminando `local.token` y dejó `0` procesos huérfanos.
- **Empaquetado Linux y workflows CI/Release:**
  - `scripts/package-linux.sh`: LF estricto, validado con `bash -n` (`EXIT=0`).
  - `.github/workflows/ci.yml` (`23` acciones SHA-40, `7` jobs con `timeout-minutes`) y `.github/workflows/release.yml` (`13` acciones SHA-40, `permissions: {}`, `package-windows`/`package-linux` con `contents: read`, `publish-release` con `contents: write`, 0 `--clobber`, 0 `${{` en `run:`, `sha256sum -c SHA256SUMS.txt`): validados con PyYAML + regex SHA-40 (`EXIT=0`).
- **Documentación final:** `README.md`, `README.es.md`, `SECURITY.md`, `docs/manual-testing.md`, `docs/audit/AUDITORIA_MVP_v0.1.0.md`, `THIRD_PARTY_LICENSES.txt` y `CHANGELOG.md` (`[0.1.0] - 2026-12-27`) completados; **sin crear tag `v0.1.0` ni hacer `git push`**.
- **Revisión independiente de cierre (`3fd69e6`):** corregidos `C1` (instalación de NSIS y WiX v3.14.1 en `release.yml` para `windows-latest`), `R1` (puerto `4667` en `README.md`, `README.es.md` y `docs/manual-testing.md`), `R2` (eliminado `--cli-token` inexistente en `pair listen`), `O1` (`generate-third-party-licenses.py --check` en `ci.yml`) y `O2` (evaluación SPDX `AND`/`OR` con paréntesis).

### Etapa 7A — Remediación Auditoría 3 (Tauri, bandeja, supervisor y locks, Windows x64 MSVC, 2026-12-27)

- **Alcance:** remediación completa de los 9 hallazgos de `docs/audit/AUDITORIA_3_etapa_7.md` (`C1`, `R1`–`R5`, `O1`–`O3`) sobre `55d3259`.
- **Dependencias nuevas:** **0** paquetes Rust nuevos (`Cargo.lock`: **458** dependencias, **`0`** `aws-lc`, **`0`** `zbus`), **0** paquetes npm nuevos.
- **Aislamiento bidireccional (`cargo tree`):**
  - `cargo tree -p speedia-router -e normal`: **`0`** dependencias GUI/Tauri/WebView/GTK.
  - `cargo tree -p speedia-router-app -e normal`: **`0`** dependencias `speedia-router-net|rustls|mdns-sd|rcgen|aws-lc|zbus|reqwest`.
- **UI (`ui/`):** `npm run typecheck` (`0`), `npm run build` (`dist/index.html` 0.80 kB, CSS 37.40 kB, JS 427.02 kB, 1.29 s), `npm run test` (**5 archivos, 11 pruebas en verde**, 0 violaciones `axe-core` WCAG 2.1 AA), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
- **Rust (workspace completo):**
  - `cargo fmt --all -- --check`: verde (`0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`0`).
  - `cargo build -p speedia-router -p speedia-router-app`: verde (`0`).
  - `cargo test --workspace` (**paralelo en `debug`**, con `[profile.dev.package.ring] opt-level = 3`): **159 passed, 0 failed** (`speedia-router`: 3 unitarias + 14 `cli_smoke.rs` incluyendo `stage7a_pause_control_syncs_with_local_api_across_restart`; `speedia-router-app`: 6 unitarias + 7 `containment_and_lock.rs` incluyendo `r1_local_client_reloads_rotated_token_once_without_lockout`, `r2_supervisor_reports_external_daemon_exit_via_alive_flag_and_hook` y `r5_supervisor_fails_fast_when_config_mode_is_worker`; `speedia-router-core`: 38 incluyendo `browser::tests`; `speedia-router-net`: 69 incluyendo `stage4_net_bench` 4/4; `speedia-router-protocol`: 22).
  - `cargo audit`: `0` vulnerabilidades sobre **458** dependencias (1695 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`0`).

### Etapa 7 — App ligera Tauri 2 + bandeja (`speedia-router-app`) y CLI `--no-ui` (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas y cadena de suministro:**
  - `src-tauri` (`speedia-router-app`, `[lib] name = "speedia_router_app_lib"`): `tauri 2.13.1` (`features = ["tray-icon", "image-png"]`), `tauri-build 2.8.1`, `libc 0.2.192` (Unix), `windows 0.62` (features `Win32_Foundation`, `Win32_Globalization`, `Win32_Security`, `Win32_System_JobObjects`, `Win32_System_Threading`).
  - `Cargo.lock`: **458** paquetes totales, **`0`** coincidencias `aws-lc`.
  - **Desviación crítica de seguridad resuelta (`RUSTSEC-2026-0724`):** `tauri-plugin-single-instance 2.5.5` fijaba `zbus = "^5.9"`, introduciendo `zbus 5.19.1` (**`RUSTSEC-2026-0724`**, Medium 5.5, corregido solo en `zbus >= 6.9.0`) y 3 warnings `unmaintained` (`zbus_names`, `zvariant`, `zvariant_derive`). Se eliminó por completo `tauri-plugin-single-instance` (reduciendo `Cargo.lock` de `489` a `458` crates) y se reemplazó por una implementación *clean-room* sobre `speedia_router_core::InstanceLock::acquire_app` (Mutex Win32 / `File::try_lock` en namespace separado al demonio) + señal `app_focus.signal` consumida por el hilo `tray-sync`.
  - `deny.toml`: añadidas únicamente las 2 licencias permisivas OSI requeridas por `tauri 2.13.1`: `Zlib` (`foldhash`) y `Apache-2.0 WITH LLVM-exception` (`target-lexicon`). **Cero GPL/AGPL/LGPL**, **0** avisos `license-not-encountered`.
- **Aislamiento bidireccional de dependencias (verificado con `cargo tree`):**
  - `cargo tree -p speedia-router -e normal`: **`0`** coincidencias de `tauri|wry|tao|webkit2gtk|gtk|tray-icon` (perfil Linux *headless* puro).
  - `cargo tree -p speedia-router-app -e normal`: **`0`** coincidencias de `speedia-router-net|rustls|mdns-sd|rcgen|aws-lc|zbus`.
- **Hallazgos reales durante verificación:**
  - En Rust `1.100.1`, los binarios de test de integración se ubican en `target/<profile>/build/<pkg>/<hash>/out/<test>.exe` (no en `target/<profile>/deps/`). Se actualizó `find_sibling_router_binary()` en `src-tauri/tests/containment_and_lock.rs` para recorrer `current.ancestors()` y localizar `speedia-router[.exe]` de forma portable en ambos layouts.
  - `cargo test --workspace` en perfil `debug` reportó **151/153** en verde; los únicos 2 fallos fueron los dos tests de caudal limpio en `stage4_net_bench.rs` (`766.0`–`768.3 Mbps` vs umbral `800.0 Mbps` por sobrecarga CPU de TLS 1.3 sin optimizar en debug, con `rtt_p50 = 0.55 ms`, `rtt_p95 = 1.45 ms`, `jitter = 0.16 ms`). Sin tocar `stage4_net_bench.rs` ni `net_bench.rs`, `cargo test --release -p speedia-router-net --test stage4_net_bench` pasó **4/4 en verde** (`20.59 s`).
- **Iconos oficiales (`src-tauri/icons/`):** renderizados desde `assets/brand/router/` con herramienta temporal `resvg 0.45.1` (en `scratch/`, sin ensuciar `Cargo.lock`) + Python `PIL`: `32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.png`, `icon.ico` (multi-size 16..256), `icon.icns`, `tray-mono-white.png` y `tray-mono-dark.png` (sin carpetas `android/`/`ios/`). Inspeccionados visualmente con esquinas transparentes y máscaras nítidas.
- **UI (`ui/`):** `npm run typecheck` (`0`), `npm run build` (`dist/index.html` 0.80 kB, CSS 37.40 kB, JS 427.02 kB, 1.18 s), `npm run test` (**5 archivos, 11 pruebas en verde** en 7.78 s, 0 violaciones `axe-core` WCAG 2.1 AA, 0 estilos inline), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`).
- **Rust (workspace completo):**
  - `cargo fmt --all -- --check`: verde (`0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`0`).
  - `cargo build -p speedia-router -p speedia-router-app`: verde (`0`).
  - `cargo check --release -p speedia-router -p speedia-router-app`: verde (`0`, `2m 22s`).
  - Tests Rust (**153 tests verificados en verde**): `speedia-router` (3 unitarias + 13 `cli_smoke.rs` incluyendo `stage7_headless_worker_no_ui_pause_resume_status_watch_and_doctor` y `stage7_single_instance_lock_rejects_second_daemon_without_corrupting_state`), `speedia-router-app` (5 unitarias + 4 `containment_and_lock.rs` incluyendo kill forzado Job Object y cierre limpio `DaemonSupervisor`), `speedia-router-core` (37), `speedia-router-protocol` (22), `speedia-router-net` (19 unitarias + 46 integración en `debug` incluyendo `stage7_daemon_api.rs` + 4/4 `stage4_net_bench.rs` en `release`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`0`).
  - `cargo audit`: `0` vulnerabilidades y `0` warnings sobre **458** dependencias (1695 advisories).
  - `.github/workflows/ci.yml`: añadidos `libwebkit2gtk-4.1-dev`/`libgtk-3-dev`/`libayatana-appindicator3-dev`/`librsvg2-dev`/`patchelf` en Ubuntu para `clippy`/`tests`, `cargo build -p speedia-router` antes de `cargo test --workspace`, y nuevo job `headless-cli` sin GTK/WebView verificando `cargo tree -p speedia-router`. Validado con PyYAML (`YAML_OK`, todas las acciones SHA-40, `permissions: {}`).
- **Smoke test real en Windows host (`speedia-router-app.exe`):**
  - Arranque aislado `--data-dir <temp>`: `SMOKE_STATUS_OK node_id=30432e7270131787 mode=both panel=63572`, `CHILD_DAEMON_PID=21848`.
  - Segunda instancia sobre el mismo `--data-dir`: `DUP_INSTANCE_EXIT=0`, `STDERR=SpeedIA Router is already running; focusing the existing window.`, `DAEMON_COUNT_AFTER_DUP=1`, `FOCUS_SIGNAL_REMAINING=False` (consumido por `tray-sync`).
  - Apagado limpio vía `POST /api/v1/daemon/shutdown`: `SHUTDOWN_RESPONSE=True`, `ORPHAN_DAEMONS=0`, `TOKEN_EXISTS=False`, `PANEL_PORT_FREE=True`, `HOST_SMOKE_PASS`.

### Etapa 6B — Remediación Auditoría 2 (2/2: Refactor estructural `O1`, Windows x64 MSVC, 2026-12-27)

- **Alcance:** refactor estructural puro (`O1`) sin cambios de comportamiento, lógica, umbrales, textos i18n, firmas públicas ni aserciones de tests (`lib.rs`, `local_api/advanced_routes.rs` y todos los tests Rust/UI sin cambios).
- **Dependencias nuevas:** **0** paquetes Rust nuevos (`Cargo.lock`: **149** dependencias, **`0`** coincidencias `aws-lc`), **0** paquetes npm nuevos.
- **Conteo real de líneas tras la descomposición:**
  - `crates/speedia-router-net/src/coordinator/`: `mod.rs` (`375`), `session.rs` (`784`), `dispatch.rs` (`1,149`), `bench.rs` (`166`) — `coordinator.rs` original (`2,404` líneas) eliminado y `lib.rs` intacto (API pública 100 % preservada).
  - `crates/speedia-router-net/src/local_api/`: `routes.rs` (`879`, antes `1,550`), `pairing_routes.rs` (`346`), `sse.rs` (`145`), `views.rs` (`236`) — `advanced_routes.rs` (`413`), `assets.rs` (`51`), `auth.rs` (`721`), `client.rs` (`326`) intactos; `mod.rs` (`455`, +3 líneas de declaración de submódulos).
  - `ui/src/components/advanced/`: `AgentsAndRecipesPanel.tsx` (`360`, antes `805`, objetivo `< 400`), `AgentFormDialog.tsx` (`266`), `AgentRecipesDialog.tsx` (`192`).
- **Hallazgo menor durante verificación:**
  - En la primera pasada de `cargo clippy`, `WorkerBackend` (`pub(super)` en `coordinator/mod.rs`) disparó `private-interfaces` porque `RemoteWorkerLink` era privado al módulo `coordinator`. Corregido manteniendo `WorkerBackend` y `WorkerSlot` privados dentro de `coordinator` (accesibles directamente a sus submódulos hijos `session`, `dispatch`, `bench`).
- **UI (`ui/`):**
  - `npm run typecheck`: verde (`0` errores).
  - `npm run build`: verde (`dist/index.html` 0.80 kB, CSS 37.40 kB, JS 427.02 kB, 4 SVGs propios, 883 ms).
  - `npm run test`: **5 archivos, 11 pruebas en verde** (6.46 s; incluye `a11y-wcag.test.tsx`, `advanced-mode.test.tsx` y `audit2-regressions.test.tsx` con **0 violaciones `axe-core` WCAG 2.1 AA** y **0 estilos inline**).
  - `npm audit --audit-level=moderate`: `found 0 vulnerabilities`.
- **Rust (workspace completo):**
  - `cargo fmt --all -- --check`: verde (`0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`0`).
  - `cargo check --release -p speedia-router`: verde (`0`, verificó `build.rs` en perfil `release` con `ui/dist/index.html` embebido).
  - `cargo test --workspace` (**paralelo**, sin `--test-threads=1`): **138 passed, 0 failed** (3 unitarias + 11 `cli_smoke.rs` en `speedia-router`, 34 `speedia-router-core`, 22 `speedia-router-protocol`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` + 1 `stage4_log_privacy.rs` + 4 `stage4_net_bench.rs` + 3 `stage5_local_api.rs` + 1 `stage5_log_privacy.rs` + 1 `stage6_advanced_api.rs` + 5 `stage6a_audit2_regressions.rs` en `speedia-router-net`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`0`).
  - `cargo audit`: `0` vulnerabilidades sobre **149** dependencias (1695 advisories).
  - `aws-lc` en `Cargo.lock`: `0`.
  - CLI smoke: `--version` (`speedia-router 0.1.0 (network protocol 0.1.0)`, `0`) y `status --json` (`0`).

### Etapa 6A — Remediación Auditoría 2 (1/2: API local, bench, CLI y UI, Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:** **0** paquetes Rust nuevos (`Cargo.lock`: **149** dependencias, **`0`** coincidencias `aws-lc`), **0** paquetes npm nuevos.
- **UI (`ui/`):**
  - `npm run typecheck`: verde (`0` errores).
  - `npm run build`: verde (`dist/index.html` 0.80 kB, CSS 37.40 kB, JS 428.32 kB, 4 SVGs propios, 643 ms).
  - `npm run test`: **5 archivos, 11 pruebas en verde** (incluye `audit2-regressions.test.tsx` con `R2`, `R4`, `R6`, `O3`, `O4` y **0 violaciones `axe-core` WCAG 2.1 AA**).
  - `npm audit --audit-level=moderate`: `found 0 vulnerabilities`.
- **Rust (workspace completo):**
  - `cargo fmt --all -- --check`: verde (`0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`0`).
  - `cargo check --release -p speedia-router`: verde (`0`, verificó `build.rs` en perfil `release` con `ui/dist/index.html` embebido).
  - `cargo test --workspace` (**paralelo**, sin `--test-threads=1`): **138 passed, 0 failed** (3 unitarias + 11 `cli_smoke.rs` en `speedia-router`, 34 `speedia-router-core`, 22 `speedia-router-protocol`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` + 1 `stage4_log_privacy.rs` + **4 `stage4_net_bench.rs` con umbral real `>= 800 Mbps`** + 3 `stage5_local_api.rs` + 1 `stage5_log_privacy.rs` + 1 `stage6_advanced_api.rs` + **5 `stage6a_audit2_regressions.rs`** en `speedia-router-net`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`0`).
  - `cargo audit`: `0` vulnerabilidades sobre **149** dependencias (1695 advisories).
  - `aws-lc` en `Cargo.lock`: `0`.

### Auditoría 2 (post-Etapas 4–6, commit `c4fb8dd`, 2026-12-27)

- **Puertas automáticas en `c4fb8dd`:** `ui`: `typecheck` (`0`), `test` (**4 archivos / 8 pruebas, 0 violaciones `axe-core` WCAG 2.1 AA**), `build` (`0`), `npm audit --audit-level=moderate` (`0` vulns). Rust: `fmt` (`0`), `clippy --all-targets` (`0`), `clippy -D clippy::unwrap_used` (`0`), `cargo test --workspace` (**132 passed, 0 failed**), `cargo audit` (`0` vulns / 149 deps, **0 deps Rust nuevas**), `cargo deny check` (`0`), `aws-lc` en `Cargo.lock`: `0`.
- **Veredicto:** `Request changes` antes de Etapa 7. Detectados **3 hallazgos Critical** (`C1`–`C3`), **7 Required** (`R1`–`R7`) y **4 Optional/Estructurales** (`O1`–`O4`), documentados en `docs/audit/AUDITORIA_2_etapas_4_6.md` y divididos en 2 fases independientes para conversaciones nuevas: `ETAPA_6A` y `ETAPA_6B`.

### Etapa 6 — Modo Avanzado, i18n completo, WCAG 2.1 AA (`axe-core`) y Panel Web embebido (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:**
  - **Rust:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
  - **UI (`ui/package.json` + `ui/package-lock.json`, 127 paquetes auditados):** añadida `axe-core ^4.14.1` (`MPL-2.0`) en `devDependencies`. `npm audit --audit-level=moderate`: `found 0 vulnerabilities`.
- **Hallazgos reales durante verificación y correcciones aplicadas:**
  - `advanced-mode.test.tsx` detectó un bug real de foco en `ui/src/components/ui/Dialog.tsx`: (a) `onClose` inline en el array de dependencias del `useEffect` (`[open, onClose]`) ejecutaba el cleanup en cada tecla pulsada dentro de un formulario modal, devolviendo el foco al botón disparador; y (b) el `setTimeout(..., 0)` inicial robaba el foco aunque el usuario ya hubiera enfocado un input dentro del diálogo. Corregido guardando `onClose` en `onCloseRef` (`useEffect` dependiente solo de `[open]`) y saltando `popupRef.current.focus()` si `popupRef.current.contains(document.activeElement)`.
  - En una primera pasada paralela de `cargo clippy` mientras `npm run build` corría en paralelo, Vite reemplazó `index-06kQl9QQ.js` por `index-Dnq4E8_T.js` debajo de `include_bytes!`; al compilar `ui/dist` antes de Cargo (igual que en CI), el embebido fue completamente limpio.
  - En `cargo test --workspace` con hilos por defecto en modo debug, los dos tests de caudal limpio (`stage4_net_bench`) midieron `685.9 Mbps` (< `800 Mbps`) por contención CPU paralela. Re-ejecutando con `cargo test --workspace -- --test-threads=1` (sin modificar `stage4_net_bench.rs`), pasaron las **132 pruebas en verde**.
- **Resultados verificados (pasada final):**
  - `ui/`: `npm run typecheck` (`TYPECHECK=0`), `npm run build` (`BUILD=0`, `dist/index.html` 0.80 kB + SVGs propios + CSS 37.40 kB + JS 426.22 kB en 1.49 s), `npm run test` (**4 archivos, 8 pruebas en verde**, `TEST=0`: `csp-and-parity.test.ts`, `simple-view.test.tsx`, `a11y-wcag.test.tsx` con **0 violaciones `axe-core` WCAG 2.1 AA** y contraste matemático verificado >= 4.5:1 / 3.0:1 en temas claro y oscuro, y `advanced-mode.test.tsx`), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`, `AUDIT=0`).
  - `cargo fmt --all -- --check`: verde (`FMT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace -- --test-threads=1`: **132 pruebas en verde** (`0` fallidas, `WS_TEST=0`: 22 `speedia-router-protocol`, 34 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` + 1 `stage4_log_privacy.rs` + 4 `stage4_net_bench.rs` + 3 `stage5_local_api.rs` + 1 `stage5_log_privacy.rs` + 1 `stage6_advanced_api.rs` en `speedia-router-net`, 3 unitarias + 10 `cli_smoke.rs` en `speedia-router` incluyendo servido embebido desde CWD vacío y `--no-ui`).
  - `cargo run -q -p speedia-router -- serve --help`: confirmó `--open-panel` (`HELP=0`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`).
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories, `AUDIT=0`).
  - `aws-lc` en `Cargo.lock`: `0` (`AWS_LC=0`).
  - `.github/workflows/ci.yml`: actualizado para compilar `ui/dist` antes de `clippy`/`tests`/`check-macos` y validado con PyYAML (`YAML_OK`).

### Etapa 5 — API local endurecida (`hyper 1.x`) y UI Vista Simple (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:**
  - **Rust:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
  - **UI (`ui/package.json` + `ui/package-lock.json`, 126 paquetes auditados):** `react ^19.3.1`, `react-dom ^19.3.1`, `i18next ^27.2.17`, `react-i18next ^18.0.5`, `lucide-react ^1.96.0`, `clsx ^2.1.1`, `tailwind-merge ^3.7.3`, `class-variance-authority ^0.7.1`, `vite ^8.4.6`, `@vitejs/plugin-react ^6.4.0`, `tailwindcss ^4.3.5`, `@tailwindcss/vite ^4.3.5`, `typescript ^7.1.2`, `vitest ^5.1.2`, `@testing-library/react ^16.3.3`, `@testing-library/jest-dom ^8.0.0`, `@testing-library/user-event ^14.6.15`, `jsdom ^31.3.0`.
- **Hallazgos reales durante verificación y correcciones aplicadas:**
  - En `ui/src/lib/format.ts`, `value.toFixed(digits).replace(/\.?0+$/, '')` eliminaba ceros finales de enteros cuando `digits === 0` (`formatMbps(920, 'es')` devolvía `92 Mbps`). Corregido para recortar ceros solo cuando `digits > 0 && fixed.includes('.')`.
  - En una ejecución previa paralela de `cargo test --workspace`, `stage4_net_bench` cayó transitoriamente a `746.25 Mbps` (por debajo del umbral `800 Mbps` en modo debug por contención CPU); pasó 4/4 tanto al re-ejecutarlo aislado como en la pasada final completa `cargo test --workspace`.
  - En `stage5_local_api.rs`, los 2 `401` previos al probar cookie/token rotados quedaron correctamente contados dentro de la ventana deslizante de 60 s, disparando lockout `429` exactamente en el 5.º fallo; se avanzó `ManualClock` 61 s antes del bucle dedicado `0..5`.
- **Resultados verificados (pasada final):**
  - `cargo fmt --all -- --check`: verde (`FMT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace`: **128 pruebas en verde** (`0` fallidas, `TEST=0`: 22 `speedia-router-protocol`, 33 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` + 1 `stage4_log_privacy.rs` + 4 `stage4_net_bench.rs` + 3 `stage5_local_api.rs` + 1 `stage5_log_privacy.rs` en `speedia-router-net`, 2 unitarias + 9 `cli_smoke.rs` en `speedia-router`).
  - `cargo run -q -p speedia-router -- serve --help`: confirmó `--web-panel-port` y `--no-ui` (`HELP=0`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`).
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories, `AUDIT=0`).
  - `aws-lc` en `Cargo.lock`: `0` (`AWS_LC=0`).
  - `ui/`: `npm run typecheck` (`TYPECHECK=0`), `npm run build` (`BUILD=0`, `dist/index.html` 0.80 kB + SVGs propios + CSS 36.21 kB + JS 360.25 kB en 1.20 s), `npm run test` (**2 archivos, 3 pruebas en verde**, `TEST=0`, incluyendo paridad `es`/`en` y cero estilos/scripts inline ni CDNs en `dist/`), `npm audit --audit-level=moderate` (`found 0 vulnerabilities`, `AUDIT=0`).
  - `.github/workflows/ci.yml` (con job `ui` fijado a `actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38 # v6.5.0`) y `.github/dependabot.yml` (ecosistema `npm` en `/ui`): validados con PyYAML (`YAML_OK`).

### Etapa 4 — Medidor honesto de red LAN y métricas en vivo (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgo real de rendimiento en framing y corrección aplicada:**
  - La primera implementación con `NetBenchBulk` codificado en JSON + base64 (`128 KiB` ASCII) alcanzó solo **`78.39 Mbps`** en modo debug sobre loopback Windows MSVC a través de `FaultProxy` (pese a `rtt_p50=0.52 ms`, `rtt_p95=0.73 ms`, `jitter=0.08 ms`) debido al escape/parseo `serde_json` y validación byte a byte sin optimizar.
  - Se cambió `NetBenchBulk.payload` a `Vec<u8>` crudo (`MAX_NET_BENCH_PAYLOAD_BYTES = 245_760`) con fast-path binario de etiqueta `0x01` en `crates/speedia-router-net/src/mtls.rs` (los frames JSON de `WireMessage` siempre inician con `{` = `0x7B`), chunks de `128_000` bytes CSPRNG incompresibles, ventana deslizante de `16` chunks (`ACK` cada `4`) y buffers reutilizables en `FaultProxy`. Con esto las 4 pruebas de `stage4_net_bench` (`Green`, `Yellow` ~150 Mbps, `Red` latencia, `Red` jitter, heartbeat `O2`, `SkippedBusy` anti-interferencia + `Green` en reposo, y métricas en vivo) pasaron en debug mode (`19.58 s`).
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`FMT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace`: **124 pruebas en verde** (`0` fallidas, `TEST=0`: 22 `speedia-router-protocol`, 33 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` + 1 `stage4_log_privacy.rs` + 4 `stage4_net_bench.rs` en `speedia-router-net`, 2 unitarias + 9 `cli_smoke.rs` en `speedia-router`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`).
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories, `AUDIT=0`).
  - `aws-lc` en `Cargo.lock`: `0` (`AWS_LC=0`).
  - CLI smoke: `bench-net --help` (`BENCH_HELP=0`), `status --metrics --json` (`STATUS=0`, detectó `llama-server` de Desktop y `ollama` con timeout en puertos cerrados, mostrando `metrics.hourly_net_bench_enabled: false`, `metrics.net_bench_history_read_only: false`, `nodes: []`, `agents: []`, `recent_activity: []`).

### Etapa 3C — Remediación Auditoría 1 (Windows x64 MSVC, 2026-12-27)

- **Alcance:** refactor estructural puro (`O1`) sin cambios de comportamiento ni alteración de aserciones/tests, más limpieza de licencias no usadas en `deny.toml` (`O4`).
- **Dependencias nuevas:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Conteo real de líneas tras la descomposición:**
  - `crates/speedia-router/src/main.rs`: `168` líneas (antes `2,071`).
  - `crates/speedia-router/src/cli/`: `mod.rs` (`368`), `info_status.rs` (`425`), `serve.rs` (`388`), `pair.rs` (`238`), `tests.rs` (`176`), `agents.rs` (`136`), `peers.rs` (`62`).
  - `crates/speedia-router-net/src/pairing/`: `mod.rs` (`213`), `server.rs` (`576`), `codes.rs` (`416`), `client.rs` (`334`), `state.rs` (`208`), `tls.rs` (`201`) — `pairing.rs` original (`2,074` líneas) eliminado y `crates/speedia-router-net/src/lib.rs` sin cambios (API pública 100 % preservada).
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`FMT=0`, tras `cargo fmt --all` por 2 saltos de línea menores en `cli/tests.rs` y `pairing/mod.rs`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace`: **110 pruebas en verde** (`0` fallidas, `TEST=0`: 21 `speedia-router-protocol`, 26 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` en `speedia-router-net`, 2 unitarias + 8 `cli_smoke.rs` en `speedia-router`).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`) con **0** avisos `license-not-encountered`.
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories, `AUDIT=0`).
  - `aws-lc` en `Cargo.lock`: `0` (`AWS_LC=0`).
  - CLI smoke: `--version` (`speedia-router 0.1.0 (network protocol 0.1.0)`, `VER=0`), `info --json` (`INFO=0`), `pair --help` (`PAIR=0`), `serve --help` (`SERVE=0`), `status --json` (`STATUS=0`).

### Etapa 3B — Remediación Auditoría 1 (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgos reales de API / pruebas:**
  - En `stage3b_audit1_regressions.rs`, la prueba de defensa en profundidad de `writer_task` (`C2`) conectó una `MtlsSession` con `max_frame_bytes = 8_192` mientras `Coordinator` conservó `MAX_WIRE_FRAME_BYTES = 262_144`, verificando que un frame `FrameTooLarge` devuelva `413` limpio al caller pendiente sin cerrar el enlace mTLS.
  - En `stage3b_audit1_regressions.rs` (`R3`), abortar el socket HTTP cliente en `127.0.0.1` durante `prefill_gate` (tanto `stream: true` como `stream: false`) propagó `WireMessage::Cancel` hasta `fake_llama_server` inmediatamente (`cancelled_requests() == 2`, `completed_requests() == 0`).
  - Se añadió `WorkerAgent::inventory_refresh_interval()` para que `Coordinator::register_local_worker` reutilice el intervalo configurado del Worker (5 s por defecto; 50 ms en el test hermético `R6`) y termine de inmediato al dispararse `shutdown_rx` o al soltarse `Coordinator`.
  - Se detectó un único aviso `clippy::let_unit_value` en `stage3b_audit1_regressions.rs` (corregido eliminando `let _ =`) y ajustes menores de formato aplicados con `cargo fmt --all`.
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`FMT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace` + re-ejecución de `stage3b_audit1_regressions`: **110 pruebas en verde** (21 `speedia-router-protocol`, 26 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` + 7 `stage3b_audit1_regressions.rs` en `speedia-router-net`, 2 unitarias + 8 `cli_smoke.rs` en `speedia-router`).
  - CLI smoke: `serve --openai-port 4668 --no-mdns` rechazado con `EXIT=1` (`must be distinct`), `status --json` con `EXIT=0`, y `serve --help` verificado en `cli_smoke.rs` (`EXIT=0`).
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`).
  - `aws-lc` en `Cargo.lock`: `0`.

### Etapa 3A — Remediación Auditoría 1 (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:** **0** paquetes externos nuevos en `Cargo.lock` (total **149** dependencias). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgos reales de API / pruebas:**
  - En `hyper 1.13.1`, `http1::Builder::header_read_timeout(...)` entra en pánico en runtime si no se configura previamente `.timer(TokioTimer::new())` (`hyper_util::rt::TokioTimer`), y `max_buf_size(n)` entra en pánico si `n < 8192` (`MINIMUM_MAX_BUFFER_SIZE`); ambos quedaron fijados y acotados en `OpenAiApiServer`.
  - En `pair_join_cli_token`, `config.lan_policy.validate_connect_addr(parsed.addr)?` se evalúa **antes** de `clock.now_unix_ms() > parsed.expires_at_unix_ms` para mantener intacto el rechazo `DisallowedIp` sobre tokens WAN en `cli_smoke.rs` mientras cualquier token LAN expirado falla localmente sin abrir TCP.
  - En `stage3a_audit1_regressions.rs`, el subcaso de `allowed_peer_roles` en Flujo B también verificó el chequeo de roles en el cliente (`client_cfg.allowed_peer_roles = vec![PeerRole::Worker]`).
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`FMT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`CLIPPY_ALL=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`CLIPPY_PROD=0`).
  - `cargo test --workspace` + `stage3a_audit1_regressions`: **99 pruebas en verde** (20 `speedia-router-protocol`, 24 `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` + 5 `stage3a_audit1_regressions.rs` en `speedia-router-net`, 2 unitarias + 7 `cli_smoke.rs` en `speedia-router`).
  - `speedia-router --version`, `pair --help`, `worker --help`, `serve --help`, `status --json`: todos `EXIT=0`.
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1695 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`DENY=0`).
  - `aws-lc` en `Cargo.lock`: `0`.

### Auditoría 1 (post-Etapa 3, commit `9b9c4b1`, 2026-12-27)

- **Puertas automáticas en `9b9c4b1`:** `cargo fmt --all -- --check` (`0`), `cargo clippy --workspace --all-targets -- -D warnings` (`0`), `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used` (`0`), `cargo test --workspace` (**94 passed, 0 failed**), `cargo audit` (`0` vulnerabilidades / 149 deps), `cargo deny check` (`0`, avisos no bloqueantes de duplicados transitivos y 5 licencias sin usar), `aws-lc` en `Cargo.lock`: `0`.
- **Veredicto:** `Request changes` antes de Etapa 4. Detectados **4 hallazgos Critical** (`C1`–`C4`), **8 Required** (`R1`–`R8`) y **4 Optional/Estructurales** (`O1`–`O4`), documentados en `docs/audit/AUDITORIA_1_etapas_0_3.md` y divididos en 3 fases independientes para conversaciones nuevas: `ETAPA_3A`, `ETAPA_3B` y `ETAPA_3C`.

### Etapa 3 (Windows x64 MSVC, 2026-12-27)

- **Dependencias nuevas:** **0** paquetes externos nuevos añadidos a `Cargo.lock` (total **149** dependencias); se reutilizaron `getrandom`, `ring` y `zeroize` (ya presentes en `[workspace.dependencies]`) dentro de `speedia-router-core`. Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgos reales de API / pruebas:**
  - `FaultProxy` opera sobre encabezados reales de registro TLS 1.3 (`0x17 0x03 0x03 <u16 len>`), omitiendo el pequeño registro del prefijo de longitud de 4 bytes (`4 + 17 = 21` bytes) y contando únicamente registros de payload `> 32` bytes; así `CutAfterServerFrames { allow_frames: 4 }` corta de forma 100 % determinista tras `1 InferenceResponseStart + 3 InferenceChunk` sin debilitar mTLS.
  - En `speedia-router-net/src/openai_api.rs`, `CoordinatorSseBody` dispara `cancel_tx.send(true)` en `Drop`, lo cual propagó la cancelación de `hyper 1.13.1` inmediatamente hasta `fake_llama_server` (`cancelled_requests() == 1`, `< 15` tokens emitidos, `0` completados) sin requerir un wrapper TCP adicional.
  - `speedia-router status --json` real detectó `SpeedIA-Desktop` y verificó `openai_api_listening: false`, `peers_fail_closed: false` y `agents_fail_closed: false` cleanly. Confirmó el mismo comportamiento conocido de Windows con puertos loopback cerrados (`8080`/`11434` reportan `degraded` por timeout de 2 s).
  - Nota menor: `test tests::cli_parses_stage_1_and_stage_2_subcommands` en `main.rs` también cubre `serve`, `agents` y `status`.
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`EXIT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`EXIT=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`EXIT=0`).
  - `cargo test --workspace`: **94 pruebas en verde** (20 en `speedia-router-protocol`, 24 en `speedia-router-core`, 19 unitarias + 1 `log_privacy.rs` + 8 `stage1_security.rs` + 1 `stage2_log_privacy.rs` + 5 `stage2_worker.rs` + 6 `stage3_coordinator.rs` + 1 `stage3_log_privacy.rs` en `speedia-router-net`, 2 unitarias + 7 `cli_smoke.rs` en `speedia-router`).
  - `speedia-router serve --help`, `speedia-router agents --help`, `speedia-router status --json`: todos `EXIT=0`.
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1691 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`EXIT=0`).

### Etapa 2 (Windows x64 MSVC, 2026-12-26)

- **Versiones nuevas resueltas en `Cargo.lock` (total 149 dependencias, 20 paquetes añadidos):** `bytes 1.12.2`, `http 1.6.0`, `http-body-util 0.1.5`, `hyper 1.13.1` (`features = ["client", "server", "http1"]`), `hyper-util 0.1.22` (`features = ["tokio"]`), `if-addrs 0.15.0` (alineada con `mdns-sd`), `mdns-sd 0.23.1` (`default-features = false, features = ["async"]`). Confirmado **`0` coincidencias de `aws-lc`** en `Cargo.lock`.
- **Hallazgos reales de API / SO:**
  - `if-addrs 0.15.0` expone `adapter_name` únicamente bajo `#[cfg(windows)]`; `lan_interfaces.rs` utiliza exclusivamente campos portables (`name`, `ip`, `is_oper_up()`, `is_loopback()`, `is_p2p()`, `index`) para garantizar compilación limpia en Linux/macOS CI.
  - `mdns-sd 0.23.1` compila limpio con `default-features = false, features = ["async"]` (sin feature `logging` ni dependencia extra de `log`), acepta `_speedia-router._tcp.local.` (14 bytes ≤ 15 bytes RFC 6763), y permite aislar interfaces con `disable_interface(IfKind::All)` + `enable_interface(if_kinds)`.
  - En Windows real, `TcpStream::connect` hacia un puerto cerrado en `127.0.0.1` (`8080` / `11434`) puede superar los `2 s` antes de devolver `WSAECONNREFUSED`, por lo que `doctor` reportó `degraded` (`timed out`) en lugar de `offline` con el timeout por defecto de `2 s`. Anotado como mejora menor (subir timeout de loopback o clasificar timeout local).
  - `speedia-router doctor` real detectó correctamente `SpeedIA-Desktop` en modo solo lectura (`llama-server 127.0.0.1:8080 (desktop)`), seleccionó `Wi-Fi 2 — 192.168.1.55 [default-route]` y `fe80::22eb:f8b:520b:e28b`, y excluyó `Loopback Pseudo-Interface 1` y las dos IPv6 públicas (`2806:...`).
  - En `cli_smoke.rs`, el test `doctor_and_discover_produce_structured_output_and_enforce_lan_guardrails` ejecuta `std::process::Command::output()` junto con los mocks `FakeLlamaServer`/`FakeOllama`, por lo que requiere `#[tokio::test(flavor = "multi_thread", worker_threads = 2)]` para no bloquear el runtime mientras los mocks responden.
- **Resultados verificados:**
  - `cargo fmt --all -- --check`: verde (`EXIT=0`).
  - `cargo clippy --workspace --all-targets -- -D warnings`: verde (`EXIT=0`).
  - `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`: verde (`EXIT=0`).
  - `cargo test --workspace`: **76 pruebas en verde** (20 en `speedia-router-protocol`, 15 en `speedia-router-core`, 18 unitarias + 8 `stage1_security.rs` + 1 `log_privacy.rs` + 5 `stage2_worker.rs` + 1 `stage2_log_privacy.rs` en `speedia-router-net`, 2 unitarias + 6 `cli_smoke.rs` en `speedia-router`).
  - `cargo audit`: 0 vulnerabilidades sobre 149 dependencias (1691 advisories).
  - `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok` (`EXIT=0`).
  - `speedia-router doctor`, `speedia-router doctor --json`, `speedia-router discover --no-mdns --json`, y `speedia-router worker --help`: todos `EXIT=0`.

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
- **Detección local de IP LAN sin internet en `pair listen` (Etapa 1):** reemplazada en Etapa 2 por `select_system_lan_interfaces()` (`lan_interfaces.rs`), que enumera interfaces reales filtrando adaptadores virtuales (WSL, Hyper-V, Docker, `veth`, VPN/túneles, loopback y WAN) y prioriza rutas por defecto RFC 1918 (cero paquetes enviados).
- **Límites de framing de inferencia (Etapa 2):** `MAX_INFERENCE_BODY_BYTES = 229_376` (224 KiB) y `MAX_INFERENCE_CHUNK_BYTES = 32_768` (32 KiB) garantizan que el JSON escapado de `WireMessage` quepa siempre dentro de `MAX_WIRE_FRAME_BYTES = 262_144`. `InferenceRequest::body_json` e `InferenceChunk::data` redactan su contenido como `"[REDACTED]"` en `Debug`.
- **Lectura tolerante de `SpeedIA-Desktop` (Etapa 2):** `DesktopReadOnlyPaths::load_snapshot_tolerant()` nunca crea, escribe ni pone en cuarentena archivos de Desktop; solo acepta URLs loopback (`127.0.0.1`, `[::1]`, `localhost`) de `engine.json` y valida `hw_profile.json` con el parser estricto v1.
- **Cancelación y *drain* del Worker (Etapa 2):** `MtlsSession::into_split()` habilita dúplex completo; `WireMessage::Cancel` o el cierre/revocación de la sesión abortan inmediatamente el socket TCP loopback (`conn_handle.abort()`). Al pausar (`SetPaused`), el Worker rechaza nuevas peticiones con `WireErrorCode::WorkerPaused` (`retryable: true`) mientras deja concluir ordenadamente las ya en vuelo.
- **Almacén de claves de agente y política `max_tokens` (Etapa 3):** `api_agents.json` persiste únicamente hashes SHA-256 verificados en tiempo constante (`subtle::ConstantTimeEq`), devuelve la clave `spdr-<slug>-<32-hex>` una sola vez en `AgentApiKey` (`Zeroizing`), trunca el slug en `key_prefix` a 16 chars para cumplir `7..=32`, y aplica *fail-closed* (`HTTP 503`) si está corrupto. `apply_agent_policy_to_chat_body` recorta `max_tokens` / `max_completion_tokens` al tope o fija `"max_tokens": cap` si el cliente no lo envió.
- **Clasificador monótono y afinidad (Etapa 3):** `RequestShape::from_chat_json` deriva una clave de conversación con SHA-256 con sal CSPRNG sobre el prefijo hasta el primer mensaje `user` sin retener texto. `AffinityTable` guarda además un *high-water mark* de peso (`Light < Heavy`) para impedir cualquier regresión incluso si un turno posterior omite `tools` o pide pocos tokens.
- **Semántica de *failover* vs corte mid-stream (Etapa 3):** `Coordinator` reintenta en el siguiente candidato ante errores, desconexión o timeout **antes** del primer chunk; una vez emitido el primer chunk SSE, si el Worker se corta se envía `event: error` (`upstream_disconnected`) y se cierra el stream limpiamente sin mezclar otro modelo a mitad de frase.
- **Aceptación TCP no bloqueante en mTLS y pairing (`C1`, Etapa 3A):** `MtlsServer` expone `accept_pending()` + `PendingMtlsHandshake::complete_handshake(self)` (y mantiene `accept_session()` respaldado por `JoinSet` concurrente); `PairingServer` despacha intentos acotados bajo `attempt_semaphore` en `JoinSet` y conserva `accept_one_attempt` ergonómico exigiendo `Send + 'static` en el callback SAS.
- **Autorización estricta de `PeerRole` (`C3` parcial, Etapa 3A):** `PairingConfig::allowed_peer_roles` usa por defecto `default_allowed_peer_roles` (`Worker` <-> `Coordinator`, vacío para `Observer`/`Controller`); `MtlsServer` y `connect_mtls` validan `peer_hello.role == peer.role`; y `WorkerAgent::serve_session` rechaza con `WireErrorCode::Unauthorized` / `NetError::Unauthorized` cualquier sesión cuyo rol no sea `PeerRole::Coordinator`.
- **Endurecimiento HTTP/1.1 de `OpenAiApiServer` (`R1`, Etapa 3A):** `header_read_timeout = 10s` con `TokioTimer`, `max_headers = 64`, `max_buf_size = 32 KiB` (con piso `8 KiB`) y `keep_alive = false` por defecto para liberar inmediatamente `conn_semaphore`.
- **Inventario no bloqueante y límite de concurrencia en `WorkerAgent` (`R4`, Etapa 3A):** todo `probe_inventory().await` corre en una tarea en segundo plano con `AbortTaskGuard` y `watch::channel` (disparable por `Notify` y timer); `resolve_target().await` corre dentro del `tokio::spawn` de inferencia; y `max_active_requests` (`8` por defecto) rechaza el exceso con `WireErrorCode::WorkerBusy` (`retryable: true`).
- **Quema de ventana manual tras rechazo SAS e higiene de secretos (`R7`, Etapa 3A):** `PairingStateMachine` bloquea confirmaciones SAS simultáneas (`sas_in_progress`), cierra/quema la ventana inmediatamente en rechazo SAS, `pair_join_manual` y `pair_join_cli_token` ejecutan `zeroize()` sobre los campos secretos tras enviarlos, y `pair_join_cli_token` valida caducidad antes de abrir TCP (tras `validate_connect_addr`).
- **Pre-validación de framing JSON-en-JSON y aislamiento en `writer_task` (`C2`, Etapa 3B):** `WireMessage::validate_framed_size` valida la longitud exacta del `WireMessage` ya escapado contra `MAX_WIRE_FRAME_BYTES` antes de encolar en `outbound_tx` (devolviendo `CoordinatorError::PayloadTooLarge` / HTTP `413`). Además, `writer_task` descarta errores `NetError::Protocol`/`FrameTooLarge` por frame sin cerrar la sesión mTLS y responde `WireErrorCode::PayloadTooLarge` al caller pendiente.
- **Autorización de rol y anti-spoofing de inventario en `Coordinator` (`C3`, Etapa 3B):** `register_remote_session` exige `PeerRole::Worker` tanto en el registro fijado como en `Hello`/`HelloAck`, y re-valida `PeerStore` al insertar el slot. `reader_task` descarta `InventoryUpdate` con `inv.node_id != reader_peer_id` y normaliza `Waiting.node_id`.
- **Prevención de *lost wakeup* en cola (`C4`, Etapa 3B):** `acquire_any_candidate` crea, pinea y llama `.enable()` sobre `queue_notify.notified()` antes de verificar `try_acquire_worker_slot`.
- **Revocación en vivo y reconexión concurrente acotada (`R2` + `O2`, Etapa 3B):** `Coordinator::revoke_peer` revoca en `PeerStore`, evicta el slot remoto y llama `RemoteWorkerLink::disconnect()` (abortando `reader_task`/`writer_task` y vaciando `pending`). `spawn_peer_connector` reconcilia revocaciones externas (y *fail-closed*) y reconecta Workers offline en un `JoinSet` acotado (`MAX_CONCURRENT_PEER_RECONNECTS = 8`), preservando métricas aprendidas e `in_flight_local` al reconectar.
- **Cancelación remota en `Drop` de `DispatchHandle` (`R3`, Etapa 3B):** `DispatchHandle::Remote` rastrea `completed: bool` y envía `CancelReason::ClientDisconnected` al soltarse si no finalizó limpiamente (cubriendo prefill y `stream: false`). Se llama `handle.unregister_only()` también en `StreamCommit::NonStreamBuffered`.
- **Promoción `Light → Heavy` con afinidad (`R5`, Etapa 3B):** `AffinityTable::high_water_weight` permite aplicar afinidad en `RoutingEngine::plan_chat` únicamente cuando `prev_weight == Some(weight)`, evitando quedar atrapado en el modelo rápido al escalar una conversación en modo `Balanced`.
- **Ciclo de vida sin ciclos `Arc` en `register_local_worker` (`R6`, Etapa 3B):** `register_local_worker` recibe `shutdown_rx`, retorna `JoinHandle<()>` y retiene solo `Weak<Coordinator>`, usando `WorkerAgent::inventory_refresh_interval()` (mín. `50 ms`).
- **Clamping completo de tokens (`R8`, Etapa 3B) y validación CLI en `run_serve` (`O3`, Etapa 3B):** `apply_agent_policy_to_chat_body` recorta `max_tokens`, `max_completion_tokens` y `n_predict` (sobrescribiendo floats, negativos y tipos no enteros con `cap`; `n_predict` solo no omite fijar `max_tokens: cap`), y `run_serve` ejecuta `cfg.validate()` tras aplicar los overrides de CLI (incluidos `--bind` cuando el puerto != 0, `--llama-port` y `--ollama-port`).
- **Separación de submódulos privados `cli/tests.rs` y `pairing/tls.rs` (`O1`, Etapa 3C):** se extrajeron las pruebas unitarias del CLI a `crates/speedia-router/src/cli/tests.rs` y los verificadores/builders TLS 1.3 de emparejamiento a `crates/speedia-router-net/src/pairing/tls.rs` para mantener `cli/mod.rs` (`368` líneas) y `pairing/mod.rs` (`213` líneas) compactos sin alterar la API pública.
- **Limpieza de `deny.toml` (`O4`, Etapa 3C):** se retiraron las 5 licencias `license-not-encountered` (`Apache-2.0 WITH LLVM-exception`, `Zlib`, `0BSD`, `CC0-1.0`, `MIT-0`), conservando `MIT`, `Apache-2.0`, `BSD-3-Clause`, `ISC`, `Unlicense`, `Unicode-3.0` y `MPL-2.0`.
- **Modo `both` en un solo proceso (Etapa 3):** `WorkerAgent::execute_local_inference` reutiliza la lógica exacta de pausa, `tools`, `in_flight`, `LoadingModel` y cancelación de `dispatch_inference`, evitando duplicar código entre Workers remotos y el Worker local del Equipo 1.
- **Fast-path binario `0x01` para `NetBenchBulk` (Etapa 4):** `NetBenchBulk.payload` transporta bytes crudos aleatorios incompresibles (`MAX_NET_BENCH_PAYLOAD_BYTES = 245_760`, chunks de `128_000` bytes) dentro de un frame etiquetado `0x01` en `mtls.rs` (`[0x01, id_len, bench_id, seq_be, payload...]`), dejando intactos todos los mensajes JSON (`{` = `0x7B`) y manteniendo `NETWORK_VERSION = "0.1.0"`. Evita la sobrecarga ~33% de base64 + JSON y mide el caudal real cifrado TLS 1.3 con honestidad.
- **Heartbeat pasivo `O2` sin ráfaga inicial (Etapa 4):** `spawn_link_heartbeat` retiene solo `Weak<Coordinator>`, consume el primer tick de `tokio::time::interval` antes de enviar `Ping`, pausa sondas y conteo de fallos mientras `bench_active == true`, y marca el nodo `Offline` tras `max_missed` respuestas perdidas (`3` por defecto, `interval = 5s`, `timeout = 3s`).
- **Métricas en vivo y regla anti-interferencia horaria (Etapa 4):** `MetricsRegistry` mantiene contadores agregados y `recent_activity` acotada (`64`) sin texto de prompts, respuestas ni secretos; `run_hourly_bench_cycle` verifica `hourly_net_bench` y `in_flight > 0`, registrando `SkippedBusy` sin emitir ningún frame de benchmark sobre el enlace cuando hay inferencia activa.
- **Separación modular Etapa 4:** lógica nueva distribuida en `speedia-router-core/src/{net_bench.rs,metrics.rs}`, `speedia-router-net/src/{heartbeat.rs,net_bench.rs}` y `speedia-router/src/cli/bench.rs`, con cableado mínimo en `coordinator.rs`, `worker.rs`, `info_status.rs` y `serve.rs`.
- **Pausa/reanudación en caliente sin alterar `PeerStatus` (Etapa 5):** `Coordinator::set_node_paused` pausa/reanuda Workers locales y remotos (`WireMessage::SetPaused(PauseControl { paused })`) manteniendo `PeerStatus::Active` en `paired_peers.json` para que `spawn_peer_connector` no expulse la sesión mTLS ni rompa el *drain* controlado.
- **Autenticación local endurecida y `local.token` (Etapa 5):** `LocalApiServer` (`crates/speedia-router-net/src/local_api/`) emite un token de arranque de un solo uso (`?t=` en RAM, nunca persistido ni logueado) intercambiado por cookie `speedia_router_sid` (`HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`) con `X-SpeedIA-Router-CSRF` devuelto vía `GET /api/v1/session`, más un archivo propietario `local.token` (`{"port","token"}`, eliminado en cierre limpio) usado por CLI `peers revoke` y futura app Tauri. Bloquea `Origin` / `Sec-Fetch-Site` del navegador en autenticación con token nativo y mitiga D41 rechazando `Host` != `127.0.0.1:<port>` y `Sec-Fetch-Site: cross-site|same-site`.
- **Activos oficiales SVG en Vite (`ui/`, Etapa 5):** alias `@brand` hacia `assets/brand/router` con `build.assetsInlineLimit: 0` para emitir los SVGs oficiales como recursos propios compatibes con CSP estricta (`img-src 'self' data:`) y sin URLs externas.
- **Embebido estático de UI sin lectura en runtime (`EmbeddedAsset` + `build.rs`, Etapa 6):** `crates/speedia-router/build.rs` recorre `ui/dist` ordenadamente omitiendo enlaces simbólicos (`symlink_metadata`, patrón D28), dotfiles y `.map`, generando `EMBEDDED_UI_ASSETS` con `include_bytes!`; `local_api/assets.rs` sirve los activos solo a sesiones con cookie válida, con cabeceras de seguridad completas y rechazando cualquier `..`/`\` o ruta no coincidente.
- **Lanzamiento explícito del panel `--open-panel` (Etapa 6):** `--open-panel` (en conflicto con `--no-ui`) valida estrictamente `http://127.0.0.1:<port>/?t=<hex>` antes de invocar `rundll32`/`open`/`xdg-open` y nunca escribe el token ni la URL completa en logs.
- **Rutas de Modo Avanzado con separación `observation`/`administration` (Etapa 6):** `local_api/advanced_routes.rs` expone `GET /api/v1/config` y `GET /api/v1/bench-net/history` (`observation`), `POST /api/v1/config/aliases` (rechaza alias reservados `auto`/`speedia/fast`/`speedia/heavy`), `POST /api/v1/config/network`, `PATCH /api/v1/agents/{id}` (distingue campo omitido vs `null`/vacío), `POST /api/v1/doctor` (valida `LanPolicy` antes de abrir sockets) y `POST /api/v1/session/bootstrap` (restringido exclusivamente a `AuthKind::NativeToken`, rechazando cookies de navegador con `403`).
- **Corrección de foco en `Dialog.tsx` (Etapa 6):** `useId()` para `aria-labelledby`/`aria-describedby`, trampa de foco `Tab`/`Shift+Tab`, restauración de foco al cerrar con `Escape` y referencia estable `onCloseRef` (`useEffect` solo sobre `[open]`) para impedir pérdida de foco al escribir en inputs dentro de modales.
- **Presupuestos de timeout por ruta y semáforo secundario `503` (`C1`, `R1`, Etapa 6A):** `route_timeout(path, write_timeout, remote_workers)` conserva `write_timeout` en rutas estándar, `None` en SSE, `>= 30 s` en `/api/v1/pairing/join`, `>= 100 s` en `/api/v1/pairing/confirm` y `90..=300 s` escalado en `/api/v1/bench-net/run`. Un `busy_semaphore` acotado (`DEFAULT_LOCAL_API_MAX_BUSY_CONNS = 16`) evita spawns ilimitados de respuestas `503` bajo saturación.
- **Exclusión mutua estricta `net_bench` vs inferencia (`C2`, Etapa 6A):** `Coordinator::try_acquire_worker_slot` devuelve `None` si `bench_active` (`Remote`) o `is_bench_active()` (`Local`) es verdadero, despertando `queue_notify.notify_waiters()` en `BenchGuard::drop`. En `WorkerAgent`, `bench_in_progress: Arc<AtomicBool>` coordinado con `SeqCst` junto a `in_flight` y `WorkerNetBenchSession` (con `Drop` automático) rechaza inferencias concurrentes con `WireErrorCode::WorkerBusy` (`retryable: true`) incluso desde una segunda sesión mTLS.
- **Persistencia *disk-first* (`C3`, Etapa 6A):** `persist_router_config_if_set` valida `cfg.validate()` y llama `save_router_config` antes de mutar `Coordinator::set_router_config`; `CoreError::NewerSchema` (`D18`) se mapea a `409 Conflict` (`config_newer_schema`).
- **Fallback seguro en `peers revoke` (`R3`, Etapa 6A):** `revoke_peer_via_local_api_or_fallback` mantiene propagación estricta de errores de dominio del demonio (`node_revoke_failed`/`invalid_node_id`), y ante `local.token` corrupto, obsoleto, `401`/`403`, timeout o fallo de transporte emite `[warn]` a `stderr` (preservando JSON puro en `stdout --json`) y revoca directamente en `paired_peers.json`.
- **Reconciliación viva de mDNS (`R4`, Etapa 6A):** `--no-mdns` pasa como `force_disable_mdns` sin sobrescribir `cfg.mdns_enabled`; `serve.rs` reconcilia `MdnsAnnouncer` en vivo vía `NetworkConfigHook` y `/api/v1/config/network` devuelve `restart_required` cuando requiere reinicio (p. ej. `--no-mdns` activo o fallo al reiniciar mDNS), mostrando aviso bilingüe en `LoadAndNetworkPanel`.
- **Envío/decodificación `NetBenchBulk` sin copias de 128 KiB (`R5`, Etapa 6A):** `OutboundWireFrame::SharedNetBenchBulk` (`Arc<str>`, `Arc<[u8]>`) + `frame_scratch` reutilizable en `mtls.rs` mantienen intacto el envío único para `FaultProxy::RateLimited`, y `decode_wire_message` usa `raw.drain(..header_len)` sin `.to_vec()`. `stage4_net_bench.rs` serializa los tests de caudal con `BENCH_THROUGHPUT_LOCK` preservando el umbral real de `800.0 Mbps` bajo `cargo test --workspace` paralelo.
- **Endurecimiento de `build.rs` (`R7`, Etapa 6A) y recetas/UI (`R2`, `R6`, `O2`–`O4`, Etapa 6A):** `build.rs` rechaza `ui/dist` symlink y aborta en `PROFILE == "release"` si falta `ui/dist/index.html` (salvo `SPEEDIA_ALLOW_EMPTY_UI=1`). `AddPcDialog` cancela `sasPending` (`approved: false`) al cerrar/desmontar (evitando duplicado tras aprobar); `recipes.ts` serializa `curl` con `JSON.stringify` y elimina `\r`/`\n`; los diálogos de revocación/borrado en `AgentsAndRecipesPanel` y `AliasesPanel` muestran `Alert` visible ante error sin cerrarse; `NodesSection` muestra etiqueta traducida específica para `skipped_busy`; y `--no-ui` declara `conflicts_with = "open_panel"` simétrico.
- **Descomposición estructural `O1` sin cambios de comportamiento (Etapa 6B):** `coordinator.rs` pasó a `coordinator/{mod,session,dispatch,bench}.rs` (con `#![deny(clippy::unwrap_used)]` y `WorkerBackend`/`WorkerSlot` privados al módulo); `local_api/routes.rs` extrajo `pairing_routes.rs`, `sse.rs` y `views.rs` (re-exportando `SanitizedAgentSummary` para no tocar `advanced_routes.rs`); y `AgentsAndRecipesPanel.tsx` extrajo `AgentFormDialog.tsx` y `AgentRecipesDialog.tsx` (manteniendo `<Dialog>` montado para restaurar foco al cerrar con `Escape` y reseteando estado de formulario/pestaña de forma síncrona al abrir).
- **Exclusión de instancia única *clean-room* para app Tauri (`InstanceLock::acquire_app` + `app_focus.signal`, Etapa 7):** reemplazó `tauri-plugin-single-instance 2.5.5` (que arrastraba `zbus 5.19.1` / `RUSTSEC-2026-0724` y 3 crates `unmaintained`). Usa namespaces separados para demonio (`Local\SpeedIA-Router-Instance-*` / `speedia-router.lock`) y app (`Local\SpeedIA-Router-App-*` / `speedia-router-app.lock`), permitiendo que `speedia-router-app` supervise a su propio hijo `speedia-router` sin bloquearse.
- **Control *headless* `--no-ui` sin puertos de Panel Web (`pause_control.json` + `runtime_state.json`, Etapa 7):** `serve --mode worker --no-ui` no enlaza `web_panel_port` ni crea `local.token`; `pause`/`resume`/`status [--watch]` sincronizan estado vivo con permisos solo-propietario y solo confían en `runtime_state.json` mientras `InstanceLock::is_held` sea verdadero.
- **Contención de procesos en `speedia-router-app` (`ContainedChild` + `--parent-stdin-watchdog`, Etapa 7):** Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) en Windows, grupo de procesos (`setpgid`) + `PR_SET_PDEATHSIG(SIGTERM)` en Linux y watchdog de EOF en `stdin` para salida limpia si el proceso padre muere abruptamente.
- **Empaquetado reproducible Windows con plantillas NSIS/WiX propias (`scripts/installers/`, Etapa 8):** `scripts/package-windows.ps1` compila `speedia-router` y `speedia-router-app` con `cargo build --release --locked` e invoca directamente `makensis.exe` (NSIS 3, `RequestExecutionLevel user`, selector `es`/`en`) y `candle.exe`/`light.exe` (WiX 3, `InstallScope="perUser"`, `UpgradeCode` fijo), sin depender de descargas en red ni de `cargo-tauri` global; simultáneamente `src-tauri/tauri.conf.json` mantiene los metadatos Tauri 2 completos (sin `externalBin` obligatorio en build para no romper `cargo test --workspace`).
- **Cancel-safety en `WorkerAgent::serve_session` y revocación en vivo reconciliada desde disco (Etapa 8):** `reader.recv_message_idle()` corre en un `reader_task` dedicado (`AbortTaskGuard`) sobre `mpsc::channel(64)` para evitar corrupción de frames TLS 1.3 ante eventos de `tokio::select!`; `PeerStore::reload_from_disk_if_changed()` + `InboundSessionTerminator` garantizan desconexión inmediata ante revocación CLI incluso en `worker --no-ui` y `mode = both`.

## Pendientes / Deuda técnica detectada

- Considerar en Etapa 3 o 4 aumentar ligeramente el timeout de conexión loopback en `doctor` (p. ej. `2.5–3 s` en Windows) para distinguir claramente `offline` (`WSAECONNREFUSED`) de `degraded` (timeout real).
- Nota de advertencia no bloqueante en `cargo deny check`: duplicados transitivos de `syn` (`2.0.119` y `3.0.10`), `windows-link` (`0.2.1` y `0.101.0`) y `windows-sys` (`0.61.2` y `0.101.0`, solo `warning`). Las 5 advertencias `license-not-encountered` fueron limpiadas en Etapa 3C.
- Cuando se autorice `git push`, verificar la ejecución remota de `.github/workflows/ci.yml` en GitHub Actions (`windows-latest`, `ubuntu-latest`, `macos-latest`).
