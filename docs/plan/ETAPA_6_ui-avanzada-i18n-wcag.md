# SpeedIA Router — Etapa 6: Modo Avanzado, i18n completo, WCAG AA y Panel Web embebido

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, **`docs/design/SPEEDIA_DESIGN_SYSTEM.md`** y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** completar el **Switch «Modo Avanzado»** para el 30 % entusiasta, cerrar la paridad bilingüe `es`/`en` y accesibilidad **WCAG 2.1 AA (`axe-core`)**, e incrustar el bundle compilado de `ui/dist` dentro del binario `speedia-router` mediante `build.rs` para ofrecer un **Panel Web local autocontenido sin dependencias en disco**.

---

## Tareas

- [ ] **Completar el Switch «Modo Avanzado» en la UI (`ui/`):**
  - Apagado por defecto; persiste preferencia en `router_config.json` (`advanced_mode`).
  - Al activarlo, despliega de forma limpia (con `Frame` / `FramePanel` y `<details>` donde corresponda, sin saturar la Vista Simple):
    1. **Alias y reglas manuales (`fallback-chain`):** editor para ver los alias integrados (`auto`, `speedia/fast`, `speedia/heavy`) y crear/editar/borrar alias personalizados mapeados a una lista ordenada de `nodo:modelo`, indicando soporte de `tools`.
    2. **Claves de aplicaciones y recetas copiables («+ App / Agente»):**
       - Crear clave local (`spdr-<nombre>-…`, mostrada una sola vez al crear), renombrar, revocar y borrar con confirmación.
       - Configurar **tope opcional de `max_tokens`** y modelo fijo opcional por app.
       - Botón **«Copiar configuración»** con pestañas listas para pegar (incluyendo topes seguros de `max_tokens` para GPUs de 8 GB): **`OpenCode` (JSON)**, **`VS Code + Continue` (YAML)**, **`Cline / Roo Code`**, **`Open WebUI`** y **`Genérico`**.
    3. **Control de carga y red:** ajuste de `max_in_flight` por nodo (por defecto `1`), selector de interfaz LAN física (mostrando adaptadores virtuales filtrados), toggle de mDNS y el **interruptor opcional «Medición automática de red cada hora»** (apagado por defecto, con nota clara de que se salta si hay inferencia activa) más vista del historial de `net_bench_history.json`.
    4. **Observabilidad en vivo (cero texto de prompts):** tabla técnica accesible (`<caption class="sr-only">`, `scope="col"`) con `RTT`, `TTFT`, `tok/s`, peticiones en vuelo, cola, estado `Waiting` actual y contadores por app.
    5. **Botón de diagnóstico de red/firewall (`doctor`):** muestra en UI la comprobación de puertos loopback (`llama-server`, `ollama`) y prueba de alcanzabilidad de un nodo LAN.
- [ ] **Panel Web autocontenido embebido en `speedia-router` (`build.rs`):**
  - Incrustar `ui/dist` en tiempo de compilación en `crates/speedia-router/build.rs` (`EMBEDDED_UI_ASSETS`), omitiendo enlaces simbólicos y sin leer nunca archivos del sistema en tiempo de ejecución (patrón D28 de `SpeedIA-Desktop`).
  - Modo `--no-ui` verificado: cuando se pasa `--no-ui`, el binario no levanta el servidor del Panel Web ni reserva ese puerto (ideal para Equipo 2).
  - En modo escritorio sin Tauri (solo binario), opción `--open-panel` que abre la URL de un solo uso `http://127.0.0.1:<port>/?t=<token>` en el navegador predeterminado del sistema (siempre bajo consentimiento o invocación explícita).
- [ ] **Localización completa `es`/`en` y formato determinista:**
  - Paridad 100 % de claves entre `es` y `en` (incluidos mensajes de error, motivos de veredicto de red, avisos de firewall y etiquetas ARIA).
  - Formato determinista de números técnicos (`16,5 ms` / `850 Mbps` en `es`; `16.5 ms` / `850 Mbps` en `en`, `~` para estimaciones) conforme a §3.3 de `SPEEDIA_DESIGN_SYSTEM.md`.
- [ ] **Auditoría de accesibilidad WCAG 2.1 AA:**
  - Añadir **`axe-core`** en `ui/package.json` (`devDependencies`, mismo patrón que `SpeedIA-Desktop` manteniendo `npm audit` en 0) y pruebas automatizadas de accesibilidad cubriendo Vista Simple, Modo Avanzado, modales (`Dialog`) y tema claro/oscuro.
  - Verificar navegación por teclado completa (`Tab`, `Escape` en modales devolviendo foco al trigger, `aria-live="polite"` en copiado/cambios de tema, sin scroll horizontal a `375px` y `prefers-reduced-motion`).
  - Actualizar `.github/workflows/ci.yml` para compilar `ui/dist` antes de `cargo clippy`/`cargo test`/`cargo build` del workspace Rust.

---

## Criterios de aceptación (verificables en CI)

1. **Panel Web embebido funcional:** `speedia-router` sirve la UI completa desde memoria (`EMBEDDED_UI_ASSETS`) sin depender de `ui/dist` en el directorio de ejecución, y `--no-ui` desactiva completamente el listener del panel.
2. **Pruebas UI (`vitest` + `@testing-library/react` + `axe-core`):**
   - **0 violaciones WCAG 2.1 AA** reportadas por `axe-core` en Vista Simple, Modo Avanzado y diálogo de emparejamiento/creación de clave.
   - Test de paridad exacta de claves `es`/`en` (ninguna clave faltante ni sobrante) y sincronización de `document.documentElement.lang`.
   - Tests de flujo completo del Modo Avanzado: alta/revocación de clave con `max_tokens`, generación de recetas `OpenCode`/`Continue`/`Open WebUI`, creación de `fallback-chain`, toggle de medición horaria y visualización de historial de red.
   - Verificación de contraste matemático de tokens CSS y cero estilos inline.
3. **Pruebas de integración Rust ↔ UI:** el endpoint `/api/v1/*` persiste y refleja todos los cambios de Modo Avanzado atómicamente con validación estricta en servidor (nunca confiando solo en la UI).
4. `npm run typecheck`, `npm run test`, `npm run build`, `npm audit --audit-level=moderate`, `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 7.
