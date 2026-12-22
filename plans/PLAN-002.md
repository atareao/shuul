---
# PLAN-002 — @ipMatchF con listas de IPs gestionadas por la app

- **Issue:** #156
- **Change OpenSpec:** `openspec/changes/waf-ipmatchf-ip-lists/`
- **Fase:** F2c-t (cierre de F2c) · `WAF-ROADMAP.md` §5
- **Rama:** `feature/waf-ipmatchf-ip-lists` (desde `develop`)
- **Fecha:** 2026-12-18

## Objetivo

Cerrar F2c implementando el operador `@ipMatchF`. Matchea por **nombre** contra una **lista de IPs/CIDR reutilizable** persistida en la BD y gestionada por la app. Coraza lo resuelve desde un fichero; Shuul no tiene ficheros de reglas, así que el «fichero» es una entidad de la app.

## Decisiones (aprobadas por el usuario 2026-12-18)

- **D1 — Semántica:** lista **gestionada por la app** (BD + UI), no fichero en disco.
- **D2 — Borrado** de una lista referenciada: **bloqueado (409)**.
- **D3 — Renombrado** de lista: **permitido con cascada** (`UPDATE rule_conditions.pattern`).
- **D4 (arquitecto) — Resolución:** `Operator::IpMatchF { name, networks }` con **instantánea** resuelta en la carga (mismo patrón que `Operator::Pm`). El matcheo sigue autocontenido (sin cambio de firma de `evaluate`).
- **D5 (arquitecto) — Referencia por nombre** (canónico = columna `pattern`).
- **D6 (arquitecto) — Fail-safe de lectura:** lista ausente → condición con conjunto vacío → **no casa + `debug!`** (evita descartar la fila, que dejaría la regla sin condiciones).

## Mapa arquitectónico (ficheros implicados)

- `backend/migrations/<ts>_create_ip_lists.up.sql` / `.down.sql` — tablas `ip_lists` y `ip_list_entries`.
- `backend/src/models/ip_list.rs` (nuevo) — `IpList`, CRUD, validación CIDR, cascada de rename, guarda 409.
- `backend/src/models/mod.rs` — `AppState.ip_list_store` + carga al arranque.
- `backend/src/http/ip_list.rs` (nuevo) + `http/mod.rs` — rutas `/api/v1/ip-lists`.
- `backend/src/models/condition.rs` — variante `IpMatchF`, `name()`, `pattern()`, rama de matcheo.
- `backend/src/models/rule.rs` — `ip_match_f_from_pattern`, `operator_from_row`, `ConditionInput::compile` (recibe el store), `compile_conditions`.
- `frontend/src/models/rule.ts` — catálogo `@ipMatchF`; `frontend/src/api/ipLists.ts` (nuevo); página de listas; `ConditionEditor` (selector de lista).
- Specs: delta en `openspec/specs/rule-matching/spec.md` y `openspec/specs/rules/spec.md`; nueva capability `ip-lists`.
- Docs: `docs/ip-lists.md` (nuevo), `docs/arquitectura-backend.md`, `docs/frontend-convenciones.md`, `USER-GUIDE.md`, `WAF-ROADMAP.md`.

## Tareas

Ver `openspec/changes/waf-ipmatchf-ip-lists/tasks.md`. Fases: 0 base · 1 RED · 2 GREEN · 3 refactor + auditoría · 4 documentación · 5 archive + PR.

## Gates

`cargo test` · `cargo clippy -- -D warnings` · `cargo fmt --check` · `pnpm vitest run` · `pnpm tsc -b` · `pnpm eslint .` · `openspec validate --strict`.
---