# SpeedIA Router — Etapa 9 (Post-MVP / Fase 1.1): TOTP opcional y puerta segura para `SpeedIA Mobile`

> **Antes de empezar:** lee `docs/plan/00_CONTEXTO_ROUTER.md`, `docs/design/SPEEDIA_DESIGN_SYSTEM.md` y `docs/plan/PROGRESO.md`. Esta etapa es **Post-MVP** (requiere Etapa 8 completada y confirmación explícita del usuario). Ejecuta únicamente esta etapa y detente al terminar.

**Objetivo:** añadir el candado administrativo **TOTP opcional** (estándar abierto **RFC 6238**, 100 % offline, compatible con Google Authenticator, Aegis, Bitwarden, Ente Auth, etc.) apagado por defecto para equipos compartidos u oficinas pequeñas, y activar el contrato de emparejamiento por QR y roles mTLS **`observer` / `controller`** listo para una futura app **`SpeedIA Mobile`** sin abrir HTTP sin cifrar en el Wi-Fi.

---

## Tareas

- [ ] **Candado administrativo TOTP opcional (RFC 6238, 100 % offline, apagado por defecto):**
  - Implementación auditable (crate compatible con `MIT`/`deny.toml` o HMAC-SHA1 RFC 6238 puro) con ventana estándar de 30 s, tolerancia ±1 paso para deriva de reloj y **protección anti-replay** (un código de 6 dígitos ya usado no puede reutilizarse en la misma ventana).
  - Almacenamiento seguro del secreto TOTP con permisos `0o600`/DACL NTFS (nunca en logs) y **8 códigos de recuperación de un solo uso** almacenados como hashes verificados en tiempo constante (con flujo claro de desactivación local física en caso de pérdida del teléfono).
  - **Acciones protegidas cuando TOTP está activo:** abrir ventana de emparejamiento / añadir un nuevo nodo Worker o cliente, revocar nodos, crear o borrar claves de agentes, y modificar opciones de seguridad. *(No estorba el flujo diario de inferencia `/v1/*` ni la lectura `observation`).*
  - Bloqueo temporal tras 5 intentos TOTP erróneos.
  - **Flujo UI en Modo Avanzado:** activar TOTP mostrando QR local generado **100 % en cliente/local** (cero servicios externos) + clave manual Base32 + verificación del primer código + descarga/copiado obligatorio de los 8 códigos de recuperación antes de confirmar activación.
- [ ] **Puerta mTLS segura para clientes remotos / futura `SpeedIA Mobile`:**
  - Aprovechar la separación `observation` vs. `administration` creada en Etapa 5 y los roles `observer` (solo ver progreso, nodos, métricas `RTT`/`TTFT`/`tok/s` sin texto de prompts) y `controller` (observación + acciones permitidas con confirmación TOTP si está activo) del protocolo mTLS.
  - Flujo de emparejamiento **«Añadir dispositivo móvil (QR mTLS)»**:
    - Genera un QR efímero de un solo uso (TTL 120 s) con el mismo formato del token de emparejamiento de Etapa 1 (`ip:port` + huella SHA-256 completa del certificado del Coordinador + secreto de 128 bits + rol elegido `observer` o `controller`).
    - **Regla de seguridad estricta:** jamás abrir el Panel Web en HTTP plano hacia la LAN; todo cliente remoto de observación/control entra exclusivamente sobre **mTLS TLS 1.3** con *certificate pinning* mutuo y revocación individual de 1 clic si se pierde el teléfono.
    - Si se añade un cambio de protocolo en el cable mTLS, documentar y evaluar incremento de `NETWORK_VERSION`.
  - Documentar el contrato completo de cliente mTLS en `docs/MOBILE_PROTOCOL.md` para que el futuro repositorio `SpeedIA-Mobile` pueda implementarlo sin ambigüedades.
- [ ] **Simulador de cliente móvil en pruebas herméticas CI:**
  - Añadir un cliente mTLS de prueba en `tests/` que simula el escaneo del QR, se empareja con rol `observer` (comprobando que lee estado/métricas en vivo pero recibe rechazo al intentar revocar un nodo o crear claves) y con rol `controller` (comprobando que exige TOTP cuando está activo y queda desconectado al instante tras revocar el dispositivo).

---

## Criterios de aceptación (verificables en CI)

1. **Tests TOTP deterministas (con reloj inyectado):**
   - Genera y valida códigos RFC 6238 contra vectores de prueba oficiales; rechaza reutilización del mismo código en la misma ventana; bloquea tras 5 fallos.
   - Con TOTP activo, intentar añadir/revocar un nodo o crear clave sin código TOTP válido es rechazado; con código válido o código de recuperación (de un solo uso) funciona y consume el código de recuperación.
   - Con TOTP apagado (valor por defecto), la UX de Etapas 0–8 no sufre ninguna fricción adicional.
2. **Tests mTLS de roles `observer` / `controller`:**
   - Emparejamiento vía payload QR de un solo uso (expira a los 120 s, no reutilizable).
   - Un cliente `observer` lee estado, nodos y métricas sin recibir texto de prompts, y recibe rechazo en toda acción mutante (`administration`).
   - Un cliente `controller` respeta TOTP si está habilitado y pierde acceso inmediato al ser revocado.
3. **Privacidad y accesibilidad:** ningún secreto TOTP, código de recuperación ni payload QR aparece en logs; los nuevos diálogos UI (QR TOTP, códigos de recuperación y QR móvil) cumplen **WCAG 2.1 AA (`axe-core` 0 violaciones)** y paridad `es`/`en`.
4. Toda la batería de calidad (`npm`, `cargo fmt`, `clippy::unwrap_used`, `cargo test`, `cargo deny`, `cargo audit`) pasa en verde.

---

## Al terminar

1. Verifica todos los criterios de aceptación con comandos reales.
2. Actualiza `docs/plan/PROGRESO.md` y `CHANGELOG.md`.
3. Haz commit con Conventional Commits.
4. Entrega el reporte (Sección 12 de `00_CONTEXTO_ROUTER.md`) y detente. No empieces la Etapa 10 sin confirmación explícita.
