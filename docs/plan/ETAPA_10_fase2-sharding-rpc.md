# SpeedIA Router — Etapa 10 (Fase 2 experimental — Modo B): Túnel mTLS sobre `llama.cpp rpc-server`

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` (Secciones 1.2, 5 y 6.3) y `docs/plan/PROGRESO.md`. Esta etapa es **Fase 2 experimental** (requiere Etapas 0–8 completadas y confirmación explícita del usuario). Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** permitir que usuarios entusiastas (30 %) **sumen la VRAM/RAM de 2 o más PCs en LAN para correr un único modelo gigante que no cabe en ninguna máquina sola**, encapsulando **`llama.cpp rpc-server`** obligatoriamente dentro de un **túnel mTLS autenticado y cifrado** (jamás exponiendo `rpc-server` crudo en la LAN), condicionado por defecto al veredicto **Verde** del medidor de red de Etapa 4 y con advertencia honesta de velocidad esperada.

---

## Principios irrenunciables de esta etapa («medir, no vender humo»)

1. **`rpc-server` NUNCA escucha en la LAN:** en cada Worker participante, `rpc-server` de `llama.cpp` se limita estrictamente a **`127.0.0.1:<puerto_efímero>`**. El único extremo visible en la LAN es el túnel mTLS de `speedia-router` (TLS 1.3 `rustls`/`ring`, *certificate pinning* mutuo, lista blanca de pares y permisos explícitos por sesión).
2. **Solo `llama.cpp` (nunca `Ollama`):** dejar explícito en CLI, UI y docs que Modo B funciona únicamente con builds compatibles de `llama.cpp` con soporte RPC habilitado, verificando coincidencia de versión/ABI entre nodos antes de iniciar.
3. **Bloqueado por defecto y guiado por datos reales:**
   - Vive exclusivamente bajo el **Switch «Modo Avanzado»** con etiqueta explícita **«Experimental (Modo B)»**.
   - Exige que el último diagnóstico `bench-net` (Etapa 4) entre Coordinador y cada Worker participante tenga veredicto **Verde** (`phase2_eligible == true`, ej. Ethernet rápido y baja latencia); si la red es **Amarillo** o **Rojo**, advierte con cifras reales que la velocidad caerá drásticamente y exige confirmación explícita si el usuario aun así quiere forzar una prueba.
   - Muestra siempre una explicación honesta: *«Modo B suma memoria para modelos que no caben en una sola PC; no acelera modelos que ya caben en un equipo»*.
4. **Tolerancia a fallos honesta:** si un Worker RPC se desconecta o suspende durante una sesión, el túnel se cierra ordenadamente, se libera el puerto local en el Coordinador y se notifica el motivo exacto al usuario (sin cuelgues mudos ni procesos zombis).

---

## Tareas

- [ ] **Túnel TCP binario multiplexado/encapsulado sobre mTLS (`speedia-router-net`):**
  - El Worker solo acepta abrir túnel hacia su `rpc-server` en `127.0.0.1` cuando el usuario del Worker ha habilitado explícitamente la participación en Modo B (`allow_rpc_tunnel = true`, **`false` por defecto**).
  - En el Coordinador, `speedia-router` abre un puerto loopback dedicado (`127.0.0.1:<puerto_túnel>`) por cada Worker remoto que reenvía de forma transparente y cifrada (mTLS) hacia `127.0.0.1:<puerto_rpc>` del Worker.
  - Controles de seguridad del túnel: límite estricto de conexiones locales (solo `127.0.0.1`), cuotas de ancho de banda/memoria de búfer acotadas, revocación instantánea si se revoca el par mTLS, y cierre inmediato ante caída de latidos o corte de red.
- [ ] **Verificador de compatibilidad RPC y planificador honesto (`speedia-router-core`):**
  - Comprobar que los binarios `llama-server` / `rpc-server` locales (verificados mediante `--help` / `--version`, nunca flags inventados) tienen soporte RPC y versiones compatibles entre los nodos participantes.
  - Evaluar la elegibilidad de red desde `net_bench_history.json` (`phase2_eligible`) y calcular la memoria combinada disponible estimada (sumando `speedia-hw-profile` v1 de los nodos participantes, siempre etiquetada como `~ aprox.`).
  - Generar la configuración/comando exacto `--rpc 127.0.0.1:<puerto_1>,127.0.0.1:<puerto_2>` apuntando **exclusivamente** a los extremos loopback locales del túnel mTLS (jamás a IPs LAN crudas).
- [ ] **Integración en CLI y UI (solo dentro de Modo Avanzado):**
  - CLI: `speedia-router rpc status`, `speedia-router rpc enable-worker` (opt-in explícito), `speedia-router rpc tunnel up --peers <ids>` / `down`.
  - UI (en Modo Avanzado, etiqueta «Experimental»): muestra estado de elegibilidad de red por nodo, selector de nodos participantes, advertencia física clara, indicador de túneles mTLS activos y botón de parada de emergencia.
- [ ] **Pruebas herméticas en CI (sin requerir GPU ni modelo 70B):**
  - Crear un servidor mock `fake_rpc_server` en `tests/fixtures/` que escucha en `127.0.0.1` y valida un protocolo binario de eco/frame para probar el túnel mTLS de extremo a extremo.
  - Probar con el proxy inyector de fallos:
    - Tráfico cifrado mTLS extremo a extremo (un sniffer entre Coordinador y Worker no ve el payload de `fake_rpc_server`).
    - Rechazo si `allow_rpc_tunnel == false` en el Worker o si el par no está emparejado/está revocado.
    - Bloqueo por defecto cuando `phase2_eligible == false` (veredicto Amarillo/Rojo).
    - Corte abrupto del Worker a mitad de transmisión → cierre limpio del extremo loopback en el Coordinador sin colgar ni filtrar descriptores.
- [ ] **Documentación honesta (`docs/PHASE2_RPC_EXPERIMENTAL.md`):**
  - Explicar requisitos de red (Ethernet 1 Gbps / 2.5 Gbps+), incompatibilidad con `Ollama`, pasos de verificación de versiones de `llama.cpp` y tabla de expectativas realistas de `tok/s` basadas en mediciones reales (sin cifras inventadas).

---

## Criterios de aceptación (verificables en CI)

1. **Invariante de seguridad verificada:** `fake_rpc_server` solo escucha en `127.0.0.1`; ningún puerto RPC sin cifrar queda expuesto en LAN; con `allow_rpc_tunnel = false` (por defecto), cualquier solicitud de túnel es rechazada.
2. **Cifrado y autenticación del túnel:** prueba hermética verifica transferencia íntegra de payloads binarios a través del túnel mTLS, rechazo de pares no emparejados/revocados y cero exposición en texto plano en el tramo LAN simulado.
3. **Compuerta de red honesta:** con último resultado `bench-net` en `Yellow` o `Red`, el túnel se bloquea por defecto con aviso explicativo; con resultado `Green` (`phase2_eligible == true`), se habilita limpiamente.
4. **Resiliencia ante desconexión:** desconectar el Worker a mitad del túnel cierra ordenadamente el socket loopback del Coordinador, actualiza el estado a desconectado y libera recursos sin procesos ni sockets colgados.
5. **Paridad UI/i18n/WCAG:** la sección experimental en Modo Avanzado cumple `es`/`en` y **0 violaciones WCAG 2.1 AA (`axe-core`)**.
6. Toda la batería de calidad (`npm`, `cargo fmt`, `clippy::unwrap_used`, `cargo test`, `cargo deny`, `cargo audit`) pasa en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente.
