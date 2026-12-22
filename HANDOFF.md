# Handoff — shuul — 2026-12-18 12:10

## Objetivo
Cerrar F2c del WAF implementando el operador `@ipMatchF` (matchea por nombre contra listas de IPs/CIDR reutilizables gestionadas por la app). Tramitar la entrega por el ciclo SDD+TDD.

## Estado
- Hecho: issue **#156** abierto (punto de entrada).
- Hecho: `plans/PLAN-002.md` escrito (plan F2c-t).
- Hecho: change OpenSpec **`waf-ipmatchf-ip-lists`** creado en `openspec/changes/waf-ipmatchf-ip-lists/` (proposal, design, tasks, `.openspec.yaml` + deltas `specs/ip-lists` nueva, `specs/rule-matching` ×2 MODIFIED, `specs/rules` ×3 MODIFIED). `openspec validate --strict` limpio; `just check-spec` ✅.
- En curso: nada. Bloqueado a la espera de **aprobación del usuario** del change (Fase 1 RED no iniciada).
- Rama actual: `develop` (base: development). La rama `feature/waf-ipmatchf-ip-lists` **aún no se ha creado**.
- Working tree: `HANDOFF.md` modificado (este relevo); sin trackear `openspec/changes/waf-ipmatchf-ip-lists/` y `plans/PLAN-002.md`. **Cero código tocado.**

## Pendiente
Obtener la aprobación del usuario del change `waf-ipmatchf-ip-lists`; al aprobar, crear la rama y arrancar la Fase 1 RED (tests de contrato de `@ipMatchF` y del CRUD de listas).

## Punto de partida
- `git checkout develop && git pull origin develop`
- `git checkout -b feature/waf-ipmatchf-ip-lists`
- Marcar 0.1 y 0.2 en `openspec/changes/waf-ipmatchf-ip-lists/tasks.md`; leer proposal/design/tasks y los deltas.
- Tests (primero, RED): backend `cargo test`, frontend `pnpm vitest run`; gates `cargo clippy -- -D warnings`, `cargo fmt --check`, `pnpm tsc -b`, `pnpm eslint .`, `openspec validate waf-ipmatchf-ip-lists --strict`.

## Metodología / reglas
SDD+TDD (red-green-refactor); `just check-spec` antes de tocar código. Rama `feature/*` desde `development`; PR a `development` (gitflow + gitmoji). Frontend con `pnpm`. Prohibido que un subagente toque `openspec/specs/` con change activo. Tras cada GREEN, `cargo clippy -- -D warnings`.

## Riesgos y notas
- **Aprobación pendiente del usuario** — único bloqueo. Sin ella no se escribe código ni se crea la rama.
- Decisiones del usuario ya cerradas: D1 lista gestionada por la app; D2 borrado referenciado → **409**; D3 renombrado → **cascada**.
- Decisiones del arquitecto D4–D6 (revisar al aprobar): D4 resolución por **instantánea en la carga** (patrón `Pm`, sin cambiar `evaluate`); D5 referencia por **nombre** (= columna `pattern`); D6 lista ausente → condición **conservada con conjunto vacío → no casa + `debug!`** (no descartar la fila).
- `compile` es **pura** y `evaluate` **autocontenido** → la resolución va en carga/lectura, no en el matcheo.
- Incidente: el subagente redactor **no escribió** los 2 deltas MODIFIED que reportó; se generaron con extracción por rangos + asserts (escenarios 31+4 y 65+4, verificados). Subagentes poco fiables para markdown complejo.
- `@ipMatchF` **con migración** (a diferencia de F2c-1/2/3).
