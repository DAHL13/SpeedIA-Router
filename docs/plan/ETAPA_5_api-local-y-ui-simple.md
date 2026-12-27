# SpeedIA Router — Etapa 5: API local endurecida (`hyper`) y UI Vista Simple

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, **`docs/design/SPEEDIA_DESIGN_SYSTEM.md`** y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** implementar el servidor local de administración/observación en `127.0.0.1` siguiendo el estándar endurecido de `SpeedIA-Desktop` (`hyper 1.x`), separando desde el día 1 los ámbitos **`observation`** y **`administration`**, y crear la base de la **UI única** (`ui/`, React 19 + TypeScript + Vite + Tailwind CSS v4) con la **Vista Simple** completa para el 70 % de usuarios.

---

## Tareas

- [ ] **Servidor HTTP/SSE local endurecido en `127.0.0.1` (`speedia-router-net`, `hyper 1.x`):**
  - Escucha **estrictamente en `127.0.0.1:<puerto>`** (desactivable con `--no-ui` para workers *headless*).
  - **Endurecimiento heredado de `SpeedIA-Desktop`:**
    - Token de acceso de un solo uso de 32 bytes generado en RAM (`?t=<token>`, jamás escrito a disco ni logs) → verificación en tiempo constante → `302 Found` a `/` retirando el token del historial + cookie `HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`.
    - Cabecera CSRF por sesión (`X-SpeedIA-Router-CSRF`) obligatoria en toda ruta mutante (`POST`/`PUT`/`DELETE`).
    - Validación estricta de `Host: 127.0.0.1:<port>`, `Origin: http://127.0.0.1:<port>` y `Sec-Fetch-Site: same-origin` (mitigación D41 por cookies compartidas entre puertos de `127.0.0.1`), cero cabeceras CORS, `Cache-Control: no-store`.
    - CSP estricta: `default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'none'; frame-ancestors 'none'`.
    - Límites de servidor: `Semaphore` de conexiones concurrentes (devuelve `503`), `max_header_size`, `max_headers`, `header_read_timeout`, timeout de escritura, límite de cuerpo `POST` (`Limited`), y bloqueo de 60 s tras 5 fallos de autenticación por minuto.
    - Rotación de token en caliente que invalida inmediatamente sesiones y streams SSE previos.
    - Soporte también para cliente local nativo (Tauri / CLI) mediante token local por instalación (`local.token` con permisos `0o600`/DACL NTFS) sin abrir paso a páginas web ajenas.
  - **Modularidad y hallazgos previos (Etapas 3A–3C):**
    - Mantén este servidor en su propio módulo dedicado (`crates/speedia-router-net/src/local_api.rs` o `local_api/`), sin engordar `coordinator.rs` ni `openai_api.rs`.
    - En `hyper 1.x`, configura `http1::Builder` con `.timer(TokioTimer::new())` (requerido para `header_read_timeout`) y `max_buf_size >= 8192`.
    - Reutiliza `Coordinator::revoke_peer` (Etapa 3B) en `POST /api/v1/nodes/{id}/revoke` y conecta `crates/speedia-router/src/cli/peers.rs` (`peers revoke`) con la API local usando `local.token` cuando haya un demonio activo.
  - **Separación explícita de permisos en la API (`/api/*`):**
    - **`observation` (solo lectura, sin texto de prompts):** `GET /api/v1/status`, `GET /api/v1/nodes`, `GET /api/v1/metrics`, `GET /api/v1/events` (SSE en vivo, cero sondeo ocioso cuando 0 clientes conectados).
    - **`administration` (mutaciones):** `POST /api/v1/config/preset`, `POST /api/v1/nodes/{id}/pause`, `POST /api/v1/nodes/{id}/resume`, `POST /api/v1/nodes/{id}/revoke`, `POST /api/v1/pairing/start`, `POST /api/v1/pairing/join`, `POST /api/v1/pairing/confirm`, `POST /api/v1/bench-net/run`, `GET/POST/DELETE /api/v1/agents/*` (y preparación de rutas de Modo Avanzado para Etapa 6).
- [ ] **Scaffold de la UI única (`ui/` — React 19 + TypeScript + Vite + Tailwind CSS v4):**
  - Implementar **exactamente** los tokens semánticos de `docs/design/SPEEDIA_DESIGN_SYSTEM.md`:
    - Paleta **Petróleo & Cian** (`#0f5f73` claro / `#5cc8d7` oscuro) sobre lienzo Zinc (`#fafafa` / `#09090b`).
    - Tema claro y oscuro nativo con `speedia-theme` sin FOUC (`theme-init.js` externo en `public/`, cero scripts inline).
    - Primitivas estilo **coss ui** (`Frame`, `FrameHeader`, `FramePanel`, `Button`, `Badge`, `Alert`, `Dialog`, `Empty`, `SegmentedControl`), cero estilos `style="..."` inline y cero recursos externos/CDNs.
  - Integrar los **activos oficiales de marca** desde `assets/brand/router/` (`speedia-router-lockup-{light,dark}.svg` en cabecera y `speedia-router-transparent-{light,dark}.svg` en estados vacíos/tarjetas).
  - Configurar `i18next` + `react-i18next` con soporte `es` (por defecto) y `en` desde el primer componente (sin textos fijos en componentes).
- [ ] **Vista Simple completa (70 % principiantes):**
  - **Cabecera limpia:** logo `SpeedIA Router`, estado del servicio (`127.0.0.1`), conmutador de tema claro/oscuro, selector `es`/`en` y **Switch «Modo Avanzado»** (apagado por defecto; en Etapa 5 muestra estado/ancla limpia que se completa en Etapa 6).
  - **Tarjeta de dirección local:** muestra `http://127.0.0.1:<puerto>/v1` con botón de copiar de 1 clic y feedback accesible (`data-copy-state`).
  - **Selector de los 3 presets en lenguaje claro:** `Equilibrado` *(por defecto)*, `Máxima velocidad` y `Nodo preferido + respaldo` (selector de nodo cuando se elige el tercero).
  - **Tarjetas de nodos conectados:** estado semáforo accesible (color + icono geométrico + texto), modelos disponibles, latencia `RTT`, último veredicto de red, botón de 1 clic **«Pausar nodo» / «Reanudar»** y acción «Desvincular / Revocar» con confirmación.
  - **Flujo guiado «Añadir otra PC» (`Dialog`):** muestra equipos detectados por mDNS (con opción de IP manual), guía de 2 líneas de Firewall de Windows (*solo Red Privada*), entrada del código manual `K7P4-M9X2` y pantalla obligatoria de confirmación del código corto TLS anti-MITM (más pestaña «Pegar token CLI» para Equipo 2).
  - **Botón «Medir mi red»:** lanza `POST /api/v1/bench-net/run` y muestra el veredicto Verde/Amarillo/Rojo en lenguaje humano claro.
- [ ] **Actualizar CI y Dependabot:** añadir job `UI Typecheck, Test & Build` en `.github/workflows/ci.yml` (`npm ci`, `npm run typecheck`, `npm run test`, `npm run build`, `npm audit --audit-level=moderate`) y la entrada `package-ecosystem: "npm"` (`directory: "/ui"`) en `.github/dependabot.yml`.

---

## Criterios de aceptación (verificables en CI)

1. **Pruebas de seguridad del servidor local `hyper` (en `cargo test --workspace`):**
   - El token `?t=<token>` funciona una sola vez, devuelve `302 Found` a `/` y emite cookie `HttpOnly; SameSite=Strict`.
   - Un segundo uso del mismo token es rechazado (`401`/`403`).
   - Peticiones con `Host` distinto de `127.0.0.1:<port>`, `Origin` ajeno, `Sec-Fetch-Site: cross-site` o sin `X-SpeedIA-Router-CSRF` en `POST` son rechazadas (`403`).
   - 5 intentos fallidos disparan lockout de 60 s; rotar el token invalida sesiones y SSE abiertos inmediatamente.
   - Una sesión con ámbito `observation` puede consultar `GET /api/v1/status` y `/api/v1/metrics`, pero recibe `403 Forbidden` en cualquier ruta `administration`.
   - Todas las respuestas llevan `Cache-Control: no-store`, CSP estricta y cero cabeceras `Access-Control-Allow-Origin`.
2. **Pruebas UI (`vitest` + `@testing-library/react`):**
   - Renderizado de Vista Simple, cambio de los 3 presets, flujo de diálogo «Añadir otra PC», pausar/reanudar nodo y veredicto de red.
   - Verificación automatizada de **cero atributos `style=` inline** en el HTML/build generado y cero enlaces a CDNs externos.
3. `npm run typecheck`, `npm run test`, `npm run build`, `npm audit --audit-level=moderate`, `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 6.
