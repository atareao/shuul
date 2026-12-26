# PLAN-005 — Fix healthcheck URL (/api/v1/health)

**Issue:** #174 "compose.yml healthcheck usa /api/v1/health/ (con barra) y siempre cae al fallback SPA"
**Change OpenSpec:** `openspec/changes/archive/2026-12-26-fix-healthcheck-url/`
**Rama:** `feature/174-healthcheck-url` → PR a `develop` (`Closes #174`)
**Status:** COMPLETADO
**Fecha:** 2026-12-26

## Resumen

El healthcheck de `compose.yml` llama a `http://localhost:3000/api/v1/health/` (con barra final). El backend expone la ruta exactamente en `/api/v1/health`; la variante con barra no casa con el router y cae en el fallback de la SPA, que responde `200 text/html`. `curl -f` lo da por bueno → el contenedor se declara `healthy` sin comprobar la salud real.

## Evidencia (contenedor local `127.0.0.1:13000`, imagen `localhost/shuul:local` v0.27.0, axum 0.8.7)

| Ruta | Código | Content-Type |
|---|---|---|
| `/api/v1/health` | 200 | `application/json` (`Up and running`) |
| `/api/v1/health/` | 200 | `text/html` (`index.html` de la SPA) |

Apariciones con barra (`rg -n "health/"`):
- `compose.yml:49`
- `SELF-HOSTING.md:1118`, `1171`, `1294`, `1476`
- `docs/docker.md:20`
- `Dockerfile`: sin `HEALTHCHECK`.

## Tareas (TDD: RED → GREEN → REFACTOR)

### 0. SDD
- [x] 0.1 `openspec validate fix-healthcheck-url --strict` OK (`skip_specs: true`).
- [x] 0.2 Aprobación explícita del usuario.

### 1. RED
- [x] 1.1 Crear `backend/tests/healthcheck_url.rs` (guarda de texto, patrón `backend/tests/secret_hygiene.rs`): asserta la URL exacta en `compose.yml` y la ausencia de `/api/v1/health/` en `compose.yml`, `SELF-HOSTING.md`, `docs/docker.md`.
- [x] 1.2 `cargo test --test healthcheck_url` → RED (`3 passed; 2 failed`) por las 6 apariciones con barra.

### 2. GREEN
- [x] 2.1 `compose.yml` → `http://localhost:3000/api/v1/health`.
- [x] 2.2 `SELF-HOSTING.md` → 4 URLs sin barra final.
- [x] 2.3 `docs/docker.md` → URL sin barra final.
- [x] 2.4 `cargo test --test healthcheck_url` → verde (`5 passed`).

### 3. REFACTOR
- [x] 3.1 `cargo fmt --check` exit 0 y `cargo clippy --test healthcheck_url -- -D warnings` exit 0.
- [x] 3.2 Suite del backend sin regresiones.
- [x] 3.3 `@rust-reviewer`: OK, sin cambios requeridos.

### 4. Verificación funcional
- [x] 4.1 `curl -f http://127.0.0.1:13000/api/v1/health` → 200 JSON.
- [x] 4.2 Healthcheck del contenedor no verificable: `shuul-local` se creó sin `Healthcheck` (`podman healthcheck run` → «no defined healthcheck»). Comprobado dentro del contenedor que `/api/v1/health` → JSON y `/api/v1/health/` → HTML. La URL corregida entra en vigor al desplegar el compose.

### 5. Cierre
- [x] 5.1 `openspec archive fix-healthcheck-url --yes` → `openspec/changes/archive/2026-12-26-fix-healthcheck-url/`.
- [x] 5.2 `docs/healthcheck-url.md`.
- [x] 5.3 Commit gitmoji + push + PR a `develop` (`Closes #174`).
- [x] 5.4 Plan renombrado a `plans/PLAN-005-ARCHIVED.md`.

## Alcance

- **IN:** `compose.yml`, `SELF-HOSTING.md`, `docs/docker.md`, `backend/tests/healthcheck_url.rs`, `docs/healthcheck-url.md`, plan/change.
- **OUT:** router del backend, fallback SPA para `/api/v1/*` desconocido, `safe_paths` de la migración inicial, `Dockerfile` (sin `HEALTHCHECK`), `check_health` (no comprueba BD).

## Resultado

- `backend/tests/healthcheck_url.rs`: 5/5 en verde.
- `compose.yml`, `SELF-HOSTING.md` (4), `docs/docker.md` (1): URLs sin barra final; `rg -n "api/v1/health/"` sobre el alcance → vacío.
- `cargo fmt --check` exit 0; `cargo clippy --test healthcheck_url -- -D warnings` exit 0.
- `@rust-reviewer`: OK.
- Documentación: `docs/healthcheck-url.md`.

## Follow-ups (fuera de alcance, candidatos a issue)

1. `/api/v1/*` desconocido devuelve `200` con `index.html` de la SPA en vez de `404` — enmascara URLs mal escritas (raíz de este issue).
2. `backend/migrations/20260902000000_initial_schema.up.sql` guarda `safe_paths` con `^/api/v1/health/` (regex con barra); no casa con `/api/v1/health`.
3. `check_health` responde OK sin comprobar la BD (diseño actual, no es un bug de este issue).