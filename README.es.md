<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/router/speedia-router-lockup-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/router/speedia-router-lockup-light.svg" />
    <img src="assets/brand/router/speedia-router-lockup-light.svg" alt="SpeedIA Router" width="320" />
  </picture>
</p>

# SpeedIA Router — Enrutador privado de IA en LAN y orquestador multi-nodo

[Read in English (README.md)](README.md) · [Sitio web oficial (SpeedIA Web)](https://speedia-web.pages.dev/es/router/)

**SpeedIA Router** es un enrutador ligero de IA en red local (licencia MIT) que une 2–3+ PCs domésticas o de oficina con `llama.cpp` u `Ollama` detrás de una sola API local compatible con OpenAI en `127.0.0.1` — con cifrado mTLS TLS 1.3 obligatorio en la LAN, cero telemetría, cero tráfico hacia internet y medición honesta de red.

> **Versión:** `v0.1.2` (Pre-release / Alpha — Modo A: Enrutador Inteligente de IA en LAN privada). Listo para validación en 2 PCs reales — consulta [`docs/manual-testing.md`](docs/manual-testing.md) y [`docs/audit/AUDITORIA_MVP_v0.1.0.md`](docs/audit/AUDITORIA_MVP_v0.1.0.md).

---

## Qué hace realmente SpeedIA Router (sin humo)

### Incluido en `v0.1.2` (Pre-release / Alpha — Fase 1: Modo A, Enrutador Inteligente en LAN)

- **Aprovecha la GPU de tu PC de escritorio desde tu portátil al 100 % de velocidad nativa:** Ejecuta tus agentes de código o chats en el Equipo 1 (`127.0.0.1:4667/v1`) mientras la inferencia pesada corre en la GPU del Equipo 2 a través de un túnel LAN cifrado con mTLS.
- **Modelos distintos calientes en cada PC:** Enruta peticiones ligeras a un modelo rápido y peticiones complejas o de contexto largo a un modelo pesado repartido entre tus equipos, manteniendo afinidad por conversación.
- **Paralelismo y *failover* transparente:** Atiende peticiones concurrentes entre nodos con colas acotadas, cancelación instantánea a mitad de *streaming*, pausa/drenado limpio de nodos y *failover* automático antes del primer token si un Worker se apaga.
- **Medición honesta de red LAN (`bench-net`):** Mide `RTT` (`p50`/`p95`), *jitter* y ancho de banda cifrado real sobre mTLS con semáforo Verde / Amarillo / Rojo y protección anti-interferencia (jamás compite con una inferencia activa).
- **Seguridad endurecida para LAN privada:** Cero telemetría, cero tráfico WAN, rechazo de IPs públicas e IPv4-mapped IPv6, mTLS TLS 1.3 obligatorio (`rustls` + `ring`) con *certificate pinning* mutuo Ed25519, emparejamiento dual resistente a MITM (código visual de 8 caracteres + SAS por TLS exporter, o token CLI de 1 línea de un solo uso), almacenes *fail-closed* y cero fugas de prompts o secretos en logs.
- **Vista Simple + Modo Avanzado + App ligera en bandeja:** Interfaz bilingüe (`es`/`en`) WCAG 2.1 AA con CSP estricta servida desde memoria, app Tauri 2 ligera (cero código de red LAN) para Equipo 1 y CLI *headless* (`--no-ui`) para Equipo 2.

### Qué **NO** hace todavía en `v0.1.2`

- **Todavía no suma VRAM/RAM entre varias PCs:** La inferencia distribuida experimental (`Modo B` tunelizando `llama.cpp rpc-server` sobre mTLS) corresponde a la **Fase Post-MVP (Etapa 10)** y quedará condicionada a mediciones reales en Gigabit Ethernet, ya que el Wi-Fi no sostiene repartir capas/tensores sin penalizaciones severas.
- **Nunca expone tus modelos a internet:** `/v1/*` y `/api/*` escuchan estrictamente en `127.0.0.1`, y `llama-server`/`ollama serve` permanecen estrictamente en `127.0.0.1`.

---

## Capturas de pantalla

> Las capturas se adaptan automáticamente al tema claro/oscuro de GitHub y muestran una configuración de 2 PCs en LAN privada (`Workstation-Laptop` + `Desktop-RTX`).

### Vista Simple — Panel principal y medición real de red LAN

Dirección local única compatible con OpenAI (`127.0.0.1:4667/v1`), selector de regla de enrutado, equipos conectados en LAN privada (incluyendo el puente de solo lectura con SpeedIA Desktop) y resultados reales de `bench-net` sobre mTLS (`RTT p50/p95`, *jitter* y ancho de banda).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/dashboard-es-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/dashboard-es-light.webp" />
    <img src="docs/screenshots/dashboard-es-light.webp" alt="Panel principal de SpeedIA Router en Vista Simple mostrando la dirección local, presets de enrutado, PCs conectadas en LAN y veredicto Verde del benchmark de red" width="880" />
  </picture>
</p>

### Emparejamiento seguro mTLS (`+ Añadir otra PC`)

Emparejamiento resistente a MITM en LAN privada con descubrimiento de presencia por mDNS, aviso de Firewall de Windows en Red Privada, código visual de 8 caracteres + verificación SAS por TLS 1.3 exporter, o token CLI de 1 línea para Workers *headless* en Linux.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/pairing-es-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/pairing-es-light.webp" />
    <img src="docs/screenshots/pairing-es-light.webp" alt="Diálogo Añadir otra PC de SpeedIA Router mostrando descubrimiento mDNS en LAN, aviso de firewall privado y código de emparejamiento de 8 caracteres" width="820" />
  </picture>
</p>

### Modo Avanzado — Alias en cascada (`fallback-chain`) y claves por aplicación

Define cadenas ordenadas de respaldo entre PCs y modelos (`coding-pro`, `quick-chat`), y crea claves locales `spdr-*` aisladas por cliente (OpenCode, Continue, Cline, Open WebUI) con tope opcional de `max_tokens` y recetas listas para pegar.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/advanced-aliases-agents-es-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/advanced-aliases-agents-es-light.webp" />
    <img src="docs/screenshots/advanced-aliases-agents-es-light.webp" alt="Modo Avanzado de SpeedIA Router mostrando alias integrados, reglas personalizadas fallback-chain y claves de aplicaciones spdr-*" width="880" />
  </picture>
</p>

### Modo Avanzado — Observabilidad en vivo y diagnóstico local (`Doctor`)

Métricas agregadas en tiempo real de `RTT`, `TTFT`, `tok/s` y colas con cero texto de prompts en logs, junto con el diagnóstico de motores en loopback (`llama-server`, `ollama serve`) y alcanzabilidad TCP de nodos LAN.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/advanced-observability-doctor-es-dark.webp" />
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/advanced-observability-doctor-es-light.webp" />
    <img src="docs/screenshots/advanced-observability-doctor-es-light.webp" alt="Panel de Observabilidad en vivo de SpeedIA Router con insignia Cero texto de prompts y diagnóstico Doctor" width="880" />
  </picture>
</p>

---

## Descargas y verificación

Descarga los paquetes oficiales desde **GitHub Releases**:
- <https://github.com/DAHL13/SpeedIA-Router/releases>

### ¿Qué paquete instalar en cada PC?

| Equipo | Rol | Paquete recomendado |
| --- | --- | --- |
| **Equipo 1 (PC principal / portátil)** | Coordinador (App de escritorio + bandeja del sistema + Panel Web + API `/v1/*`) | **Windows x64:** `SpeedIA-Router-0.1.2-windows-x64-setup.exe` (instalación por usuario sin admin, selector `es`/`en`), `SpeedIA-Router-0.1.2-windows-x64.msi` o `SpeedIA-Router-0.1.2-windows-x64-portable.zip` |
| **Equipo 2 (PC con GPU / servidor casero)** | Worker *headless* ligero (ejecuta `llama-server` / `ollama serve` en `127.0.0.1` + `speedia-router serve --mode worker --no-ui`) | **Windows x64:** `SpeedIA-Router-0.1.2-windows-x64-cli.zip`<br>**Linux x86_64:** `SpeedIA-Router-0.1.2-linux-x86_64-cli.tar.gz` |

> **Aviso honesto de Windows SmartScreen:** Las compilaciones comunitarias de código abierto actualmente **no cuentan con firma digital comercial** (certificado EV). Es normal que Windows SmartScreen muestre *"Windows protegió su PC / Editor desconocido"* en el primer inicio. **Verifica siempre el hash SHA-256** contra el archivo `SHA256SUMS.txt` de GitHub Releases antes de pulsar *Más información -> Ejecutar de todas formas*, o compila directamente desde el código fuente.

### Verificar `SHA256SUMS.txt` antes de ejecutar

**Windows (PowerShell):**
```powershell
Get-FileHash -Algorithm SHA256 .\SpeedIA-Router-0.1.2-windows-x64-setup.exe
Get-Content .\SHA256SUMS.txt
```

**Linux:**
```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

---

## Inicio rápido (Equipo 1 + Equipo 2)

### 1. En el Equipo 2 (Worker con GPU)

1. Inicia `llama-server` (`127.0.0.1:8080`) y/o `ollama serve` (`127.0.0.1:11434`) en loopback local.
2. **Opción fácil (CLI interactivo guiado, estilo asistente):** ejecuta `.\speedia-router.exe` (o haz doble clic en Windows; en Linux: `./speedia-router`). Te guiará paso a paso para verificar motores y red privada, emparejar con código/SAS o token de 1 línea y arrancar la consola viva del Worker con atajos `[P]` pausar/reanudar, `[R]` refrescar modelos y `[Q]` detener.
3. **Opción directa por comandos (scripts / SSH):**
   - Comprueba la red privada y motores con `.\speedia-router.exe doctor`.
   - Abre una ventana de emparejamiento de 120 segundos (imprime a la vez el código visual `XXXX-XXXX` y el token CLI `spdr-pair-v1:...`):
     ```powershell
     .\speedia-router.exe pair listen --role worker --name "PC-GPU"
     ```
     *(En Linux: `./speedia-router pair listen --role worker --name "Linux-GPU"`)*
   - Una vez emparejado, arranca el demonio Worker *headless* (sin abrir puerto de Panel Web ni crear `local.token`):
     ```powershell
     .\speedia-router.exe serve --mode worker --no-ui
     ```

### 2. En el Equipo 1 (Tu portátil o PC de trabajo)

1. Abre **SpeedIA Router** (`speedia-router-app.exe` desde el instalador/ZIP portable, o `speedia-router serve --mode both --open-panel`).
2. Pulsa **+ Añadir PC**, introduce el código del Equipo 2 (confirmando que el SAS coincide en ambas pantallas) o pega el token CLI `spdr-pair-v1:...`.
3. Pulsa **Probar velocidad LAN** para medir el `RTT`, *jitter* y ancho de banda cifrado real.
4. Conecta tus herramientas de IA a `http://127.0.0.1:4667/v1` (crea claves `spdr-*` por app en **Modo Avanzado -> Apps / Agentes**).

---

## Recetas de conexión de clientes (`http://127.0.0.1:4667/v1`)

> **Consejo para GPUs de 8 GB:** Crea una clave dedicada por agente en **Modo Avanzado -> Apps / Agentes** y configura un límite `max_tokens_cap` (por ejemplo `1024` o `2048`) para evitar saturar la VRAM con respuestas descontroladas.

### OpenCode

```json
{
  "$schema": "https://opencode.ai/config.json",
  "provider": {
    "speedia-router": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "SpeedIA Router (LAN)",
      "options": {
        "baseURL": "http://127.0.0.1:4667/v1",
        "apiKey": "spdr-opencode-..."
      },
      "models": {
        "auto": { "name": "SpeedIA Auto" },
        "speedia/fast": { "name": "SpeedIA Fast" },
        "speedia/heavy": { "name": "SpeedIA Heavy" }
      }
    }
  }
}
```

### VS Code + Continue (`config.yaml`)

```yaml
models:
  - name: SpeedIA Router (Auto)
    provider: openai
    apiBase: http://127.0.0.1:4667/v1
    apiKey: spdr-continue-...
    model: auto
    defaultCompletionOptions:
      maxTokens: 1024
```

### Cline / Roo Code

- **API Provider:** `OpenAI Compatible`
- **Base URL:** `http://127.0.0.1:4667/v1`
- **API Key:** `spdr-cline-...`
- **Model ID:** `auto` (o `speedia/heavy`, `speedia/fast`, o el nombre exacto de un modelo)

### Open WebUI

- **URL base de API OpenAI:** `http://127.0.0.1:4667/v1`
- **API Key:** `spdr-openwebui-...`
- Pulsa **Actualizar modelos** para cargar `auto`, `speedia/fast`, `speedia/heavy` y todos los modelos detectados en tu LAN.

---

## Arquitectura del workspace

| Componente | Responsabilidad |
| --- | --- |
| `crates/speedia-router-protocol` | 100 % puro (sin red ni disco): `NETWORK_VERSION`, contratos JSON versionados (`speedia.router_*.v1`), validador `speedia-hw-profile` v1 y mensajes *wire* acotados. |
| `crates/speedia-router-core` | Rutas (`ProjectDirs` + `portable.flag`), lector de solo lectura de `SpeedIA-Desktop`, persistencia atómica solo-propietario (`D18`), `InstanceLock`, `PeerStore` y `AgentStore` *fail-closed*, `RoutingEngine` puro, `NetBenchStore` y `MetricsRegistry`. |
| `crates/speedia-router-net` | Filtro estricto de LAN privada, mTLS TLS 1.3 (`rustls` + `ring`), emparejamiento dual, conectores loopback `llama.cpp`/`Ollama`, `WorkerAgent`, `Coordinator`, *heartbeat* pasivo, `net_bench` activo, API OpenAI `/v1/*` endurecida y API de control local `/api/*`. |
| `crates/speedia-router` | Binario unificado CLI/demonio `speedia-router` con Panel Web embebido en compilación (cero dependencias GUI/Tauri; funciona *headless* en Linux y Windows). |
| `src-tauri` (`speedia-router-app`) | Ventana de escritorio ligera Tauri 2 + bandeja bilingüe (cero dependencias LAN/TLS/reqwest; contención de procesos mediante Job Object / grupos de procesos). |
| `ui` | Panel Web único en React 19 + TypeScript + Vite 8 + Tailwind CSS v4, bilingüe (`es`/`en`), CSP estricta y accesibilidad WCAG 2.1 AA. |

---

## Compilar, probar y empaquetar desde el código fuente

### Requisitos previos

- **Rust** (`stable`, edición 2024, con `rustfmt` y `clippy`).
- **Node.js** (`22+` / `24`) para compilar `ui/`.
- **Windows:** Microsoft C++ Build Tools (no requiere `cmake` ni `nasm` — `rustls` usa `ring`). Opcionalmente NSIS 3 + WiX v3 para generar instaladores `.exe` / `.msi`.
- **Linux (solo compilación de escritorio):** `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf` (no requeridos para el binario CLI *headless* `speedia-router`).
- **Auditoría:** `cargo-audit`, `cargo-deny` y Python 3.

### Comandos de verificación y empaquetado

```powershell
# 1. Compilar y probar UI (incluye WCAG 2.1 AA con axe-core y verificación CSP)
Push-Location ui
npm ci
npm run typecheck
npm run test
npm run build
npm audit --audit-level=moderate
Pop-Location

# 2. Formato, lint, tests y auditoría de dependencias Rust
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --lib --bins -- -D warnings -D clippy::unwrap_used
cargo build --locked -p speedia-router
cargo test --locked --workspace
cargo deny check
cargo audit
python scripts/generate-third-party-licenses.py --check

# 3. Empaquetado reproducible de release (salida en dist/release/, ignorado por Git)
./scripts/package-windows.ps1   # Windows x64: setup.exe, .msi, portable.zip, cli.zip, SHA256SUMS.txt
# bash ./scripts/package-linux.sh  # Linux x86_64: cli.tar.gz, SHA256SUMS-linux.txt
```

---

## Documentación y políticas

- [Guía de pruebas manuales en 2 PCs reales (Wi-Fi y Ethernet)](docs/manual-testing.md)
- [Reporte de auditoría integral MVP v0.1.0](docs/audit/AUDITORIA_MVP_v0.1.0.md)
- [Política de seguridad y modelo de amenazas LAN](SECURITY.md)
- [Sistema de diseño](docs/design/SPEEDIA_DESIGN_SYSTEM.md)
- [Activos oficiales de marca (`assets/brand/router/`)](assets/brand/router/)
- [Contexto del proyecto y plan de arquitectura](docs/plan/00_CONTEXTO_ROUTER.md)
- [Registro de progreso por etapas](docs/plan/PROGRESO.md)
- [Guía para contribuir (en inglés)](CONTRIBUTING.md)
- [Historial de cambios (CHANGELOG)](CHANGELOG.md)
- [Licencias de software de terceros](THIRD_PARTY_LICENSES.txt)
- [Licencia (MIT)](LICENSE)
- Sitio web oficial: <https://speedia-web.pages.dev/es/router/>
- Repositorio: <https://github.com/DAHL13/SpeedIA-Router>
