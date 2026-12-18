# HANDOFF — shuul

**Fecha:** 2026-12-18 · **Rama:** `feature/waf-comparison-and-validation-operators` (desde `develop`)

## Estado: F2c-3 — spec APROBADA, pendiente de fase TDD

- Change `waf-comparison-and-validation-operators` completo: proposal, design (D1-D6), tasks (fases 0-5) y deltas de `rule-matching` + `rules`. `openspec validate --strict` limpio. **Aprobado por el usuario el 2026-12-18.**
- Issue **#154** abierto y asignado. `plans/PLAN-001.md` creado. Tareas 0.1/0.2 de `tasks.md` marcadas.
- F2c-2 (`waf-pm-and-ipmatch-operators`) mergeada antes (PR #152, `develop` en `793758d`).

## Siguiente tarea: TDD (RED-GREEN-REFACTOR) — sesión nueva

1. Rama ya creada con los artifacts commiteados: comprobar que estás en `feature/waf-comparison-and-validation-operators`.
2. Fase 0.3: baseline de gates (`cargo test`, clippy lib/bins y all-targets, fmt, `pnpm vitest run`, `pnpm tsc -b`, `pnpm eslint .`). **El CI usa clippy stable**: medir también contra ese toolchain (riesgo ya visto en F2c-2 con `map_unwrap_or`).
3. Fases 1-2 según `tasks.md`. **No rehacer la investigación de Coraza**: la semántica exacta de los 8 operadores está en `design.md` (D1-D6) y en los deltas; enteros estrictos i64 (divergencia deliberada con atoi), validadores como detectores de violación, patrón vacío en los dos validadores de codificación.
4. Fases 3-5: auditoría (`rust-reviewer`/`react-reviewer`), docs (`docs/arquitectura-backend.md`, `docs/frontend-convenciones.md`, `USER-GUIDE.md`, `WAF-ROADMAP.md`), `openspec archive`, PR a `develop`, cerrar #154, renombrar `plans/PLAN-001.md` → `PLAN-001-ARCHIVED.md`.

## Notas de proceso (vigentes)

- OpenSpec 1.13.2: el `archive` rechaza renombrados de escenario en MODIFIED incluso con `--no-validate`. Este change NO renombra escenarios; si el merge exigiera algo, patrón de dos pasos: conservar nombre original → archive → rename post-archive con commit de mantenimiento.
- Subagentes `general` poco fiables para markdown complejo (dos fallos en F2c-3; uno pisó `openspec/specs/` con change activo — revertido). Estrategia fiable: scripts python vía shell con `assert count==1` por sustitución. Prohibido que un subagente toque `openspec/specs/` con change activo.
- Frontend con `pnpm` (no npm). Puerta SDD: `just check-spec` antes de tocar código.
