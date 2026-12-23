# Tasks: waf-ipmatchf-ip-lists

Checklist F2c-t, espejo del protocolo SDD+TDD del repo. Cada tarea es verificable por CLI.

## Fase 0 — Base

- [x] 0.1 Rama `feature/waf-ipmatchf-ip-lists` desde `develop` sincronizado.
- [x] 0.2 Change OpenSpec aprobado por el usuario (este proposal/design/tasks + deltas).
- [x] 0.3 Baseline de gates medido: `cargo test`, `cargo clippy --lib --bins -- -D warnings`, `cargo clippy --all-targets --all-features` (anotar avisos = baseline), `cargo fmt -- --check`, `pnpm vitest run`, `pnpm tsc -b`, `pnpm eslint .`.

## Fase 1 — RED (tests de contrato, fallan)

- [x] 1.1 Backend: tests de `condition_matches` de `@ipMatchF` (casa una dirección de la lista; no casa una ajena; valor no-IP no casa + `debug!`; conjunto vacío no casa + `debug!`).
- [x] 1.2 Backend: tests de `ConditionInput::compile` (400: nombre vacío, lista inexistente en el store, `@ipMatchF` sobre `is_tor`).
- [x] 1.3 Backend: ciclo escritura-lectura — `name()`/`pattern()` canónicos, round-trip estable, descarte/fail-safe de la lista ausente en la lectura.
- [x] 1.4 Backend: tests de la API de listas — CRUD, 400 en entrada CIDR inválida, 400 en nombre duplicado, 401 sin token, 409 en borrado referenciado, cascada en rename.
- [ ] 1.5 Backend: test del `IpListStore` — carga al arranque y refresco tras un cambio de lista (`reload_rules` disparado). *(Opcional)*
- [x] 1.6 Frontend: tests del catálogo (`@ipMatchF` presente) y del editor (selector de lista; no se puede guardar sin lista).
- [x] 1.7 Ejecutar suites y confirmar RED (fallan sólo los tests nuevos; el legado sigue GREEN).

## Fase 2 — GREEN (implementación mínima)

- [x] 2.1 Backend: migración `create_ip_lists` (up/down).
- [x] 2.2 Backend: `models/ip_list.rs` (IpList, CRUD, validación CIDR, cascada, guarda 409) + tests de módulo.
- [x] 2.3 Backend: `AppState.ip_list_store` + carga al arranque.
- [x] 2.4 Backend: `http/ip_list.rs` (rutas `/api/v1/ip-lists`) + registro en `http/mod.rs`.
- [x] 2.5 Backend: `Operator::IpMatchF` + `name()`/`pattern()` + `ip_match_f_from_pattern` + `operator_from_row`.
- [x] 2.6 Backend: `ConditionInput::compile` (recibe el store; 400 si la lista no existe) y `compile_conditions`.
- [x] 2.7 Backend: rama `@ipMatchF` en `condition_matches`.
- [x] 2.8 Frontend: API client de listas + página de gestión + `@ipMatchF` en catálogo y `ConditionEditor`.
- [x] 2.9 Ejecutar suites: todo GREEN. Gates verdes; `openspec validate --strict` limpio.

## Fase 3 — REFACTOR + auditoría

- [ ] 3.1 Refactor sin cambio de comportamiento.
- [ ] 3.2 `@rust-reviewer` audita backend; cerrar hallazgos; re-ejecutar gates.
- [ ] 3.3 `@react-reviewer` audita frontend; cerrar hallazgos; re-ejecutar gates.

## Fase 4 — Documentación

- [ ] 4.1 `docs/ip-lists.md` (nuevo).
- [ ] 4.2 `docs/arquitectura-backend.md`: variante, `pattern()`, compile, store, descartes.
- [ ] 4.3 `docs/frontend-convenciones.md`: catálogo y selector de lista.
- [ ] 4.4 `USER-GUIDE.md`: `@ipMatchF` con ejemplo JSON real.
- [ ] 4.5 `WAF-ROADMAP.md`: F2c-t ✅ entregada (F2c cerrada).

## Fase 5 — Archive + PR

- [ ] 5.1 `openspec archive waf-ipmatchf-ip-lists`.
- [ ] 5.2 PR a `develop` (gitflow + gitmoji); CI verde; merge; cerrar issue #156.
- [ ] 5.3 `plans/PLAN-002.md` → `plans/PLAN-002-ARCHIVED.md`.
