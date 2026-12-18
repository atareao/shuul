# Tasks: waf-comparison-and-validation-operators

Checklist F2c-3, espejo del protocolo SDD+TDD del repo. Cada tarea es verificable por CLI.

## Fase 0 — Base

- [x] 0.1 Rama `feature/waf-comparison-and-validation-operators` desde `develop` sincronizado.
- [x] 0.2 Change OpenSpec aprobado por el usuario (este proposal/design/tasks + deltas).
- [x] 0.3 Baseline de gates medido (2026-12-18, stable 1.97.0): cargo test todo verde (237 lib + 383+ integración); fmt OK; `cargo clippy -- -D warnings` OK; `--all-targets --all-features` = 73 avisos preexistentes (baseline, CI no los deniega); vitest 133/133, tsc y eslint limpios. `cargo test` (backend), `cargo clippy --lib --bins -- -D warnings`, `cargo clippy --all-targets --all-features` (anotar avisos = baseline), `cargo fmt -- --check`, `pnpm vitest run`, `pnpm tsc -b`, `pnpm eslint .`. Ojo: el CI usa clippy **stable**; medir también contra el toolchain más nuevo disponible para no repetir el fallo de F2c-2.

## Fase 1 — RED (tests de contrato, fallan)

- [x] 1.1 Backend: tests de `condition_matches` por familia — comparadores (casa/no-casa/límites `@ge`/`@le`, `@eq` vs `@streq` con `010`/`10`, valor no numérico no casa + `debug!`, comparación entera no lexicográfica); validadores (byte fuera de rango, escape URL mal formado, UTF-8 inválido, valor limpio no casa).
- [x] 1.2 Backend: tests de `compile` — 400 en patrón no entero (los 5 comparadores), token mal formado/fuera de 0-255/lista vacía en `@validateByteRange`, patrón no vacío en los validadores de codificación, cualquiera de los 8 sobre `is_tor`.
- [x] 1.3 Backend: ciclo escritura-lectura — canonicidad (` 100 `→`100`, `10, 13, 32-126`→`10,13,32-126`), round-trip estable, descartes con diagnóstico (fila `@gt`/`abc`, fila `@validateUtf8Encoding` con patrón).
- [x] 1.4 Backend: `name()`/`pattern()` canónicos de las 8 variantes; modo simple intacto (proyección solo `@rx`/`@truthy`).
- [x] 1.5 Frontend: tests del catálogo (18 totales / 17 editables, `@rx` defecto) y del editor (patrón oculto en los validadores de codificación; validación cliente de entero/rangos/patrón vacío).
- [x] 1.6 Ejecutar suites y confirmar RED (fallan solo los tests nuevos; el legado sigue GREEN).

## Fase 2 — GREEN (implementación mínima)

- [x] 2.1 Backend: variantes `Operator` (D1) + `name()`/`pattern()` + parseo canónico.
- [x] 2.2 Backend: `resolve_operator` (escritura) y `operator_from_row` (lectura) con descartes diagnostics.
- [x] 2.3 Backend: `ConditionInput::compile` — validaciones de D2/D3 (400).
- [x] 2.4 Backend: `condition_matches` — ramas de los 8 operadores (D2/D3/D4).
- [x] 2.5 Frontend: `ConditionOperator`, `CONDITION_OPERATORS`, editor (patrón oculto, validación cliente).
- [x] 2.6 Ejecutar suites: todo GREEN. `cargo test` 0 fallos; `cargo clippy --lib --bins -- -D warnings` exit 0; `cargo fmt -- --check` 0; `pnpm vitest run`, `pnpm tsc -b`, `pnpm eslint .` en 0; `cargo clippy --all-targets` ≤ baseline.

## Fase 3 — REFACTOR + auditoría

- [ ] 3.1 Refactor sin cambio de comportamiento (nombres, docs de variantes, deduplicación de parseo).
- [ ] 3.2 `@rust-reviewer` audita backend; cerrar hallazgos; re-ejecutar gates.
- [ ] 3.3 `@react-reviewer` audita frontend; cerrar hallazgos; re-ejecutar gates.

## Fase 4 — Documentación

- [ ] 4.1 `docs/arquitectura-backend.md`: las 8 variantes, `pattern()`, compile, descartes.
- [ ] 4.2 `docs/frontend-convenciones.md`: catálogo de diecisiete, patrón oculto en validadores de codificación.
- [ ] 4.3 `USER-GUIDE.md`: los 8 operadores con ejemplos JSON reales.
- [ ] 4.4 `WAF-ROADMAP.md`: F2c-3 ✅ entregada (estilo F2c-1/F2c-2); `@ipMatchF` sigue pendiente.

## Fase 5 — Verificación y cierre

- [ ] 5.1 `openspec validate waf-comparison-and-validation-operators --strict` limpio.
- [ ] 5.2 `openspec archive waf-comparison-and-validation-operators` (si el merge de deltas exige rename de escenario, aplicar el patrón de dos pasos de HANDOFF.md).
- [ ] 5.3 Gates finales completos (todos los de 0.3 + frontend) y `git diff --stat` revisado.
- [ ] 5.4 Commit gitmoji, push, PR a `develop`, CI verde, merge, borrar rama, cerrar issue #154, actualizar `HANDOFF.md` y archivar `plans/PLAN-001.md` como `PLAN-001-ARCHIVED.md`.
