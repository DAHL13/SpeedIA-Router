# SpeedIA Router — Etapa 2: Agente Worker (`llama.cpp` + `Ollama`) y descubrimiento LAN

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** implementar el agente **Worker** que conecta de forma pasiva y segura a `llama-server` y `ollama serve` en `127.0.0.1`, lee opcionalmente metadatos de `SpeedIA-Desktop`, soporta «Pausar nodo» y añade descubrimiento LAN por **mDNS filtrando adaptadores virtuales** más respaldo por IP manual y diagnóstico de firewall.

---

## Tareas

- [ ] **Conectores de motores locales estrictamente en `127.0.0.1` (`speedia-router-net`):**
  - Validar siempre que el destino del motor sea `127.0.0.1` (jamás abrir ni reenviar a direcciones externas).
  - **Adaptador `llama-server`** (puerto por defecto `8080`, configurable):
    - Sondeo de salud (`/health`), descubrimiento de modelo activo (`/v1/models` o `/props`), lectura de slots (`/slots` si existe) y reenvío streaming SSE a `/v1/chat/completions` y `/v1/embeddings`.
  - **Adaptador `ollama serve`** (puerto por defecto `11434`, configurable):
    - Sondeo de modelos instalados (`/api/tags`) y modelos actualmente cargados en memoria (`/api/ps`), más reenvío streaming a `/v1/chat/completions` y `/v1/embeddings` (compatible con carga bajo demanda nativa de Ollama).
  - **Propagación de cancelación real:** cuando el Coordinador cancela una petición mTLS, el Worker aborta inmediatamente la conexión HTTP loopback hacia `llama-server`/`ollama` para liberar VRAM/slots al instante.
  - **Capacidades declaradas por modelo:** identificar o permitir configurar soporte de `tools` (y longitud de contexto si el motor la anuncia) para que el Coordinador no envíe `tools` a modelos incompatibles.
  - **Prohibición explícita:** el Worker NO inicia, detiene ni modifica procesos de `llama-server`/`ollama`, ni escribe en archivos de `SpeedIA-Desktop`.
- [ ] **Integración de solo lectura con `SpeedIA-Desktop`:**
  - Leer de forma opcional y tolerante a ausencia el `engine.json` de `SpeedIA-Desktop` (para detectar automáticamente puertos locales configurados) y un archivo `speedia-hw-profile` v1 local si existe (validado con el parser estricto de Etapa 0, máx. 4 KB, sin PII).
  - Sin detección automática de batería (Decisión `R8`: se asume AC).
- [ ] **Protocolo Worker ↔ Coordinador sobre mTLS:**
  - Anuncio de inventario del Worker (motores detectados, modelos listos/disponibles, soporte de `tools`, estado `ready`/`loading`/`paused`/`degraded`, resumen opcional `speedia-hw-profile` v1, peticiones en vuelo).
  - Comando lógico **«Pausar nodo»** (`pause` / `resume`, ejecutable localmente en el Worker y sincronizado al Coordinador): mientras está pausado, el Worker no acepta nuevas peticiones pero deja terminar ordenadamente las ya en vuelo (*graceful drain*).
- [ ] **Descubrimiento LAN (mDNS) con filtro de adaptadores virtuales + respaldo manual:**
  - Anunciar y descubrir presencia mediante mDNS/DNS-SD (`_speedia-router._tcp.local.`) con `node_id` corto, `display_name` sanitizado, puerto y `NETWORK_VERSION` — **solo presencia, cero confianza automática**.
  - **Lección de Windows (WSL / Hyper-V / Docker):** enumerar interfaces de red reales y priorizar la(s) interfaz(ces) LAN privada(s) física(s) asociadas a la ruta por defecto, filtrando adaptadores virtuales/loopback (vEthernet WSL/Hyper-V, Docker, túneles) y permitiendo fijar una interfaz concreta por configuración.
  - Soporte completo para desactivar mDNS (`--no-mdns` / configuración) y conectar siempre por **`IP:puerto` manual**.
  - **Diagnóstico de firewall/alcanzabilidad:** comando `speedia-router doctor` (y función reutilizable por la UI) que comprueba si los puertos locales de `llama-server`/`ollama` responden en `127.0.0.1`, lista la interfaz LAN elegida y prueba alcanzabilidad TCP hacia un par indicado devolviendo diagnóstico claro en caso de bloqueo de Firewall de Windows (*Red Privada vs. Red Pública*).
- [ ] **Mocks deterministas iniciales en `tests/fixtures/`:**
  - `fake_llama_server` (loopback HTTP con `/health`, `/v1/models`, `/v1/chat/completions` streaming SSE + detección observable de cancelación + `tools`).
  - `fake_ollama` (loopback HTTP con `/api/tags`, `/api/ps`, `/v1/chat/completions` + simulación de carga lenta + `/v1/embeddings`).

---

## Criterios de aceptación (verificables en CI)

1. Un Worker en loopback descubre y sirve peticiones streaming SSE desde `fake_llama_server` y `fake_ollama` a través del enlace mTLS de Etapa 1.
2. **Cancelación real verificada:** abortar el stream desde el Coordinador hace que `fake_llama_server` registre la desconexión inmediata (sin esperar a completar los tokens restantes).
3. **Pausar nodo (*drain*):** pausar el Worker deja terminar una petición ya en vuelo y rechaza nuevas peticiones con estado `paused` hasta reanudar.
4. **Integración `SpeedIA-Desktop`:** con un directorio temporal simulando Desktop (`engine.json` + `speedia-hw-profile` v1), el Worker detecta puertos y hardware sin modificar ningún archivo; si faltan o están corruptos, arranca normal sin fallar.
5. **Filtro de adaptadores virtuales:** pruebas unitarias verifican que interfaces simuladas de WSL/Hyper-V/Docker/loopback quedan descartadas frente a una LAN `192.168.1.x` física, y el modo `--no-mdns` funciona completamente por IP manual.
6. `speedia-router doctor` ejecuta limpiamente y produce salida estructurada (texto y `--json`).
7. `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 3.
