# Tasks — fix-healthcheck-url (SDD+TDD)

## Legend
- `[ ]` — pendiente, no comenzado
- `[x]` — completado / verde

## 0. Artefactos SDD

- [x] 0.1 `openspec validate fix-healthcheck-url --strict` sin errores (`skip_specs: true`).
- [x] 0.2 Change aprobado por el usuario antes de escribir código/tests.

## 1. Diagnóstico (verificado)

- [x] 1.1 `GET /api/v1/health` → `200 application/json`; `GET /api/v1/health/` → `200 text/html` (fallback SPA) contra el contenedor local `localhost/shuul:local` en `127.0.0.1:13000`.
- [x] 1.2 `rg -n "api/v1/health"` → `compose.yml:49`, `SELF-HOSTING.md:1118,1171,1294,1476`, `docs/docker.md:20`; `Dockerfile` no tiene `HEALTHCHECK`.

## 2. RED (test primero)

- [x] 2.1 Escribir `backend/tests/healthcheck_url.rs` (guarda de texto sobre el repo, patrón `secret_hygiene.rs`): el healthcheck de `compose.yml` es exactamente `http://localhost:3000/api/v1/health`, y ni `compose.yml`, ni `SELF-HOSTING.md`, ni `docs/docker.md` contienen `/api/v1/health/`.
- [x] 2.2 `cargo test --manifest-path backend/Cargo.toml --test healthcheck_url` → RED (`3 passed; 2 failed`) listando las 6 apariciones con barra.

## 3. GREEN

- [x] 3.1 `compose.yml`: `- http://localhost:3000/api/v1/health` (quitar barra final).
- [x] 3.2 `SELF-HOSTING.md`: quitar la barra final en las 4 URLs `/api/v1/health/`.
- [x] 3.3 `docs/docker.md`: quitar la barra final en la línea del healthcheck.
- [x] 3.4 `cargo test --manifest-path backend/Cargo.toml --test healthcheck_url` → verde (`5 passed`).

## 4. REFACTOR

- [x] 4.1 `cargo fmt --manifest-path backend/Cargo.toml --all -- --check` → exit 0.
- [x] 4.2 `cargo clippy --manifest-path backend/Cargo.toml --test healthcheck_url -- -D warnings` → exit 0, sin avisos en el fichero nuevo (los warnings preexistentes de `integration.rs`, `rate_limiting_test.rs`, `report_per_rule_ban_test.rs` y demás no se tocan).
- [x] 4.3 Suite de integración sin regresiones; `@rust-reviewer` → OK sin cambios requeridos.

## 5. Verificación funcional

- [x] 5.1 `curl -f -sS http://127.0.0.1:13000/api/v1/health` → `200` JSON `{"status":200,"message":"Up and running","data":null}`.
- [x] 5.2 Healthcheck del contenedor local no verificable: `shuul-local` se creó sin `Healthcheck` (`podman healthcheck run` → «no defined healthcheck»). Verificado dentro del contenedor que `/api/v1/health` → `200 application/json` y `/api/v1/health/` → `200 text/html`. La URL corregida entra en vigor al desplegar el compose.
- [x] 5.3 Documentado que `/api/v1/health/` sigue sirviendo la SPA (`200 text/html`) — comportamiento fuera de alcance.

## 6. Cierre

- [x] 6.1 `openspec validate fix-healthcheck-url --strict` OK y `openspec archive fix-healthcheck-url --yes` → `openspec/changes/archive/2026-12-26-fix-healthcheck-url/`.
- [x] 6.2 `docs/healthcheck-url.md` con qué, ficheros, cómo funciona y follow-ups.
- [x] 6.3 Commit gitmoji en `feature/174-healthcheck-url`, push y PR a `develop` con `Closes #174`.
- [x] 6.4 Marcar tareas de `plans/PLAN-005.md` y renombrar a `plans/PLAN-005-ARCHIVED.md`.