# SpeedIA Router — Etapa 8: Auditoría integral, empaquetado multiplataforma y MVP `v0.1.0`

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** ejecutar una auditoría adversarial completa de seguridad LAN, concurrencia, privacidad y licencias antes de publicar, construir los scripts de empaquetado reproducibles y el workflow `release.yml` endurecido, redactar la documentación final bilingüe + guía de pruebas reales en 2 PCs, y dejar listo el **MVP `v0.1.0`**.

---

## Tareas

- [ ] **Auditoría adversarial de seguridad LAN y frontera local (corregir todo hallazgo crítico/alto/medio antes de cerrar):**
  - Revisar de extremo a extremo todas las invariantes de la Sección 5 de `00_CONTEXTO_ROUTER.md`:
    - `llama.cpp` y `Ollama` estrictamente en `127.0.0.1` en todas las rutas.
    - Filtro LAN privada en sockets entrantes y salientes (incluyendo direcciones IPv4-mapped IPv6 tipo `::ffff:8.8.8.8` y direcciones de enlace/multicast).
    - Emparejamiento dual: expiración 120 s, lockout tras 5 fallos, resistencia a MITM (TLS exporter SAS + pinning), no reutilización de tokens CLI, comparación en tiempo constante (`subtle`).
    - Panel Web `hyper` y API `/v1/*`: DNS rebinding (`Host`), CSRF (`Origin`, `Sec-Fetch-Site`, `X-SpeedIA-Router-CSRF`), D41 (cookies en `127.0.0.1`), cero CORS, CSP estricta sin inline, límites de tamaño/conexiones/timeouts, rotación de token, *fail-closed* con `paired_peers.json` y `api_agents.json` corruptos.
    - Privacidad: auditoría automatizada de logs, mensajes de error y archivos persistentes confirmando **cero prompts, respuestas, claves, tokens, códigos PIN o rutas locales innecesarias**.
    - Concurrencia y estabilidad: cancelación bajo carga concurrente, reconexión tras caída repetida de Worker, sin deadlocks ni locks sostenidos a través de `.await`.
- [ ] **Auditoría de licencias y cadena de suministro:**
  - Ejecutar `cargo deny check`, `cargo audit` y `npm audit --audit-level=moderate` (0 vulnerabilidades, 0 licencias GPL/AGPL).
  - Generar **`THIRD_PARTY_LICENSES.txt`** desde `cargo metadata --locked` (y licencias de producción UI si se embeben), incluyéndolo en todos los artefactos empaquetados (instaladores y ZIP/tarball portables).
- [ ] **Scripts de empaquetado reproducibles (`scripts/`):**
  - `scripts/package-windows.ps1`: genera en `dist/release/`:
    - Instalador Windows x64 NSIS (`SpeedIA-Router-0.1.0-windows-x64-setup.exe`, instalación por usuario sin admin, selector `es`/`en`) y `.msi` (WiX) para la App (`speedia-router-app` + `speedia-router`).
    - Paquete portable completo (`SpeedIA-Router-0.1.0-windows-x64-portable.zip` con `portable.flag`).
    - Paquete ligero solo CLI para Equipo 2 (`SpeedIA-Router-0.1.0-windows-x64-cli.zip` con `speedia-router.exe` + `LICENSE` + `THIRD_PARTY_LICENSES.txt`).
    - `SHA256SUMS.txt` con terminaciones LF y verificación inmediata de todos los hashes.
  - `scripts/package-linux.sh`: genera `SpeedIA-Router-0.1.0-linux-x86_64-cli.tar.gz` (binario ligero `speedia-router` para workers *headless* / servidores caseros) + `SHA256SUMS-linux.txt` (y paquete de escritorio si se valida en runner Linux).
- [ ] **Workflow de release endurecido (`.github/workflows/release.yml`):**
  - `permissions: {}` global; jobs de empaquetado con `contents: read` (checkout por tag verificado contra `Cargo.toml` / `tauri.conf.json`); job `publish-release` separado con `contents: write`, sin `--clobber` ni interpolación insegura en shell, acciones fijadas por SHA de 40 caracteres y fusión/verificación `sha256sum -c SHA256SUMS.txt`.
- [ ] **Documentación final bilingüe de usuario y pruebas reales:**
  - Completar `README.md` y `README.es.md` (qué hace realmente SpeedIA Router sin humo, instalación en Equipo 1 vs Equipo 2, enlaces de descarga/verificación `SHA256SUMS.txt` hacia `https://github.com/DAHL13/SpeedIA-Router/releases`, aviso honesto de SmartScreen y recetas de conexión para `OpenCode`/`Continue`/`Cline`/`Open WebUI`).
  - Completar `SECURITY.md` con el modelo de amenazas LAN definitivo y enlace de reporte privado de vulnerabilidades en `https://github.com/DAHL13/SpeedIA-Router/security/advisories/new`.
  - Redactar **`docs/manual-testing.md`**: guía paso a paso para validar en **2 PCs reales** (Wi-Fi y cable Ethernet) el emparejamiento visual + CLI, inferencia streaming + cancelación + *failover* al apagar Equipo 2, pausa de nodo, Firewall de Windows y test `bench-net`.
- [ ] **Preparación limpia de `v0.1.0` (sin crear tag ni hacer push sin instrucción explícita):**
  - Dejar versiones sincronizadas en `0.1.0`, `CHANGELOG.md` completo, artefactos locales verificados en `dist/release/` (gitignored) y reporte de auditoría archivado en `docs/audit/AUDITORIA_MVP_v0.1.0.md`.

---

## Criterios de aceptación (verificables en CI y host)

1. **Reporte de auditoría (`docs/audit/AUDITORIA_MVP_v0.1.0.md`)** con 0 hallazgos críticos, altos o medios sin resolver, y tests de regresión en CI para cada escenario verificado (incluido IPv4-mapped IPv6, MITM, DNS rebinding, CSRF, *fail-closed* y cero fugas en logs).
2. `scripts/package-windows.ps1` genera limpiamente los artefactos Windows x64 (`setup.exe`, `.msi`, `-portable.zip`, `-cli.zip`, `SHA256SUMS.txt`), todos los hashes verifican contra `SHA256SUMS.txt`, y el ZIP portable arranca y cierra limpiamente en una carpeta temporal aislada.
3. `THIRD_PARTY_LICENSES.txt` existe, está sincronizado con `Cargo.lock` y figura dentro de todos los paquetes generados.
4. Toda la suite de calidad pasa en verde: `npm run typecheck`, `npm run test` (incluido `axe-core`), `npm run build`, `npm audit --audit-level=moderate`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used`, `cargo test --workspace`, `cargo deny check` y `cargo audit`.
5. `.github/workflows/ci.yml` y `.github/workflows/release.yml` validados sin vulnerabilidades de permisos ni acciones sin SHA de 40 caracteres.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits (NO crear tag `v0.1.0` ni hacer `git push` sin confirmación explícita del usuario).
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. Las Etapas 9 y 10 son Post-MVP y solo se inician bajo aprobación explícita.
