# PLAN-004 — Fix rule_conditions_test migration harness - ip_list_entries table missing

**Issue:** #171 "Fix rule_conditions_test migration harness - ip_list_entries table missing"
**Status:** PENDIENTE DE APROBACIÓN
**Fecha:** 2026-12-25

## Resumen

Las pruebas `rule_conditions_test::test_migration_backfills_existing_rules` y
`rule_conditions_test::test_migration_backfills_is_tor_rules_into_conditions` fallan
porque el harness de migraciones manual en `migrated_pool_without_conditions_migrations`
aplica tanto las migraciones `.up.sql` como las `.down.sql`, incluyendo la migración
`20261222000000_create_ip_lists` cuyo archivo `.down.sql` contiene:

```sql
DROP TABLE ip_list_entries;
DROP TABLE ip_lists;
```

Al ejecutarse sobre una base de datos SQLite en memoria recién creada, `DROP TABLE ip_list_entries`
falla con `(code: 1) no such table: ip_list_entries`.

## Causa Raíz (3 Problemas Combinados)

1. **Ambos archivos (.up.sql y .down.sql) se cargan** como migraciones separadas con la misma versión 20261222000000, porque sqlx ignora el sufijo `.up.sql`/`.down.sql` al asignar el `version` pero sí lo usa para `migration_type`.

2. **El harness aplica todas las migraciones manualmente** con `sqlx::raw_sql()`, incluyendo las down migrations, sin verificar `migration_type.is_down_migration()`.

3. **La verificación por descripción está rota:** sqlx convierte `_` a ` ` en las descripciones, así que `"create_rule_conditions"` se vuelve `"create rule conditions"` y la búsqueda `desc.contains("rule_conditions")` nunca coincide.

## Objetivo

Corregir el harness `migrated_pool_without_conditions_migrations` en
`backend/tests/rule_conditions_test.rs` para:

- [x] **Skip down migrations** verificando `migration.migration_type.is_down_migration()`
- [x] **Fix the description check** para usar `"rule conditions"` (con espacios) y `"is tor"` en lugar de `"rule_conditions"` y `"is_tor"` (con guiones bajos)
- [x] **Que ambas pruebas pasen en GREEN** con el flujo completo RED→GREEN→REFACTOR

## Sub-tareas Técnicas

| # | Tarea | Descripción |
|---|-------|-------------|
| 1 | **Skip down migrations** | Agregar `if migration.migration_type.is_down_migration() { continue; }` al loop que aplica migraciones manualmente |
| 2 | **Fix description check** | Cambiar `desc.contains("rule_conditions")` por `desc.contains("rule conditions")` y `desc.contains("is_tor")` por `desc.contains("is tor")` |
| 3 | **Tests en RED** | Confirmar que las pruebas fallan antes del fix |
| 4 | **Implementación GREEN** | Aplicar el fix y verificar que las pruebas pasan |
| 5 | **Refactor** | Limpiar código, verificar que `cargo clippy` y `cargo fmt` están OK |
| 6 | **Verificación final** | Ejecutar `cargo test --test rule_conditions_test` y confirmar 2/2 tests pasando |

## Dependencias

- Se requiere acceso al repositorio `shuul` en `backend/tests/rule_conditions_test.rs`
- No requiere cambios en la lógica de producción (WAF/Jail), solo en el harness de tests
- Las migraciones de producción no se tocan

## Riesgos

- Bajo riesgo: el fix es aislado al harness de tests
- El cambio en la verificación de descripción es un "parche" para el comportamiento existente de sqlx
- Si otras migraciones contienen "rule conditions" o "is tor" en sus nombres, podrían verse afectadas, pero revisando la lista de migraciones no hay conflictos

## Criterios de Aceptación

- [ ] Ambas pruebas `test_migration_backfills_existing_rules` y `test_migration_backfills_is_tor_rules_into_conditions` pasan
- [ ] `cargo test --test rule_conditions_test` completa con 57/57 tests pasando (o el baseline +2 nuevos)
- [ ] `cargo clippy -- -D warnings` OK
- [ ] `cargo fmt --check` OK
