# PLAN-001 — F2c-3: operadores de comparación y validadores

**Issue:** #154 · **Change OpenSpec:** `waf-comparison-and-validation-operators` · **Roadmap:** F2c-3

## Objetivo

Añadir al vocabulario de condiciones del WAF dos familias de operadores Coraza aún pendientes:

1. **Comparadores numéricos:** `@gt`, `@ge`, `@lt`, `@le`, `@eq` (igualdad numérica, distinta de `@streq`).
2. **Validadores:** `@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding`.

Fuera de alcance: `@ipMatchF` y el encadenado con `capture`/`TX` (F2d+).

## Mapa arquitectónico (heredado de F2c-1/F2c-2)

- **Backend:** `Operator` (backend/src/models/rule.rs o condition.rs según evolución) gana las nuevas variantes; `resolve_operator` (escritura) y `operator_from_row` (lectura) siguen siendo los ÚNICOS constructores; `ConditionInput::compile` valida (400 en patrones irresolubles); `condition_matches` decide por operador; fila irresoluble en lectura → descarte con diagnóstico (fail-safe). Locks: `rules → rate_limiter → ban_manager`, sin `.await` con MutexGuard.
- **Modo simple:** NO cambia (`project()` sigue produciendo solo `@rx` y `@truthy`).
- **Frontend:** `ConditionOperator`/`EditableConditionOperator`/`CONDITION_OPERATORS` en frontend/src/models/rule.ts; editor en components/dialogs/condition_editor*.
- **Persistencia:** columna `operator` de `rule_conditions` sin migración (almacena grafía canónica).
- **Documentación:** docs/arquitectura-backend.md, docs/frontend-convenciones.md, USER-GUIDE.md, WAF-ROADMAP.md, AGENTS.md (índice).

## Tareas (espejo del protocolo SDD+TDD del repo)

- [ ] 0. Rama `feature/waf-comparison-and-validation-operators` desde `develop`. Change OpenSpec aprobado por el usuario. Línea base de gates (ojo: CI usa clippy stable; medir también con `cargo clippy -- -D warnings` contra el toolchain más nuevo disponible).
- [ ] 1. RED: tests de contrato (name/pattern, condition_matches, compile 400s, ciclo escritura-lectura, descartes con diagnóstico, frontend catálogo).
- [ ] 2. GREEN: implementación backend + frontend.
- [ ] 3. REFACTOR + auditoría (`rust-reviewer`, `react-reviewer`) y cierre de hallazgos.
- [ ] 4. Documentación (los 5 ficheros de arriba).
- [ ] 5. Verificación final, `openspec archive` (patrón de dos pasos si hay renombrados de escenario), commit/push/PR a `develop`.

## Invariantes

- Peso de regla de Jail siempre 0; WAF por `weight ASC`.
- Evidencia: valor transformado bajo clave de colección solo cuando casa y la pipeline no está vacía.
- `@eq` numérica NO sustituye a `@streq`; conviven.
- Validadores sobre colecciones ausentes: fail-open según spec (decidir en design.md).

## Criterios de cierre

Gates en verde (backend 0 fallos, clippy/fmt 0, frontend tests/tsc/eslint 0), `openspec validate --strict` limpio, change archivado, PR mergeado, documentación actualizada, issue #154 cerrado.