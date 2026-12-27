# SpeedIA Router — Etapa 7: App ligera Tauri 2 + bandeja y CLI `--no-ui`

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/design/SPEEDIA_DESIGN_SYSTEM.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** construir la **cáscara gráfica ligera opcional** (`src-tauri/`, binario `speedia-router-app`) para el Equipo 1 envolviendo exactamente la UI de Etapas 5–6 con ícono en bandeja del sistema, instancia única y supervisión limpia del demonio `speedia-router`, y validar el perfil **solo CLI (`--no-ui`)** para el Equipo 2 (Windows y Linux *headless*).

---

## Tareas

- [ ] **Scaffold de `src-tauri/` (`speedia-router-app`, Tauri 2):**
  - Añadir `src-tauri` al workspace Rust (`[lib] name = "speedia_router_app_lib"` para evitar colisiones `.lib`/`.pdb` en Windows con el binario `speedia-router-app`, lección verificada de `SpeedIA-Desktop`).
  - Generar los iconos oficiales de la app y de la bandeja (`.ico`, `.icns`, `.png` en escritorio; sin carpetas `android/`/`ios/`) directamente desde los SVGs oficiales de **`assets/brand/router/`** (`speedia-router-bg-light.svg` / `badge` para icono de app y `speedia-router-mono-*.svg` para bandeja).
  - **Regla de arquitectura estricta:** `src-tauri` **no** implementa lógica de red LAN, mTLS ni enrutamiento. Solo supervisa el proceso `speedia-router` y sirve la UI única (`../ui/dist`) conectada por `127.0.0.1` con autenticación local segura.
- [ ] **Supervisor del demonio e instancia única:**
  - Instancia única (`tauri-plugin-single-instance` en la app Tauri + `InstanceLock` con Mutex Win32 / `File::try_lock` en `speedia-router` para evitar dos Coordinadores pisándose archivos de estado).
  - Contención de procesos al lanzar `speedia-router` desde la app: **Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)** en Windows y grupo de procesos (`setpgid` + `PR_SET_PDEATHSIG` en Linux + `SIGTERM`/`SIGKILL` acotado) en Unix, garantizando cero procesos huérfanos si la app se cierra bruscamente.
  - Capacidades Tauri mínimas (principio de mínimo privilegio) y CSP estricta sin `'unsafe-inline'`.
- [ ] **Bandeja del sistema (`tray-icon`):**
  - Menú rápido en bandeja (sincronizado siempre en hilo secundario con guardia `exiting: AtomicBool` y `sync_lock`, heredando el patrón probado en `SpeedIA-Desktop`):
    - Estado actual (nodos activos / peticiones en vuelo).
    - Cambio rápido entre los **3 presets** (`Equilibrado`, `Máxima velocidad`, `Nodo preferido + respaldo`).
    - Acción rápida **«Pausar/Reanudar este nodo»** (cuando corre en modo `both`).
    - «Abrir ventana», «Abrir Panel Web en navegador» (genera enlace de un solo uso) y «Salir» (apagado ordenado del demonio).
  - Comportamiento claro al cerrar ventana: opción de minimizar a la bandeja indicando claramente en el tooltip que el Router sigue activo en segundo plano, o salir por completo.
- [ ] **Verificación completa del perfil Equipo 2 (solo CLI / `--no-ui`):**
  - Flujo terminal fluido para Equipo 2 (Windows y Linux *headless*):
    - `speedia-router serve --mode worker --no-ui` (cero ventana, cero servidor de Panel Web, consumo mínimo de RAM).
    - `speedia-router pair listen` (muestra código `XXXX-XXXX`, confirmación SAS interactiva y token de 1 línea para SSH).
    - `speedia-router status --watch` (monitor ligero en consola), `speedia-router pause` / `speedia-router resume`, `speedia-router doctor`.
  - Verificar que el crate binario `speedia-router` compila y pasa todos sus tests **sin requerir dependencias gráficas ni WebView** (habilitando builds Linux *headless* puros con `cargo build -p speedia-router`).
- [ ] **Actualizar CI (`.github/workflows/ci.yml`):**
  - Compilar `ui/dist` y verificar tanto el binario puro `speedia-router` como el workspace completo incluyendo `src-tauri` en Windows y Linux (y `cargo check` en macOS).

---

## Criterios de aceptación (verificables en CI y host)

1. `cargo build -p speedia-router` compila sin ninguna dependencia de Tauri/WebView/GTK (perfil ligero para Equipo 2 / Linux *headless*).
2. `speedia-router-app` compila y arranca en Windows mostrando la UI oficial con icono de `assets/brand/router/`, bandeja funcional y cierre limpio que detiene el demonio hijo sin dejar procesos huérfanos ni puertos abiertos.
3. **Prueba de exclusión de instancia única:** intentar abrir una segunda instancia sobre el mismo directorio de configuración enfoca/rechaza limpiamente sin corromper archivos de estado.
4. **Prueba de contención de proceso:** matar forzadamente el supervisor en test termina limpiamente el proceso hijo `speedia-router` (Job Object en Windows / grupo de procesos en Unix).
5. **Prueba CLI Equipo 2 (`--no-ui`):** `speedia-router serve --mode worker --no-ui` no abre ningún puerto de Panel Web y responde correctamente a `status`, `pause`, `resume` y `doctor`.
6. `npm run typecheck`, `npm run test`, `npm run build`, `npm audit`, `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 8.
