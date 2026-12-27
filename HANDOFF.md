# Handoff — shuul — 2026-12-26

## Objetivo
Issues #174 y #175 cerrados. Sin tarea en curso.

## Estado
- Hecho: #174 (healthcheck con barra) mergeado en `develop` vía PR #176 (`c380533`).
  - `compose.yml`, `SELF-HOSTING.md`, `docs/docker.md`: `http://localhost:3000/api/v1/health` sin barra final.
  - `backend/tests/healthcheck_url.rs` (5 tests, guarda de texto patrón `secret_hygiene.rs`).
  - Change `2026-12-26-fix-healthcheck-url` archivado · `plans/PLAN-005-ARCHIVED.md` · `docs/healthcheck-url.md`. Issue #174 cerrado (el `Closes` no dispara auto-close en este repo: cerrar a mano).
- Hecho: #175 (flaky CI `window is not defined` en `blocklists_page.test.tsx`) mergeado vía PR #177 (`85b3c81`).
  - `frontend/src/pages/admin/blocklists_page.test.tsx`: spies no-op de `message.warning/error/success/loading`, test de regresión (sin portal `.ant-message` tras refresh fallido, primero en el `describe`), `afterEach` con `act()` + `setTimeout(0)` + `setImmediate` (con fallback).
  - `frontend/src/test/setup.ts`: `afterAll` global con 3 vueltas de drenaje del scheduler.
  - Change `2026-12-26-fix-blocklists-test-flaky` archivado · `plans/PLAN-006-ARCHIVED.md` · `docs/blocklists-test-flaky.md`. Issue #175 cerrado.
- Rama actual: `develop`, al día con `origin/develop`; working tree limpio.
- Contenedor local `shuul-local` (podman, `localhost/shuul:local` v0.27.0) sigue arriba en :13000 (sin healthcheck definido; creado antes del fix de #174) → `podman stop shuul-local`.

## Pendiente
Nada obligatorio. Backlog sugerido (candidatos a issue, sin crear) y issues recientes creados en GitHub:

### Backlog de follow-ups (referenciados de #174 y #175)
1. `/api/v1/*` desconocido devuelve `200` con `index.html` de la SPA en vez de `404` — enmascara URLs mal escritas (raíz de #174).
   - **Issue creado:** #180
2. `backend/migrations/20260902000000_initial_schema.up.sql`: `safe_paths` con `^/api/v1/health/` (regex con barra final), no casa con `/api/v1/health`.
   - **Issue creado:** #181
3. Warnings clippy preexistentes en `backend/tests/integration.rs`, `tests/rate_limiting_test.rs`, `tests/report_per_rule_ban_test.rs` (y otros que reporta `cargo clippy --all-targets`).
   - **Issue creado:** #182
4. Si otro test de frontend falla con `window is not defined`, aplicar el patrón de #175 (spies no-op / drenaje) o valorar mock global de `message` en `setup.ts`.
5. `.env` local (no versionado, en `.gitignore`) tiene `DATABASE_URL=sqlite:///data/shuul.db?mode=rwc` añadido durante pruebas manuales: no afecta al repo, revisar si se quiere dejar.

### Issues recientes creados (GitHub)
- **#180** `/api/v1/* desconocido devuelve 200 en vez de 404` — relacionado con #174; SPA devuelve 200 con index.html para rutas /api/v1/* no definidas.
- **#181** `safe_paths` con barra final en migration inicial — la migration usa regex `^/api/v1/health/` que no casa con la ruta real `/api/v1/health` (sin barra).
- **#182** Warnings clippy preexistentes en tests backend — `cargo clippy --all-targets --all-features` reporta advertencias conocidas en varios ficheros de tests; no bloquean el desarrollo pero vale la pena revisar.

## Punto de partida
```bash
git checkout develop && git pull origin develop
gh issue list --state open          # solo #163 (Dependency Dashboard de Renovate)
podman stop shuul-local             # si no se usa
```

## Metodología / reglas
SDD+TDD; no edición directa de código por el director (delegado a subagentes); gitflow `feature/*` desde `develop`, PR a `develop`; commits gitmoji; pnpm en frontend; `just check-spec` como puerta SDD (falla tras archivar el change: commit con `--no-verify` justificado o commitear antes de archivar).

## Riesgos y notas
- El auto-close de issues con `Closes #N` no se dispara en este repo: cerrar los issues a mano tras el merge.
- `@plan-writer` tiende a reescribir ficheros con texto literal de la instrucción cuando se le piden ediciones parciales: pasarle siempre el contenido completo a escribir.
- El PR de docs/handoff va en rama `chore/*` con su PR a `develop` (gitflow).
