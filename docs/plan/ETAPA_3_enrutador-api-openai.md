# SpeedIA Router — Etapa 3: Coordinador, enrutamiento inteligente y API compatible con OpenAI

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` (Secciones 5, 6 y 8) y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** construir el cerebro del **Coordinador**: política de enrutamiento (3 presets, clasificador monótono de peso, afinidad de conversación, soporte consciente de `tools`, *failover*, colas acotadas y alias/`fallback-chain`), el servidor compatible con OpenAI en `127.0.0.1` con claves por agente y tope `max_tokens`, y el **simulador determinista de fallos de red en CI**.

---

## Tareas

- [ ] **Motor puro de enrutamiento en `speedia-router-core`:**
  - **Clasificador puro de peso (`Light` vs `Heavy`):** evalúa forma sin almacenar texto (`tools`/`tool_choice` → `Heavy`, `max_tokens` muy corto sin `tools` → `Light`, longitud total en caracteres / bloques de código / cantidad de mensajes → `Heavy`), **estrictamente monótono** conforme crece una conversación.
  - **Afinidad de conversación:** deriva un identificador efímero en memoria (hash del prefijo de mensajes, con TTL acotado y sin texto guardado) para mantener la conversación en el mismo nodo/modelo mientras esté sano y disponible.
  - **Los 3 presets de Vista Simple:**
    1. `Equilibrado` *(por defecto)*: `Light` → nodo/modelo rápido disponible; `Heavy` → nodo/modelo más capaz; afinidad + *failover*.
    2. `Máxima velocidad`: menor `RTT` + mejor `TTFT`/`tok/s` medido entre nodos listos.
    3. `Nodo preferido + respaldo`: fija un nodo principal y solo desvía a respaldo cuando está saturado, pausado o caído.
  - **Alias y reglas de Modo Avanzado:**
    - Alias integrados en `/v1/models`: `auto`, `speedia/fast`, `speedia/heavy`.
    - Alias personalizados del usuario con `fallback-chain` ordenada (ej. `coding -> [PC-GPU:qwen3-14b, Laptop:qwen3-4b]`).
  - **Consciente de `tools`:** nunca enrutar una petición con `tools`/`tool_choice` (distinto de `"none"`) a un modelo/nodo sin soporte de herramientas; devolver `400 Bad Request` descriptivo si ningún nodo disponible soporta `tools`.
  - **Colas y saturación:** `max_in_flight = 1` por defecto por Worker (configurable en Modo Avanzado), detección de saturación por concurrencia o `TTFT` alto, cola acotada con rechazo claro (`429`/`503` `busy`), y eventos estructurados `Waiting` (*en cola*, *cargando modelo*, *failover a respaldo*).
- [ ] **Gestión de claves locales por agente (`api_agents.json`):**
  - Crear, renombrar, revocar y borrar agentes (`spdr-<slug>-<random>`, guardado únicamente como hash SHA-256 y comparado en tiempo constante).
  - Tope opcional de `max_tokens` por agente (si la app pide más que el tope, recortar de forma segura o aplicar el límite) y modelo fijo opcional por agente.
  - **Fail-closed** si `api_agents.json` está corrupto.
- [ ] **Servidor API compatible con OpenAI en `127.0.0.1` (`speedia-router-net` con `hyper 1.x`):**
  - Escucha **estrictamente en `127.0.0.1:<puerto>`** (puerto configurable, por defecto ej. `4667` o libre documentado).
  - Validación de `Host` loopback (anti DNS-rebinding), límites de tamaño de petición, timeouts y sin cabeceras CORS abiertas por defecto.
  - Endpoints:
    - `GET /v1/models` (lista modelos reales disponibles en nodos activos + alias `auto`, `speedia/fast`, `speedia/heavy` y personalizados).
    - `POST /v1/chat/completions` (respuesta normal y streaming SSE `data: ...` + `[DONE]`, `tools` / `tool_choice` passthrough completo, propagación de cancelación al Worker).
    - `POST /v1/embeddings` (enrutado al mejor nodo que declare embeddings; `501`/`404` limpio si ninguno ofrece embeddings).
  - **Semántica de *failover*:**
    - Si el Worker seleccionado falla o se desconecta **antes del primer token**, el Coordinador reintenta automáticamente en el siguiente candidato válido sin error visible para el cliente.
    - Si el Worker cae **a mitad de streaming SSE**, el Coordinador emite un error limpio y cierra el stream (sin mezclar texto de otro modelo a media frase y sin colgar al cliente).
- [ ] **Modo `both` en el binario `speedia-router`:**
  - Un solo proceso en Equipo 1 puede actuar como Coordinador + Worker local simultáneamente (hablando con sus propios motores en `127.0.0.1` y con Workers remotos por mTLS).
  - Subcomandos CLI: `speedia-router serve --mode coordinator|worker|both`, `speedia-router agents {create|list|rename|revoke|delete}`, `speedia-router status`.
- [ ] **Laboratorio determinista con proxy inyector de fallos (`tests/fixtures/`):**
  - Proxy TCP local configurable en tests que inyecta: latencia fija, *jitter*, corte antes del primer token, corte a mitad de stream SSE y nodo colgado (timeout), con relojes/semillas deterministas.

---

## Criterios de aceptación (verificables en CI)

1. **Tests unitarios de `speedia-router-core`:**
   - Monotonicidad del clasificador (una conversación que crece jamás regresa de `Heavy` a `Light`).
   - Los 3 presets (`Equilibrado`, `Máxima velocidad`, `Nodo preferido + respaldo`), afinidad de conversación, `fallback-chain`, saturación y rechazo de `tools` cuando ningún modelo los soporta.
2. **Pruebas herméticas multi-nodo (1 Coordinador + 2 Workers simulados con `fake_llama_server` y `fake_ollama`):**
   - `GET /v1/models` devuelve modelos reales + alias.
   - `POST /v1/chat/completions` (streaming y no streaming) y `POST /v1/embeddings` funcionan extremo a extremo.
   - **Failover transparente:** el proxy corta el Worker 1 antes del primer token → el Coordinador conmuta al Worker 2 y entrega la respuesta completa.
   - **Corte a mitad de stream:** el proxy corta el Worker 1 tras 3 tokens → el Coordinador cierra el stream SSE limpiamente con error explícito (sin hang).
   - **Cancelación cliente:** el cliente cierra el socket a mitad de SSE → el Worker cancela inmediatamente el upstream en `fake_llama_server`.
   - **Tope `max_tokens` y claves de agente:** una clave revocada devuelve `401`; una petición que pide `max_tokens: 32768` con agente topado a `1024` llega al Worker con `1024`; `api_agents.json` corrupto cierra el acceso (*fail-closed*).
   - **Privacidad en logs:** tras varias sesiones de chat con un texto centinela y clave centinela, ninguno aparece en logs.
3. `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo test --workspace`, `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 4.
