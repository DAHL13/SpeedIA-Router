# SpeedIA Router — Private LAN AI Router & Multi-Node Orchestrator

Contexto general y fuente de verdad para el agente de desarrollo · v1 · Diciembre 2026

> Este archivo se lee en **todas** las etapas. Lo específico de cada etapa está en su propio archivo (`ETAPA_N_*.md`) y el estado actual del proyecto en `PROGRESO.md`.

---

## 0. Cómo trabajar (leer primero)

Eres el agente que construye **SpeedIA Router**. Este documento y el archivo de tu etapa son tu fuente de verdad. Reglas de trabajo obligatorias:

1. **Una etapa a la vez, en orden.** Al terminar una etapa, detente, entrega el reporte (Sección 12) y espera confirmación antes de empezar la siguiente.
2. **Verifica antes de usar.** Comprueba versiones de crates, paquetes npm, APIs de `rustls`/`hyper`/`tauri` y endpoints reales de `llama-server` / `ollama` antes de codificar contra ellos. No inventes flags, endpoints ni firmas de API. Si algo verificado contradice un detalle menor de este plan, gana lo verificado y lo reportas explícitamente.
3. **Cambios pequeños y commits frecuentes** (Conventional Commits, sin atribución a IA en commits ni PRs).
4. **Licencia MIT estricta (clean-room):** Todo el código de SpeedIA Router es `MIT` y debe pasar `cargo deny check`. **Prohibido copiar o portar código** desde proyectos `GPL`/`AGPL` (p. ej. `iamule` es `AGPL-3.0-only`, Slint open-source es `GPL-3.0-only`). Toda implementación debe ser original y sus dependencias compatibles con `deny.toml`.
5. **Idioma:** código, identificadores, comentarios, commits y documentación técnica en **inglés**. Textos de la interfaz y mensajes orientados al usuario localizados (**`es` y `en`**) desde el primer día.
6. **Ambigüedades:** si afectan la frontera de seguridad, contratos JSON o arquitectura, pregunta antes de asumir. Si es un detalle menor de implementación, elige la opción más simple y segura y anótala en el reporte y en `PROGRESO.md`.
7. **Cero telemetría y cero tráfico hacia internet:** SpeedIA Router habla únicamente en **`127.0.0.1`** y en **rangos privados de la red local (LAN)**. Jamás contacta servidores externos, jamás abre UPnP ni puertos en el router doméstico y jamás envía telemetría.
8. **Regla de build Windows MSVC (`rustls` + `ring`):** En el entorno de desarrollo Windows del proyecto no hay `cmake` ni `nasm` instalados. Configura siempre `rustls` con backend **`ring`** (`default-features = false, features = ["ring", "std"]`, TLS 1.3), **nunca `aws-lc-rs`**.
9. **Calidad sin excusas:** Cero `clippy::unwrap_used` en código de producción (`--lib --bins`), cero warnings en `clippy`, `cargo fmt --all -- --check`, `cargo audit`, `cargo deny check`, `npm audit --audit-level=moderate` y pruebas herméticas multi-nodo en verde antes de cerrar la etapa.
10. **Tu memoria es el repositorio:** Cada etapa corre en una conversación nueva. Lee `docs/plan/PROGRESO.md` al comenzar y actualízalo antes del commit final. Ejecuta únicamente el alcance de tu etapa; anota pendientes descubiertos en `PROGRESO.md` en lugar de ampliar el alcance sin permiso.

---

## 1. Visión del producto y principio «medir, no vender humo»

### 1.1 Papel dentro del ecosistema SpeedIA

| Proyecto | Licencia | Responsabilidad exacta | Frontera de red |
| --- | --- | --- | --- |
| **SpeedIA Desktop** (`DAHL13/SpeedIA-Desktop`, `v0.2.0`) | MIT | «El mecánico de cada PC»: detecta hardware real, mide con `llama-bench`, afina `llama.cpp`/`Ollama` y gestiona procesos con `restore.json`. | **Estrictamente `127.0.0.1`** (nunca abre puertos LAN). |
| **SpeedIA Web** (`DAHL13/SpeedIA-Web`) | MIT | Portal estático bilingüe (`es`/`en`), catálogo verificado, calculadora local e importador de `speedia-hw-profile` v1. Mantiene `/router/` en `404` hasta que exista MVP real. | Estático (`connect-src 'none'`). |
| **SpeedIA Router** *(este proyecto, [`DAHL13/SpeedIA-Router`](https://github.com/DAHL13/SpeedIA-Router))* | MIT | «El director de orquesta en LAN»: une 2–3+ PCs domésticas o de oficina en una sola API local privada, cifrada, inteligente y tolerante a fallos. | `127.0.0.1` para clientes/UI + **LAN privada cifrada (mTLS)** entre nodos emparejados. |
| **SpeedIA Mobile** *(visión futura, fuera del MVP)* | MIT | Futura app móvil segura que se conectará al Coordinador como par mTLS (`observer`/`controller`) por QR sin pasar por advertencias TLS de navegadores móviles. | Reservado solo a nivel de roles en el protocolo (Etapa 9). |

### 1.2 Qué significa «sumar potencia» en la física real de una LAN

- **Fase 1 (MVP — Modo A: Enrutador Inteligente en LAN):**
  - **Lo que SÍ suma al 100 % de velocidad nativa:** usar la GPU de tu PC de escritorio desde tu laptop liviana; mantener varios modelos distintos listos simultáneamente repartidos entre tus PCs; ejecutar varias peticiones en paralelo sin colas en un solo equipo; y *failover* automático si una PC se apaga.
  - **Compatible con `llama.cpp` y `Ollama`** por igual.
  - Incluye un **medidor honesto de red LAN** (RTT, *jitter* y ancho de banda real sobre el túnel mTLS).
- **Fase 2 (Experimental — Modo B: Sumar memoria para un modelo único, Etapa 10):**
  - Permite correr un modelo gigante que **no cabe en ninguna PC sola**, tunelizando **`llama.cpp rpc-server`** dentro de nuestro enlace mTLS (solo `llama.cpp`, nunca `Ollama`).
  - **Honestidad física obligatoria:** en LAN de 1 Gbps (~0,12 GB/s frente a 300–900 GB/s de VRAM) esto **suma memoria, NO velocidad** (rinde unos pocos `tok/s`). Solo se desbloquea cuando el medidor de Etapa 4 valida la red y muestra una advertencia honesta de velocidad esperada.
- **Descartado (humo):** prometer que partir un modelo que *ya cabe* en una PC irá el doble de rápido por Wi-Fi/1 Gbps, o reimplementar un motor de inferencia propio en Rust (`candle`/CUDA/Vulkan).

### 1.3 Público objetivo (70 % principiantes / 30 % entusiastas)

- **70 % principiantes (vista simple por defecto):** 2–3 PCs en casa (laptop + desktop con GPU), emparejamiento en minutos sin saber de TLS ni IPs, 3 presets claros, una sola dirección local `http://127.0.0.1:<puerto>/v1` y veredicto semáforo (Verde/Amarillo/Rojo) de su red.
- **30 % entusiastas (Switch «Modo Avanzado», apagado por defecto):** CLI *headless* (`--no-ui`) en Equipo 2 / Linux, alias personalizados y `fallback-chain`, límites de concurrencia y `max_tokens` por app, medición periódica opcional, métricas `RTT`/`TTFT`/`tok/s` en vivo y Fase 2 experimental.

---

## 2. Decisiones cerradas (no reabrir)

| # | Tema | Decisión cerrada |
| --- | --- | --- |
| **R1** | Alcance MVP vs Fase 2 | **MVP (Etapas 0–8):** Modo A (enrutador inteligente multi-nodo en LAN sobre `llama.cpp` y `Ollama` + API compatible con OpenAI + medidor honesto de red). **Fase 2 (Etapa 10):** Modo B experimental con `llama.cpp rpc-server` tunelizado por mTLS y condicionado a métricas reales de LAN. |
| **R2** | Plataformas | **Windows x64** verificado como plataforma principal de MVP; diseño portable **Linux (x64/ARM64)** y **macOS** compilados y probados en CI desde Etapa 0 (habilitando *workers* Linux *headless*). |
| **R3** | Forma del producto | Repositorio independiente `SpeedIA-Router` (híbrido desacoplado): **1 binario Rust único** (`speedia-router`, modos `coordinator` / `worker` / `both`, CLI + Panel Web embebido con bandera `--no-ui`) + **1 sola UI** (React 19/TS/Vite/Tailwind v4) servida como Panel Web en `127.0.0.1` **o** envuelta en una **App ligera Tauri 2 + bandeja** (`speedia-router-app`) para el Equipo 1. |
| **R4** | Integración con `SpeedIA-Desktop` | Desacoplada y de **solo lectura**: el `worker` lee contratos JSON (`speedia-hw-profile` v1 y metadatos locales de Desktop si existen) y se conecta a `llama-server` (`127.0.0.1:8080`) y `ollama serve` (`127.0.0.1:11434`) ya levantados. Desktop nunca abre puertos LAN y el Coordinador **nunca** ejecuta comandos arbitrarios en un Worker. |
| **R5** | Superficie API OpenAI (`127.0.0.1`) | «Enchufe universal» local (cero nube/OpenAI): `GET /v1/models`, `POST /v1/chat/completions` (streaming SSE real, cancelación que corta generación en el Worker, `tools` / `tool_choice`) y `POST /v1/embeddings` (passthrough si un nodo lo ofrece). |
| **R6** | Transporte LAN y emparejamiento | **mTLS obligatorio sobre TLS 1.3 (`rustls` + `ring`)** con identidades Ed25519, *certificate pinning* mutuo y revocación individual por nodo. Emparejamiento dual: (a) **visual/manual** con código alfanumérico de 8 caracteres sin letras confusas (`K7P4-M9X2`, expira en **2 min**, máx. **5 intentos** con bloqueo) + confirmación de **huella corta TLS 1.3 exporter** (RFC 5705, anti-MITM); y (b) **token CLI de un solo uso de 1 línea** (`ip:port` + SHA-256 del cert + secreto de 128 bits, 2 min TTL) para nodos *headless*/SSH. |
| **R7** | Frontera de red en MVP | `/v1/*` y `/api/*` escuchan **estrictamente en `127.0.0.1`** en todo el MVP (cero tráfico de prompts sin mTLS en el Wi-Fi). La API local separa desde el día 1 permisos **`observation`** (solo lectura, sin texto de prompts) y **`administration`** (mutaciones), dejando lista la puerta para **TOTP opcional + futura `SpeedIA Mobile`** (Etapa 9). |
| **R8** | Energía y control manual | **Sin detección automática de batería:** se asume que los equipos conectados al Router operan en corriente alterna (AC). Se ofrece un botón manual de 1 clic **«Pausar nodo»** (*drain/maintenance*) para sacar temporalmente un equipo de rotación. |
| **R9** | Descubrimiento LAN | **mDNS opcional** (activo por defecto) filtrando adaptadores virtuales (WSL, Hyper-V, Docker, loopback), **siempre con entrada manual por `IP:puerto`** y herramienta de diagnóstico de puerto/Firewall de Windows (solo Red Privada). mDNS jamás otorga confianza sin emparejamiento. |
| **R10** | Presets y Modo Avanzado | Vista simple con **3 presets**: **`Equilibrado`** *(por defecto)*, **`Máxima velocidad`** y **`Nodo preferido + respaldo`** (todos con afinidad de conversación, clasificador monótono de peso, soporte consciente de `tools` y *failover* automático) + **Switch «Modo Avanzado»** (apagado por defecto) para alias/`fallback-chain`, colas (`max_in_flight = 1` por defecto alineado con `OLLAMA_NUM_PARALLEL=1` de Desktop), tope opcional de `max_tokens` por clave de app, recetas copiables y métricas en vivo. |
| **R11** | Diagnóstico honesto de red LAN | Latido pasivo ligero (`RTT`/salud) + **prueba activa bajo demanda** sobre mTLS (`RTT` p50/p95, *jitter*, ancho de banda real + veredicto Verde/Amarillo/Rojo) + **interruptor opcional en Modo Avanzado** (apagado por defecto) para medición automática cada hora con histórico acotado, **saltándose automáticamente si hay inferencia en vuelo**. |
| **R12** | Sistema de diseño y marca | Cumplimiento obligatorio de `docs/design/SPEEDIA_DESIGN_SYSTEM.md` (paleta **Petróleo & Cian** `#0f5f73`/`#5cc8d7`, superficies Zinc, arquitectura **coss ui** `Frame`/`FramePanel`, cero estilos inline, CSP estricta, WCAG 2.1 AA con `axe-core`, bilingüe `es`/`en`) y activos oficiales en `assets/brand/router/*.svg` (`Orbital-S` variante `router`). |

### 2.1 Explícitamente FUERA del MVP (anti-sobreingeniería)

1. Red P2P por internet, DHT, UPnP, *port forwarding* automático, relays públicos, cuentas, créditos o ledgers.
2. Motor de inferencia propio (solo conector a `llama.cpp` y `Ollama`).
3. Descarga o replicación automática de archivos `.gguf` entre nodos (cada PC gestiona sus modelos localmente).
4. *Sharding* de un modelo único (`rpc-server`, reservado exclusivamente para Etapa 10).
5. Chat integrado o búsqueda web dentro del Router (el Router sirve la API local compatible con OpenAI a las apps que el usuario ya usa).
6. Detección automática de batería/energía (reemplazada por asunción AC + botón manual «Pausar nodo»).
7. App móvil nativa (`SpeedIA Mobile`, proyecto futuro desacoplado).

---

## 3. Arquitectura y topología

```mermaid
flowchart TB
    subgraph PC1["Equipo 1 (PC Principal — Coordinador o Both)"]
        APPS["Apps locales (Open WebUI, Continue, OpenCode, Cline, scripts)"]
        UI["UI única (React 19 + TS + Tailwind v4)<br/>• Modo Panel Web en 127.0.0.1<br/>• O envuelta en App ligera Tauri 2 + bandeja"]
        COORD["speedia-router (binario Rust)<br/>• /v1/* compatible OpenAI (127.0.0.1)<br/>• /api/* local endurecido (127.0.0.1)<br/>• Enrutador + Colas + Medidor LAN"]
        APPS -->|"HTTP 127.0.0.1 + spdr-* API key"| COORD
        UI -->|"HTTP 127.0.0.1 + cookie/CSRF"| COORD
    end

    subgraph PC2["Equipo 2 (PC secundaria / GPU / Mini-PC Linux headless)"]
        WORK["speedia-router worker (--no-ui)<br/>Agente ligero mTLS"]
        DT["SpeedIA-Desktop (opcional, 127.0.0.1)<br/>Solo lectura de JSON speedia-hw-profile v1"]
        ENG["llama-server (127.0.0.1:8080)<br/>ollama serve (127.0.0.1:11434)"]
        WORK -.->|"Solo lectura JSON"| DT
        WORK -->|"HTTP 127.0.0.1"| ENG
    end

    COORD <-->|"TLS 1.3 mTLS (rustls/ring)<br/>Cert pinning mutuo · Solo LAN privada"| WORK
```

### 3.1 Estructura del repositorio

```text
SpeedIA-Router/  # Remoto oficial: https://github.com/DAHL13/SpeedIA-Router.git
├─ Cargo.toml                           # workspace (edition = "2024", resolver = "3", license = "MIT", repository = "https://github.com/DAHL13/SpeedIA-Router")
├─ deny.toml                            # cargo-deny (allowlist MIT/Apache/BSD/etc., bloquea GPL/AGPL)
├─ assets/
│  └─ brand/router/                     # 11 SVGs oficiales extraídos de 03-Router.zip
├─ crates/
│  ├─ speedia-router-protocol/          # puro (sin red ni FS): esquemas v1, NETWORK_VERSION, speedia-hw-profile v1, mensajes wire
│  ├─ speedia-router-core/              # puro + almacén atómico: presets, clasificador monótono, failover, colas, métricas, claves, D18
│  ├─ speedia-router-net/               # mTLS rustls/ring, Ed25519, emparejamiento dual, filtro LAN, mDNS, hyper local, medidor LAN
│  └─ speedia-router/                   # binario único CLI + demonio (coordinator|worker|both) + Panel Web embebido (--no-ui)
├─ src-tauri/                           # Etapa 7: cáscara ligera Tauri 2 + bandeja (`speedia-router-app`), sin lógica de red
├─ ui/                                  # Etapas 5–6: UI única React 19 + TS + Vite + Tailwind v4 (embebida en binario y Tauri)
├─ tests/
│  └─ fixtures/                         # mocks deterministas (fake llama-server, fake ollama, proxy inyector de fallos LAN)
├─ scripts/                             # empaquetado Windows/Linux y verificación SHA256SUMS
├─ docs/
│  ├─ design/SPEEDIA_DESIGN_SYSTEM.md   # sistema de diseño oficial
│  ├─ plan/                             # 00_CONTEXTO_ROUTER.md, PROGRESO.md, PROMPTS.md, ETAPA_0..10
│  └─ manual-testing.md                 # guía de validación real en 2 PCs
├─ .github/workflows/                   # ci.yml, release.yml (acciones fijadas por SHA 40-hex)
└─ LICENSE, README.md, README.es.md, CONTRIBUTING.md, SECURITY.md, CHANGELOG.md, THIRD_PARTY_LICENSES.txt
```

### 3.2 Reglas de arquitectura

- **`speedia-router-protocol`** es 100 % puro: sin `tokio`, sin sockets, sin disco; valida cada mensaje con límites de tamaño estrictos.
- **`speedia-router-core`** contiene toda la lógica de decisión (enrutamiento, clasificador de peso, afinidad, *failover*, colas, política de claves y persistencia atómica con `D18`) sin depender de `hyper`, Tauri ni sockets reales, para máxima testabilidad unitaria y determinista.
- **`speedia-router-net`** encapsula toda la red (`rustls`/`ring`, `tokio`, `hyper 1.x`, mDNS, filtro de IPs privadas y conectores HTTP loopback a `llama-server` y `ollama`).
- **`src-tauri` (`speedia-router-app`)** es un cliente visual puro + supervisor del subproceso `speedia-router` (con contención de procesos Job Object en Windows / grupo de procesos en Unix, heredando el patrón de `SpeedIA-Desktop`). Jamás duplica lógica de enrutamiento ni abre sockets LAN propios.
- **Separación de versiones:** `NETWORK_VERSION` (definida en `speedia-router-protocol`, ej. `"0.1.0"`) es independiente de la versión de aplicación en `Cargo.toml`. Solo sube cuando cambia el protocolo de cable entre Coordinador y Worker; así mejoras de UI o bugfixes no rompen nodos emparejados compatibles.

---

## 4. Modelo de datos y contratos JSON versionados

Todos los archivos persistentes de SpeedIA Router llevan `"schema": "speedia.router_<tipo>.v1"`, escritura atómica (`write_atomic_unique`: archivo temporal único + `sync_all` + `rename` con reintento ante locks transitorios de Windows), lectura acotada en bytes, permisos solo-propietario (`0o700` directorios / `0o600` archivos en Unix; DACL NTFS solo propietario en Windows) y **protección de esquema más nuevo (`D18`)**: si un archivo tiene `schema` de una versión futura, se abre en modo solo lectura o *fail-closed* con aviso claro sin sobrescribirlo ni corromperlo.

### 4.1 Directorios de datos y modo portable

- Estándar (`directories::ProjectDirs`): `ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA-Router")` (totalmente aislado de `SpeedIA-Desktop`, cuyo identificador es `("io.github.dahl13", "SpeedIA", "SpeedIA")`).
- **Modo portable:** si existe `portable.flag` junto al ejecutable, guarda todo bajo `data/{config,cache,logs}` junto al binario.
- Sin fallback inseguro a `%TEMP%`: si no puede resolverse un directorio privado del usuario, falla con error explícito (Decisión D6 de Desktop).
- **Lectura opcional de `SpeedIA-Desktop`:** si existe `ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA")` en la misma PC (o ruta explícita de solo lectura), el Worker puede leer metadatos no sensibles (`engine.json` para puertos loopback configurados y perfiles `speedia-hw-profile` v1) sin abrir jamás escritura sobre archivos de Desktop.

### 4.2 Contratos principales

| Archivo / Contrato | `schema` | Propósito y restricciones |
| --- | --- | --- |
| `router_config.json` | `speedia.router_config.v1` | Rol (`coordinator`/`worker`/`both`), puertos loopback/LAN, preset activo (`balanced`/`fastest`/`preferred_node`), `advanced_mode` (default `false`), interfaz LAN preferida, mDNS habilitado, medición horaria opcional (`false` por defecto), alias/`fallback-chain` y límites de cola. |
| `node_identity.json` (+ clave privada protegida) | `speedia.router_identity.v1` | Par de claves Ed25519 del nodo, certificado X.509 autofirmado para mTLS, `node_id` (huella SHA-256 truncada/normalizada) y `display_name` sanitizado. |
| `paired_peers.json` | `speedia.router_peers.v1` | Lista blanca estricta de pares emparejados: `node_id`, `role` (`worker`/`coordinator`/`observer`/`controller`), huella SHA-256 completa del certificado fijado (*pin*), última IP LAN vista, estado (`active`/`paused`/`revoked`), fecha de emparejamiento. **Fail-closed si está corrupto** (cuarentena `.corrupt.*.bak` y cero acceso LAN hasta recuperar o re-emparejar). |
| `api_agents.json` | `speedia.router_agents.v1` | Claves locales de apps/agentes (`spdr-<slug>-<random>` almacenadas como hash SHA-256 con comparación en tiempo constante `subtle::ConstantTimeEq`), estado (`active`/`revoked`), modelo fijo opcional, tope `max_tokens` opcional y contadores agregados *(nunca texto de prompts)*. **Fail-closed si está corrupto.** |
| `net_bench_history.json` | `speedia.router_net_bench.v1` | Historial acotado (máx. 168 muestras por nodo = 7 días a 1/h) de `rtt_p50_ms`, `rtt_p95_ms`, `jitter_ms`, `bandwidth_mbps`, veredicto (`green`/`yellow`/`red`) y `phase2_eligible` (`bool`). |
| Contrato compartido Desktop/Web | `speedia-hw-profile` (`schemaVersion: 1`) | Contrato exacto ya publicado en `SpeedIA-Web` (máx. **4096 bytes**, `deny_unknown_fields`, sin PII: `ramGb`, `ramType`, `gpuMemoryType`, `vramGb`, `cpuVendor`, `cpuCores`, `cpuModel <= 80 chars` sin caracteres de control). |

---

## 5. Modelo de amenazas y arquitectura de seguridad en LAN

Una red Wi-Fi doméstica, compartida o de oficina **se asume hostil** (dispositivos IoT, teléfonos ajenos, invitados, ARP spoofing / MITM activo).

### 5.1 Invariantes de seguridad no negociables

1. **`llama.cpp` y `Ollama` jamás abandonan `127.0.0.1`:** El Worker conecta solo a loopback (`127.0.0.1:<puerto>`). Todo tráfico que cruza la LAN pasa exclusivamente por `speedia-router`.
2. **Solo red local privada:** Todo socket LAN rechaza conexiones entrantes y destinos salientes fuera de rangos privados (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7`, `fe80::/10`; loopback permitido únicamente en modo de pruebas explícito). Cero UPnP, cero NAT-PMP, cero tráfico WAN.
3. **mTLS obligatorio (TLS 1.3 en `rustls` + `ring`) con *pinning* mutuo:**
   - Tanto el Coordinador como el Worker presentan su certificado Ed25519 y verifican que la huella SHA-256 exacta del par esté en `paired_peers.json` con estado `active`.
   - Revocar un nodo surte efecto inmediato (cierra sesiones activas de ese par y rechaza cualquier reconexión sin tocar al resto de PCs).
4. **Emparejamiento dual resistente a MITM y fuerza bruta:**
   - **Ventana efímera:** el emparejamiento solo está abierto cuando el usuario lo inicia explícitamente en el Worker; expira automáticamente a los **120 segundos** y se bloquea tras **5 intentos fallidos** (lockout temporal).
   - **Flujo A — Visual/manual (70 %):** el Worker genera un código alfanumérico de **8 caracteres** sin caracteres confusos (`0/O`, `1/I/L`, p. ej. `K7P4-M9X2`). El Coordinador se conecta por TLS 1.3 enviando ese código (bloquea spam de desconocidos en la LAN), y **ambas pantallas calculan y muestran un código corto de verificación (SAS)** derivado del propio handshake TLS 1.3 mediante `export_keying_material` (RFC 5705). Si hay un MITM en el Wi-Fi, los dos handshakes difieren y los códigos **no coinciden**. Solo tras la confirmación del usuario en el Worker ambos lados fijan mutuamente sus certificados en `paired_peers.json`.
   - **Flujo B — Token CLI de 1 línea (30 % / Equipo 2 sin pantalla):** el Worker imprime un token efímero de un solo uso (`spdr-pair-v1:...`) que codifica `ip:port` + huella SHA-256 completa del cert del Worker + secreto aleatorio de 128 bits (TTL 120 s). Al pegarlo en el Coordinador, la huella viene fijada fuera de banda (inmune a MITM) y completa el pinning mutuo en un paso.
5. **Frontera del Panel Web y API de control (`/api/*` en `127.0.0.1`):**
   - Hereda el endurecimiento probado de `SpeedIA-Desktop` (`hyper 1.x`):
     - Permisos explícitos separados desde el diseño: **`observation`** (solo lectura, métricas/nodos/progreso sin texto de prompts) vs. **`administration`** (emparejar, revocar, claves, configuración).
     - Token aleatorio de 32 bytes en RAM por sesión (`?t=<token>`) consumido de un solo uso con `302 Found` a `/` + cookie `HttpOnly; SameSite=Strict; Path=/; Max-Age=43200` + cabecera CSRF por sesión (`X-SpeedIA-Router-CSRF`) + validación exacta de `Host: 127.0.0.1:<port>`, `Origin: http://127.0.0.1:<port>` y `Sec-Fetch-Site: same-origin` (mitigación D41 ante cookies compartidas entre puertos de `127.0.0.1`) + cero cabeceras CORS + `Cache-Control: no-store` + CSP estricta (`default-src 'self'; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'`) + `Semaphore` de conexiones + límites de cabeceras/cuerpo + timeouts de lectura/escritura + lockout de 60 s tras 5 fallos.
     - La App Tauri y la CLI se autentican contra el demonio local con un token por instancia guardado solo-propietario (`0o600`/DACL NTFS) o en memoria, nunca expuesto a páginas web ajenas.
     - Activos estáticos de la UI compilados dentro del binario (`build.rs`, `EMBEDDED_UI_ASSETS`) sin lectura del sistema de archivos en runtime.
6. **Frontera de la API compatible con OpenAI (`/v1/*` en `127.0.0.1`):**
   - Escucha estrictamente en `127.0.0.1` en todo el MVP.
   - Claves locales por app (`spdr-<nombre>-…`) verificadas en tiempo constante; modo configurable «exigir clave de agente» (activo por defecto en la App, con opción clara para pruebas locales rápidas desde CLI).
   - Validación de `Host` para impedir *DNS rebinding*.
7. **Privacidad estricta de prompts y secretos:**
   - **Jamás** se escriben prompts, mensajes de chat, respuestas del modelo, `local.token`, claves de agentes ni códigos de emparejamiento en logs, telemetría ni archivos en disco.
   - Verificado por prueba automatizada en CI que inspecciona los logs capturados tras una sesión completa de emparejamiento e inferencia.
8. **Límites anti-abuso / estabilidad:**
   - Límites estrictos de conexiones concurrentes, tamaño máximo de petición JSON, tamaño máximo de frames mTLS, timeouts de handshake, y colas acotadas con rechazo inmediato `429`/`503`.

---

## 6. Enrutamiento inteligente, conectores de motores y medidor LAN

### 6.1 Conectores de motores locales (Worker, `127.0.0.1`)

- **Conector pasivo limpio:** el Worker descubre y consulta `llama-server` (puerto por defecto `8080`, configurable o leído de `SpeedIA-Desktop`) y `ollama serve` (puerto por defecto `11434`). No inicia ni mata procesos de `llama-server` en el MVP para no interferir con `SpeedIA-Desktop` ni con su `restore.json`.
- **Inventario anunciado al Coordinador:** modelos disponibles, motor (`llama_cpp` / `ollama`), estado (`ready` / `loading` / `paused` / `degraded`), soporte de `tools`, longitud de contexto conocida si se reporta, peticiones en vuelo y resumen opcional de `speedia-hw-profile` v1 (sin PII).
- **Cancelación real:** si el cliente HTTP corta el stream SSE en el Coordinador, el Coordinador envía cancelación inmediata al Worker y el Worker cierra la conexión loopback con `llama-server`/`ollama` para liberar el slot/caché sin esperas.

### 6.2 Política de enrutamiento y presets

- **Clasificador puro de peso de petición** (en `speedia-router-core`, sin almacenar texto):
  - Clasifica una petición como **`Light`** o **`Heavy`** según metadatos de forma: presencia de `tools`/`tool_choice` (`Heavy`), `max_tokens` muy corto tipo autocompletado (`Light` salvo `tools`), longitud total en caracteres, bloques de código o número de mensajes (`Heavy`).
  - **Propiedad monótona:** conforme crece una conversación, nunca retrocede de `Heavy` a `Light` para evitar cambiar de modelo y perder la caché KV.
- **Afinidad de conversación:** las peticiones pertenecientes a la misma conversación (derivada por hash en memoria del prefijo de mensajes sin guardar texto) prefieren el mismo nodo/modelo mientras esté sano y no saturado.
- **Consciente de `tools`:** cuando la petición incluye `tools` o `tool_choice` distinto de `"none"`, el enrutador solo selecciona nodos/modelos que declaren soporte de *tool calling* (si ninguno lo soporta, devuelve error HTTP `400` claro en vez de producir basura).
- **3 Presets en Vista Simple:**
  1. **`Equilibrado` *(por defecto)*:** `Light` → modelo/nodo ágil disponible; `Heavy` → nodo/modelo más capaz; afinidad de conversación + *failover* automático.
  2. **`Máxima velocidad`:** prioriza menor `RTT` + mejor `TTFT`/`tok/s` medido entre nodos con el modelo listo.
  3. **`Nodo preferido + respaldo`:** enruta al nodo fijado por el usuario (ej. PC con GPU) y solo desvía a respaldo cuando está saturado, pausado o caído.
- **Colas y *failover*:**
  - `max_in_flight = 1` por defecto por Worker (alineado con `OLLAMA_NUM_PARALLEL=1` de `SpeedIA-Desktop`, ajustable en Modo Avanzado).
  - Detección de saturación por concurrencia o `TTFT` lento.
  - Si un Worker falla **antes del primer token**, el Coordinador reintenta automáticamente en el siguiente candidato sano (*failover* transparente). Si un Worker cae **a mitad de streaming SSE**, el Coordinador emite un evento/error limpio y cierra el stream sin colgar al cliente.
  - **Narración de espera (`Waiting`):** el Coordinador publica eventos de estado en la API local/UI/CLI indicando el motivo real de espera (*en cola*, *cargando modelo en Ollama*, *reintentando en respaldo*), nunca silencios mudos.
- **Tope seguro de `max_tokens` por clave de agente:** en Modo Avanzado, cada clave de app puede fijar un techo opcional de `max_tokens` (ej. `1024` o `2048`) y las recetas copiables para `OpenCode`, `Continue`, `Cline` y `Open WebUI` incluyen límites seguros para no desbordar GPUs de 8 GB.

### 6.3 Diagnóstico honesto de red LAN (*medir, no suponer*)

- **Latido pasivo ligero:** pings periódicos diminutos dentro del enlace mTLS existente para salud y `RTT` continuo (consumo despreciable).
- **Prueba activa bajo demanda (`Medir mi red` / `speedia-router bench-net`):** ~3–5 s por nodo enviando bloques aleatorios sobre el **propio túnel mTLS cifrado**. Mide `RTT` (p50 y p95), *jitter* y ancho de banda sostenido real (Mbps).
- **Veredicto semáforo transparente:**
  - **Verde:** óptimo para Modo A y apto para evaluar Fase 2 (`bandwidth >= 800 Mbps`, `rtt_p95 < 2.5 ms`, `jitter < 1.0 ms`).
  - **Amarillo:** excelente para Modo A (Enrutador); insuficiente o demasiado variable para partir un modelo único en Fase 2 (típico Wi-Fi 5/6 doméstico).
  - **Rojo:** red inestable o saturada (`jitter >= 15 ms` o `rtt_p95 >= 50 ms` o pérdidas/errores): puede haber pausas en streaming; recomienda revisar señal Wi-Fi o usar cable Ethernet.
- **Medición horaria opcional (Modo Avanzado, apagada por defecto):** ejecuta la prueba una vez por hora guardando histórico acotado, **saltándose automáticamente cualquier ciclo si existe una petición de inferencia activa** en ese nodo.

---

## 7. Diseño visual, UX 70/30 y activos de marca

- **Fuente de verdad visual obligatoria:** `docs/design/SPEEDIA_DESIGN_SYSTEM.md`.
- **Paleta oficial:** **Petróleo & Cian** (`#0f5f73` claro / `#5cc8d7` oscuro) sobre lienzo Zinc (`#fafafa` / `#09090b`), modo claro y oscuro nativos (`speedia-theme` anti-FOUC), biseles `1px` estilo **coss ui** (`Frame` + `FramePanel`), Tailwind CSS v4, cero estilos inline (CSP `style-src 'self'`), cero fuentes/CDNs externos.
- **Activos oficiales de marca ya incluidos en `assets/brand/router/`:**
  - `speedia-router-lockup-{light,dark}.svg` (header / splash)
  - `speedia-router-transparent-{light,dark}.svg` (isotipo sobre superficies)
  - `speedia-router-badge-{light,dark}.svg` y `speedia-router-bg-{light,dark}.svg` (icono de app, bandeja y base para `.ico`/`.icns`/`.png` en Tauri)
  - `speedia-router-mono-{currentColor,dark,white}.svg` (iconos monocromáticos / bandeja)
- **Divulgación progresiva (70/30):**
  - **Vista Simple (default):** tarjetas de nodos emparejados con semáforo accesible (color + icono + texto), botón «Añadir PC» (descubrimiento mDNS + código `K7P4-M9X2` + confirmación de huella), selector de los 3 presets, botón «Pausar nodo», dirección local `http://127.0.0.1:<puerto>/v1` con copiado de 1 clic y botón «Medir mi red».
  - **Switch «Modo Avanzado»:** despliega alias y `fallback-chain`, límites `max_in_flight` y `max_tokens`, gestión completa de claves y recetas copiables (`OpenCode`, `Continue`, `Cline`, `Open WebUI`, `Genérico`), selector de interfaz LAN, interruptor de medición horaria y tabla en vivo de `RTT`/`TTFT`/`tok/s`/colas.
- **Accesibilidad e i18n:** WCAG 2.1 AA verificado con `axe-core` (0 violaciones), teclado completo, `prefers-reduced-motion` respetado y paridad completa `es`/`en` con `i18next` + `react-i18next`.

---

## 8. Estrategia de pruebas herméticas multi-nodo en CI

Validar redes distribuidas manualmente con varias PCs físicas bloquea lanzamientos. Por eso el 100 % de la lógica distribuida y de seguridad debe probarse **de forma hermética y determinista en CI sin hardware adicional ni modelos pesados**:

1. **Pruebas unitarias puras (`protocol` y `core`):** validación de esquemas, `D18`, clasificador monótono de peso, afinidad, 3 presets, `fallback-chain`, colas acotadas, `speedia-hw-profile` v1 y política `fail-closed`.
2. **Mocks deterministas en `tests/fixtures/`:**
   - `fake_llama_server`: servidor HTTP loopback que simula `/health`, `/v1/models`, `/v1/chat/completions` (SSE token a token con soporte de `tools` y cancelación observable) y `/slots`.
   - `fake_ollama`: servidor HTTP loopback que simula `/api/tags`, `/api/ps`, `/v1/models`, `/v1/chat/completions` y `/v1/embeddings` (incluyendo estado de carga lenta).
   - **Proxy inyector de fallos LAN (en memoria/loopback):** intercepta tráfico TCP entre Coordinador y Workers para inyectar de forma determinista (con relojes/semillas controlables, evitando tests *flaky*): latencia fija, *jitter*, tope de ancho de banda, corte abrupto antes del primer token (*failover* exitoso), corte **a mitad de streaming SSE** (cierre limpio de error) y nodo colgado (timeout + `Waiting`).
3. **Batería de seguridad automatizada en CI:**
   - Rechazo de certificados no emparejados y de nodos revocados.
   - Simulación de MITM durante emparejamiento → códigos TLS exporter SAS distintos.
   - Bloqueo tras 5 intentos fallidos de PIN y expiración tras 120 s (con reloj inyectado).
   - Rechazo de IPs fuera de LAN privada.
   - Rechazo de `Host`/`Origin`/`Sec-Fetch-Site` maliciosos, ausencia de CORS, CSRF inválido y *fail-closed* con `paired_peers.json` / `api_agents.json` corruptos.
   - **Test anti-fuga de privacidad:** ejecuta emparejamiento + chat streaming con cadenas centinela (prompt secreto, clave de agente, PIN) y verifica que **ninguna** aparece en logs ni archivos de métricas.
4. **Pruebas UI y accesibilidad:** `vitest` + `@testing-library/react` + `axe-core` (WCAG 2.1 AA) + paridad de claves `es`/`en` + verificación de cero estilos inline.
5. **Validación manual real (`docs/manual-testing.md`):** checklist paso a paso para probar en 2 PCs reales en Wi-Fi y Ethernet antes de etiquetar `v0.1.0`.

---

## 9. Mapa de etapas (`ETAPA_0` a `ETAPA_10`)

Cada etapa vive en su propio archivo bajo `docs/plan/` y se ejecuta **en orden, una etapa por conversación**.

| Etapa | Archivo | Fase | Objetivo principal |
| --- | --- | --- | --- |
| **0** | `ETAPA_0_base.md` | MVP | Workspace Rust (`edition = "2024"`, `MIT`), crates base, contratos `speedia.router_*.v1` + `speedia-hw-profile` v1, `NETWORK_VERSION`, `deny.toml`, CI Windows/Linux y docs base. |
| **1** | `ETAPA_1_seguridad-lan-mtls.md` | MVP | mTLS TLS 1.3 (`rustls`/`ring`), Ed25519, filtro LAN privada, almacén atómico (`0o600`/DACL + `D18`), emparejamiento dual (`K7P4-M9X2` + TLS exporter SAS y token CLI), revocación y tests de seguridad. |
| **2** | `ETAPA_2_worker-motores-mdns.md` | MVP | Worker sobre `llama-server` y `ollama serve` en `127.0.0.1`, lectura opcional de Desktop, «Pausar nodo», mDNS filtrando adaptadores virtuales + IP manual + diagnóstico de firewall. |
| **3** | `ETAPA_3_enrutador-api-openai.md` | MVP | Coordinador + API compatible con OpenAI en `127.0.0.1`, 3 presets, clasificador monótono, afinidad, *failover*, colas, claves por app con `max_tokens`, `Waiting` y simulador de fallos en CI. |
| **4** | `ETAPA_4_medidor-red-metricas.md` | MVP | Latido pasivo + prueba activa bajo demanda sobre mTLS (`RTT`, *jitter*, ancho de banda, Verde/Amarillo/Rojo), opción de medición horaria en Modo Avanzado y métricas `TTFT`/`tok/s` sin prompts en logs. |
| **5** | `ETAPA_5_api-local-y-ui-simple.md` | MVP | Servidor local `hyper` endurecido en `127.0.0.1` (`observation` vs `administration`) + UI única (React 19/TS/Vite/Tailwind v4 + `SPEEDIA_DESIGN_SYSTEM.md`) con Vista Simple completa. |
| **6** | `ETAPA_6_ui-avanzada-i18n-wcag.md` | MVP | Switch «Modo Avanzado», alias/`fallback-chain`, claves y recetas copiables, medidor visual, bilingüe `es`/`en` completo, WCAG 2.1 AA (`axe-core`) y activos UI embebidos vía `build.rs`. |
| **7** | `ETAPA_7_app-tauri-y-cli-worker.md` | MVP | App ligera Tauri 2 + bandeja (`speedia-router-app`) con logos oficiales, instancia única, supervisor del demonio y modo CLI `--no-ui` verificado para Equipo 2. |
| **8** | `ETAPA_8_auditoria-empaquetado-mvp.md` | MVP (`v0.1.0`) | Auditoría adversarial de seguridad/red/logs/licencias (`THIRD_PARTY_LICENSES.txt`), empaquetado Windows x64 + Linux CLI con `SHA256SUMS.txt`, `release.yml` endurecido y `docs/manual-testing.md`. |
| **9** | `ETAPA_9_totp-y-puerta-movil.md` | Post-MVP (Fase 1.1) | Candado administrativo TOTP opcional (RFC 6238 offline + QR + códigos de recuperación) y roles mTLS `observer`/`controller` por QR listos para la futura `SpeedIA Mobile`. |
| **10** | `ETAPA_10_fase2-sharding-rpc.md` | Fase 2 experimental | Modo B: túnel mTLS envolviendo `llama.cpp rpc-server` (siempre `127.0.0.1` en el Worker) para sumar memoria en un modelo gigante, habilitable solo tras validar la LAN en Etapa 4. |

---

## 10. CI, dependencias y releases

- **CI obligatorio (`.github/workflows/ci.yml`):**
  - Acciones fijadas por SHA de 40 caracteres, `permissions: {}` raíz, `persist-credentials: false`.
  - Jobs: `Rust Format`, `Rust Clippy` (incluyendo `-D clippy::unwrap_used` sobre `--lib --bins`), `Rust Tests` en `windows-latest` y `ubuntu-latest` (y `cargo check` en `macos-latest`), `UI Typecheck, Test, A11y & Build` (a partir de Etapa 5) y `Security & License Audit` (`cargo audit`, `cargo deny check`, `npm audit --audit-level=moderate`).
- **Release (`.github/workflows/release.yml`, Etapa 8):**
  - Separación de privilegios (`package-*` con `contents: read`, `publish-release` con `contents: write`, sin `--clobber` ni interpolación insegura en shell).
  - Artefactos Windows x64 (`setup.exe` NSIS, `.msi`, `-portable.zip` con `portable.flag`) + Linux x64 CLI (`.tar.gz`) + `SHA256SUMS.txt` verificado + `THIRD_PARTY_LICENSES.txt`.
  - Sin firma de código al inicio: documentar claramente SmartScreen/Gatekeeper y verificación SHA-256 en `README.md` y `README.es.md`.
- **`CHANGELOG.md`** actualizado al cierre de cada etapa.

---

## 11. Definición de terminado (global)

Una etapa está terminada únicamente cuando:

1. Compila sin warnings en todo el workspace (`cargo clippy --workspace --all-targets -- -D warnings` y `-D clippy::unwrap_used` en producción).
2. `cargo fmt --all -- --check`, `cargo test --workspace`, `cargo deny check` y `cargo audit` pasan en verde (más `npm run typecheck`, `npm run test`, `npm run build` y `npm audit` cuando existe `ui/`).
3. Se cumplen y demuestran todos los criterios de aceptación de la etapa.
4. Ninguna invariante de seguridad de la Sección 5 ha sido debilitada.
5. `CHANGELOG.md` y `docs/plan/PROGRESO.md` están actualizados y los cambios confirmados con commit.
6. Se entregó el reporte de la Sección 12 y el agente se detuvo esperando confirmación.

---

## 12. Cierre de cada etapa y formato del reporte

**Al terminar tu etapa, haz esto en orden:**

1. Ejecuta y verifica todos los comandos y criterios de aceptación de tu etapa.
2. Actualiza `docs/plan/PROGRESO.md`: marca la etapa como `Completada`, registra comandos verificados, versiones reales de crates/paquetes, decisiones tomadas y pendientes.
3. Actualiza `CHANGELOG.md`.
4. Haz commit (y `git push` al remoto `origin` = `https://github.com/DAHL13/SpeedIA-Router.git` solo cuando el usuario lo solicite o indique expresamente).
5. Entrega el reporte al usuario con este formato exacto y **detente**:

**Formato del reporte**
1. Qué se hizo (por tarea).
2. Cómo ejecutarlo y comprobarlo (comandos exactos y resultados reales observados).
3. Desviaciones del plan y justificación.
4. Verificaciones reales que difirieron de lo esperado (APIs, crates, flags, comportamiento SO).
5. Riesgos conocidos o pendientes anotados para etapas posteriores.
6. Confirmación explícita de cada criterio de aceptación.
