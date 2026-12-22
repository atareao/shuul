# Proposal: waf-comparison-and-validation-operators

**Issue:** #154 · **Estado:** aprobado por el usuario 2026-12-18 · **Fase:** F2c-3 del `WAF-ROADMAP.md` · **Predecesoras:** F2c-1 (`waf-string-operators`, PR #142) y F2c-2 (`waf-pm-and-ipmatch-operators`, PR #152).

## Why

El vocabulario de condiciones de shuul cubre regex, booleanos, operadores de cadena y —desde F2c-2— patrones múltiples (`@pm`) y redes (`@ipMatch`). Quedan dos familias de Coraza pendientes que la autoría avanzada necesita para reglas robustas:

1. **Comparaciones numéricas** (`@gt`, `@ge`, `@lt`, `@le`, `@eq`): hoy una comparación «mayor que 100» sólo se expresa con regex, frágil y erróneo (ordena `10` antes que `9`).
2. **Validadores de formato** (`@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding`): detectar bytes de control, escapes de URL mal formados y UTF-8 inválido es un caso de uso de WAF de primera línea.

Sin estas familias, las reglas que hoy las necesitan se redactan con `@rx` de fortune, con falsos negativos y positivos garantizados.

## What Changes

- Se añaden **8 operadores** al vocabulario: `@gt`, `@ge`, `@lt`, `@le`, `@eq` (comparadores numéricos, semántica entera de Coraza con parseo estricto fail-safe) y `@validateByteRange`, `@validateUrlEncoding`, `@validateUtf8Encoding` (detectores de violación).
- `Operator` (en `backend/src/models/condition.rs`) gana las variantes nuevas; `resolve_operator`/`operator_from_row` siguen siendo los únicos constructores.
- `ConditionInput::compile` valida los 8 nuevos contratos (400 en patrones irresolubles); la lectura descarta con diagnóstico las filas irresolubles (fail-safe).
- El catálogo editable del frontend pasa de **nueve a diecisiete** operadores; los validadores de codificación ocultan el campo de patrón, como `@unconditionalMatch`.
- **Sin migración de base de datos**: la columna `operator` de `rule_conditions` ya admite texto libre.

## Capabilities

- **Modificadas:** `rule-matching` (el conjunto cerrado de operadores del matcheo) y `rules` (persistencia, autoría y diálogo).
- **Añadidas:** dos requirements de matcheo —comparadores numéricos y validadores de formato— con su semántica y escenarios.

## Impact

- **Backend:** `Operator`, `condition_matches`, `compile`, lectura de `rule_conditions`; tests de contrato.
- **Frontend:** `ConditionOperator`, `CONDITION_OPERATORS` y el editor de condición.
- **API:** aditivo —`conditions[].operator` admite 8 valores más.
- **Documentación:** `docs/arquitectura-backend.md`, `docs/frontend-convenciones.md`, `USER-GUIDE.md`, `WAF-ROADMAP.md`.

## Out of Scope

- `@ipMatchF` (lista de redes desde dataset: sub-entrega propia).
- `@detectSQLi`/`@detectXSS` y el resto de operadores de detección de Coraza.
- Lógica booleana (`condition_operator`, `negate`) — fase F2d.
- `capture` y variables `TX` (encadenado Coraza completo) — F2d+.

## Success Criteria

- Gates verdes: `cargo test` 0 fallos; clippy lib/bins 0 con el toolchain del CI (stable); fmt 0; `pnpm vitest run`, `pnpm tsc -b`, `pnpm eslint .` en 0; `openspec validate --strict` limpio.
- Los 8 operadores cubren match, no-match, patrón 400, ciclo escritura-lectura, descarte con diagnóstico y `is_tor` rechazado.
- Change archivado y PR a `develop` mergeado; issue #154 cerrado.
