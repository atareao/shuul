# Handoff — shuul — 2026-12-26

## Objetivo
Issue #171 cerrado (harness de migraciones de `rule_conditions_test` roto por `ip_list_entries`).

## Estado
- Hecho: fix #171 mergeado en `develop` vía PR #172 (squash, commit `db21339`, 2026-12-26).
  - `backend/tests/rule_conditions_test.rs`: saltar down migrations (`is_down_migration()`), localizar descripciones con espacios (`"rule conditions"`, `"is tor"`), `strip_sql_comments()`.
  - `cargo test --test rule_conditions_test` → 56/56; `cargo fmt --check` exit 0.
  - Change OpenSpec `2026-12-25-rule-conditions-test-harness` archivado; `plans/PLAN-004-ARCHIVED.md`.
- Hecho: issue #171 cerrado en GitHub (Closes automático no disparó; cerrado a mano con comentario).
- CI PR #172: primer run falló por unhandled error flaky en `frontend/src/pages/admin/blocklists_page.test.tsx` (`window is not defined` tras el teardown, 190/190 tests en verde); rerun `--failed` → verde.
- Rama actual: `develop`, HEAD `db21339`.
- Contenedor local `shuul-local` (podman, `localhost/shuul:local`, v0.27.0) sigue arriba en :13000 (`podman stop shuul-local`).

## Pendiente
Nada obligatorio. Backlog sugerido (candidatos a issue, sin crear):
1. `compose.yml` healthcheck apunta a `/api/v1/health/` (con barra); la ruta real es `/api/v1/health` → cae al fallback SPA. Arreglar ruta (backend o healthcheck).
2. Unhandled error flaky en `frontend/src/pages/admin/blocklists_page.test.tsx` (`ReferenceError: window is not defined` en scheduler de react-dom): causa fallos de CI aleatorios.
3. Warnings clippy preexistentes en `backend/tests/integration.rs`, `tests/rate_limiting_test.rs`, `tests/report_per_rule_ban_test.rs`.
4. `@rust-reviewer` no audió el fix #171 (post-merge; opcional).
5. Verificar si la línea `DATABASE_URL=...` añadida al `.env` local del repo durante las pruebas sigue ahí y si debe quedar (no versionado / revisar si está en `.gitignore`).

## Punto de partida
```bash
git checkout develop && git pull origin develop
gh issue list --state open
podman stop shuul-local   # si no se usa
```

## Metodología / reglas
SDD+TDD; no edición directa de código por el director (delegado a subagentes); gitflow `feature/*` desde `develop`, PR a `develop`; commits gitmoji; pnpm en frontend; `just check-spec` como puerta SDD.
