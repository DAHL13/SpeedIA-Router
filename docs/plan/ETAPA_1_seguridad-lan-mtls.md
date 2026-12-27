# SpeedIA Router — Etapa 1: Seguridad LAN, transporte mTLS y emparejamiento dual

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md` (especialmente la Sección 5) y `docs/plan/PROGRESO.md`. Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** construir la frontera criptográfica de red local: identidades Ed25519 por nodo, transporte **mTLS sobre TLS 1.3 (`rustls` + `ring`)**, filtro estricto de rangos LAN privados, almacén de pares *fail-closed*, **emparejamiento dual anti-MITM** (código manual `K7P4-M9X2` + confirmación de huella TLS exporter, y token CLI de 1 línea) y revocación inmediata por nodo.

---

## Tareas

- [ ] **Identidad del nodo y certificados X.509 (`speedia-router-net`):**
  - Generar automáticamente al primer arranque un par de claves **Ed25519** y certificado autofirmado X.509 v3 persistido de forma atómica en `node_identity.json` / archivo de clave con permisos `0o600` (Unix) / DACL NTFS solo propietario (Windows).
  - Derivar `node_id` determinista desde el SHA-256 DER del certificado.
  - Verificar que las dependencias elegidas (`rustls` con **`ring`**, `rcgen` o equivalente auditado) compilen en Windows MSVC sin `cmake`/`nasm` y pasen `cargo deny check`.
- [ ] **Filtro estricto de red LAN privada:**
  - Implementar validador de direcciones IP que permita **únicamente** rangos privados RFC 1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) e IPv6 ULA/link-local (`fc00::/7`, `fe80::/10`).
  - Permitir loopback (`127.0.0.1` / `::1`) **únicamente** bajo bandera explícita de laboratorio/tests (`allow_loopback_for_tests`, nunca activa por defecto en producción).
  - Rechazar direcciones públicas WAN, multicast o no especificadas tanto al aceptar conexiones entrantes como al iniciar conexiones salientes.
- [ ] **Transporte mTLS (TLS 1.3 obligatorio) con *certificate pinning* mutuo:**
  - Verificador personalizado de certificados `rustls` (lado cliente y lado servidor) que exija TLS 1.3 y compare la huella SHA-256 exacta del certificado del par contra `paired_peers.json` en estado `active` (usando comparación en tiempo constante `subtle::ConstantTimeEq`).
  - Límite de conexiones concurrentes, timeouts de handshake, tope de tamaño de frame y comprobación de compatibilidad de `NETWORK_VERSION` al conectar.
  - **Revocación inmediata:** `revoke_peer(node_id)` marca el par como `revoked` (persistido atómicamente), cierra conexiones activas de ese par y rechaza cualquier reconexión sin afectar a otros nodos.
  - **Fail-closed:** si `paired_peers.json` existe pero está corrupto o ilegible, ponerlo en cuarentena `.corrupt.*.bak` y rechazar toda conexión LAN hasta intervención del usuario (nunca caer a «aceptar cualquiera»).
- [ ] **Emparejamiento dual resistente a MITM y fuerza bruta:**
  - **Máquina de estados con reloj inyectable** (para tests 100 % deterministas en CI sin `sleep` largos):
    - Ventana de emparejamiento cerrada por defecto; al abrirse expira a los **120 segundos** y se bloquea tras **5 intentos fallidos** (lockout temporal).
  - **Flujo A — Visual/manual (70 %):**
    - El Worker genera código temporal de **8 caracteres** sin caracteres confusos (`23456789ABCDEFGHJKMNPQRSTUVWXYZ`, formateado `XXXX-XXXX`, ej. `K7P4-M9X2`) usando RNG criptográfico del SO (`getrandom`).
    - El Coordinador se conecta al endpoint de emparejamiento por TLS 1.3, presenta el código temporal (verificado en tiempo constante) y su certificado.
    - Ambos extremos derivan el **código corto de verificación (SAS)** desde `Connection::export_keying_material` (RFC 5705, etiqueta única `speedia-router-pair-sas-v1` + huellas ordenadas) y lo muestran para confirmación visual. Solo tras la confirmación explícita del Worker, ambos fijan mutuamente sus certificados en `paired_peers.json`.
  - **Flujo B — Token CLI de 1 línea (30 % / Equipo 2 sin pantalla):**
    - El Worker genera un token efímero de un solo uso (`spdr-pair-v1:<base64url>`) con `ip:port` + huella SHA-256 completa del certificado del Worker + secreto de 128 bits (TTL 120 s, 1 solo uso).
    - El Coordinador verifica el certificado del Worker contra la huella incrustada en el token (cero riesgo MITM) y completa el *pinning* mutuo automáticamente.
- [ ] **Subcomandos CLI iniciales (`speedia-router`):**
  - `speedia-router pair listen` (abre ventana de emparejamiento mostrando código `XXXX-XXXX` y token CLI de 1 línea).
  - `speedia-router pair join <ip:port>` (flujo visual con código + confirmación SAS) y `speedia-router pair join --token <token>` (flujo CLI de 1 línea).
  - `speedia-router peers list` y `speedia-router peers revoke <node_id>`.
- [ ] **Seguridad de logs:** asegurar que códigos `XXXX-XXXX`, tokens `spdr-pair-v1:...`, claves privadas y secretos jamás aparezcan en `tracing` / archivos de log.

---

## Criterios de aceptación (verificables en CI)

Todos los escenarios deben ejecutarse de forma hermética en `cargo test --workspace` (sin dos PCs físicas y con reloj determinista):

1. **Dos nodos en loopback (modo test)** completan el **Flujo A** (código `XXXX-XXXX` + confirmación de SAS idéntico) y luego intercambian mensajes sobre mTLS TLS 1.3.
2. **Dos nodos** completan el **Flujo B** (token de 1 línea con huella fijada) y el token no puede reutilizarse una segunda vez.
3. **Test anti-MITM:** un proxy MITM que termina TLS en medio produce **códigos SAS distintos** entre Coordinador y Worker, impidiendo el emparejamiento; y en Flujo B la conexión falla inmediatamente por desacuerdo de huella.
4. **Test anti-fuerza bruta y expiración:** 5 códigos erróneos disparan lockout y rechazan el 6.º intento incluso con código correcto; avanzar el reloj simulado 121 s invalida la ventana.
5. **Rechazo de intrusos y revocación:** un 3.º nodo no emparejado es rechazado en el handshake mTLS; revocar un nodo emparejado cierra su enlace y bloquea reconexiones mientras otro nodo emparejado sigue operando normal.
6. **Filtro LAN privada y *fail-closed*:** IPs públicas (ej. `8.8.8.8`, `2001:4860::8888`) son rechazadas; un `paired_peers.json` corrupto activa *fail-closed*.
7. **Test anti-fuga de logs:** tras ejecutar ambos flujos de emparejamiento, ninguna cadena centinela (código manual, token CLI, clave privada) aparece en el capturador de logs.
8. `cargo fmt`, `cargo clippy` (`-D clippy::unwrap_used`), `cargo deny check` y `cargo audit` en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 2.
