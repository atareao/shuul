# Handoff — shuul — 2026-12-23

## Objetivo
Issue #165 "Community blocklists (CAPI): feed de IPs maliciosas de la comunidad" implementado en rama `feature/165-community-blocklists`.

## Estado
- Hecho: PLAN-003 creado (`plans/PLAN-003.md`) y change OpenSpec `add-community-blocklists` archivado (`openspec/changes/archive/2026-12-23-add-community-blocklists/`, spec en `openspec/specs/blocklists/spec.md`).
- Hecho: Backend completo (migración `20261223000000_create_blocklists`, modelos `blocklist_source/entry/store`, fetch+parser con guard SSRF/limites, scheduler, integración WAF enforce/log_only con prioridad allow, API CRUD+refresh JWT, stats `/api/v1/stats/blocklist`, docs `docs/blocklists.md`, tests integración `backend/tests/blocklists_test.rs`).
- Hecho: Frontend completo (API client, modelos TS, página admin Blocklists + diálogo, stats dashboard, ruta/menú, tests).
- Hecho: Fixes de auditoría aplicados (A1 lock scan store, A2 SSRF redirect/private-IP guard, M1 body limit streaming, M2 URL change dispara refresh, B2 store refresh failure no invalida persistencia; fixes frontend 401/mensajes/validación/aria).
- Hecho: Commit `14234f7` pusheado, PR abierto a `develop`: https://github.com/atareao/shuul/pull/168 (Closes #165).
- Gates: `cargo fmt --check` OK; `cargo clippy --manifest-path backend/Cargo.toml --lib -- -D warnings` OK; `cargo test --manifest-path backend/Cargo.toml --lib` 325/325 OK; `cargo test --manifest-path backend/Cargo.toml --test blocklists_test` 13/13 OK. Preexistentes fallando (no relacionados): `rule_conditions_test::test_migration_backfills_existing_rules` y `test_migration_backfills_is_tor_rules_into_conditions`.
- Frontend: `pnpm run lint` OK, `npx tsc --noEmit` OK, `pnpm test --run` 190/190 OK, `pnpm run build` OK.

## Pendiente
- Smoke manual opcional (fuente local + verify 403/200/allowlist priority, scheduler pause con `BLOCKLIST_REFRESH_ENABLED=false`).
- Los 2 tests preexistentes de `rule_conditions_test` siguen rotos (harness migración ip_lists) — issue técnico separado.
- #166 completado y mergeado en develop (body inspection WAF/Jail). PR #169 cerrado.

## Punto de partida
- Revisar PR #168 (`gh pr view 168`) y atender feedback de CI/review.

## Metodología / reglas
SDD+TDD; no edición directa de código por el director (delegado a subagentes); gitflow feature/* desde develop, PR a develop; pnpm en frontend.

## Riesgos y notas
- SSRF guard: rechaza IPs literales privadas/loopback; hostnames no se resuelven (limitación DNS rebinding documentada). `BLOCKLIST_ALLOW_PRIVATE_FEEDS=true` permite privados para tests.
- Lookup lineal sobre redes en memoria (v1; optimizar a trie si crece).
- Refresh manual/update-con-cambio-de-URL devuelve 200 aunque refresh falle (status=failed/last_error) por degradación segura.
