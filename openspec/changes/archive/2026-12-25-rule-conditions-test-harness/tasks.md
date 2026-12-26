# Tasks — rule-conditions-test-harness (SDD+TDD)

## Legend
- `[ ]` — pendiente, no comenzado
- `[x]` — completado / verde
- `[±]` — en progreso

## 1. Diagnóstico (verificado)

- [x] 1.1 Reproducir el fallo: `cargo test --test rule_conditions_test test_migration_backfills_existing_rules` → `aplicar la migración 20261222000000 (create ip lists): no such table: ip_list_entries`.
- [x] 1.2 Causa raíz verificada contra `sqlx-core-0.8.6/src/migrate/source.rs`: `resolve_blocking` carga **todo** `<VERSION>_<DESC>.sql` —incluidos `.down.sql`— y la descripción se construye con `replace('_', " ")`, por lo que `desc.contains("rule_conditions")` nunca casa.

## 2. RED (tests ya en rojo)

- [x] 2.1 Los dos tests del issue ya fallan en RED por la causa raíz (no hay que escribir tests nuevos; el fallo ES el RED).
- [x] 2.2 Confirmar el baseline del resto de la suite (`cargo test --test rule_conditions_test`): 54/56 pasan, los 2 del issue fallan.

## 3. GREEN (implementación del fix en el harness)

- [ ] 3.1 En `migrated_pool_without_conditions_migrations` (`backend/tests/rule_conditions_test.rs`): saltar las down migrations con `if migration.migration_type.is_down_migration() { continue; }` **antes** de cualquier otra comprobación.
- [ ] 3.2 Corregir la localización por contenido: `desc.contains("rule conditions")` y `desc.contains("is tor")` (espacios, formato real de sqlx) en lugar de `"rule_conditions"` / `"is_tor"`.
- [ ] 3.3 `cargo test --test rule_conditions_test` → 56/56 en verde (los 2 del issue incluidos).

## 4. REFACTOR

- [ ] 4.1 `cargo clippy --manifest-path backend/Cargo.toml --all-targets --all-features -- -D warnings` → exit 0.
- [ ] 4.2 `cargo fmt --manifest-path backend/Cargo.toml --all -- --check` → exit 0.
- [ ] 4.3 Re-ejecutar la suite completa del backend para confirmar cero regresiones.

## 5. Cierre

- [ ] 5.1 `openspec validate --strict` OK y archivado del change.
- [ ] 5.2 Commit gitmoji + PR a `develop` (Closes #171).
- [ ] 5.3 Marcar tareas del PLAN-004 y renombrar a `PLAN-004-ARCHIVED.md`.
