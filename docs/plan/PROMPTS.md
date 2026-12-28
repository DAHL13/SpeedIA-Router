# Prompts de arranque — SpeedIA Router

Abre una conversación nueva por etapa y pega el prompt correspondiente. Asegúrate de estar trabajando en el repositorio `SpeedIA-Router` con `docs/plan/`, `docs/design/` y `assets/brand/router/` presentes.

## Etapa 0 — Base del repositorio y contratos

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_0_base.md.
Ejecuta únicamente la Etapa 0 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 1 — Seguridad LAN, mTLS y emparejamiento dual

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_1_seguridad-lan-mtls.md.
Ejecuta únicamente la Etapa 1 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 2 — Worker (`llama.cpp` + `Ollama`) y descubrimiento LAN

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_2_worker-motores-mdns.md.
Ejecuta únicamente la Etapa 2 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 3 — Coordinador, enrutamiento inteligente y API compatible con OpenAI

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_3_enrutador-api-openai.md.
Ejecuta únicamente la Etapa 3 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 3A — Remediación Auditoría 1 (1/3: Seguridad LAN, pairing, roles mTLS y Worker)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_1_etapas_0_3.md y docs/plan/ETAPA_3A_auditoria1-red-seguridad-worker.md.
Ejecuta únicamente la Etapa 3A siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_1_etapas_0_3.md, haz commit, entrégame el reporte y detente.
```

## Etapa 3B — Remediación Auditoría 1 (2/3: Coordinador, framing mTLS, enrutador y políticas)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_1_etapas_0_3.md y docs/plan/ETAPA_3B_auditoria1-coordinador-enrutador.md.
Ejecuta únicamente la Etapa 3B siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_1_etapas_0_3.md, haz commit, entrégame el reporte y detente.
```

## Etapa 3C — Remediación Auditoría 1 (3/3: Refactor estructural `main.rs` y `pairing.rs`)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_1_etapas_0_3.md y docs/plan/ETAPA_3C_auditoria1-refactor-estructural.md.
Ejecuta únicamente la Etapa 3C siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_1_etapas_0_3.md, haz commit, entrégame el reporte y detente.
```

## Etapa 4 — Medidor honesto de red LAN y métricas en vivo

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_4_medidor-red-metricas.md.
Ejecuta únicamente la Etapa 4 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 5 — API local endurecida (`hyper`) y UI Vista Simple

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_5_api-local-y-ui-simple.md.
Ejecuta únicamente la Etapa 5 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 6 — UI Modo Avanzado, i18n `es`/`en`, WCAG AA y embebido

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_6_ui-avanzada-i18n-wcag.md.
Ejecuta únicamente la Etapa 6 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 6A — Remediación Auditoría 2 (1/2: Correcciones API local, bench, CLI y UI)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_2_etapas_4_6.md y docs/plan/ETAPA_6A_auditoria2-correcciones-api-bench-ui.md.
Ejecuta únicamente la Etapa 6A siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_2_etapas_4_6.md, haz commit, entrégame el reporte y detente.
```

## Etapa 6B — Remediación Auditoría 2 (2/2: Refactor estructural `coordinator`, `local_api` y UI)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_2_etapas_4_6.md y docs/plan/ETAPA_6B_auditoria2-refactor-estructural.md.
Ejecuta únicamente la Etapa 6B siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_2_etapas_4_6.md, haz commit, entrégame el reporte y detente.
```

## Etapa 7 — App ligera Tauri 2 + bandeja y CLI `--no-ui`

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_7_app-tauri-y-cli-worker.md.
Ejecuta únicamente la Etapa 7 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 7A — Remediación Auditoría 3 (Tauri, bandeja, supervisor y locks)

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md, docs/audit/AUDITORIA_3_etapa_7.md y docs/plan/ETAPA_7A_auditoria3-tauri-tray-supervisor.md.
Ejecuta únicamente la Etapa 7A siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md, CHANGELOG.md y docs/audit/AUDITORIA_3_etapa_7.md, haz commit, entrégame el reporte y detente.
```

## Etapa 8 — Auditoría integral, empaquetado multiplataforma y MVP `v0.1.0`

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_8_auditoria-empaquetado-mvp.md.
Ejecuta únicamente la Etapa 8 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 9 — Post-MVP (Fase 1.1): TOTP opcional y puerta segura `SpeedIA Mobile`

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/design/SPEEDIA_DESIGN_SYSTEM.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_9_totp-y-puerta-movil.md.
Ejecuta únicamente la Etapa 9 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```

## Etapa 10 — Fase 2 experimental (Modo B): Túnel mTLS sobre `llama.cpp rpc-server`

```text
Lee docs/plan/00_CONTEXTO_ROUTER.md, docs/plan/PROGRESO.md y docs/plan/ETAPA_10_fase2-sharding-rpc.md.
Ejecuta únicamente la Etapa 10 siguiendo las reglas del contexto.
Al terminar: actualiza PROGRESO.md y CHANGELOG.md, haz commit, entrégame el reporte y detente.
```
