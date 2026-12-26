# Proposal: fix-healthcheck-url

## Why

El healthcheck del contenedor (`compose.yml`) apunta a `http://localhost:3000/api/v1/health/` **con barra final**, pero el backend registra la ruta exactamente en `/api/v1/health` (sin barra). La variante con barra no casa con el router de la API y cae en el fallback de la SPA (`ServeDir` + `ServeFile("static/index.html")`), que responde `200 text/html`. Resultado: `curl -f` ve un `200` y el contenedor se declara `healthy` sin haber tocado nunca el endpoint de salud. Un healthcheck que no comprueba la salud es un falso positivo permanente (y el mismo error está copiado en la documentación).

Evidencia medida contra `localhost/shuul:local` (axum 0.8.7, v0.27.0):

- `GET /api/v1/health`  → `200 application/json` · `{"status":200,"message":"Up and running","data":null}`
- `GET /api/v1/health/` → `200 text/html` · `index.html` de la SPA

## What Changes

- Quitar la barra final del healthcheck en `compose.yml` (`http://localhost:3000/api/v1/health`).
- Quitar la barra final de las URLs `/api/v1/health/` copiadas en `SELF-HOSTING.md` (4 apariciones) y `docs/docker.md` (1 aparición).
- Añadir una guarda de test (patrón de `backend/tests/secret_hygiene.rs`): lee `compose.yml`, `SELF-HOSTING.md` y `docs/docker.md` desde `CARGO_MANIFEST_DIR` y falla si repiten `/api/v1/health/` o si el `test:` del healthcheck de `compose.yml` no es exactamente `http://localhost:3000/api/v1/health`.

Sin cambios en código de producción ni en migraciones. No es un cambio de comportamiento de la aplicación: es tooling/documentación + guarda de test.

## Capabilities

### New Capabilities

(none)

### Modified Capabilities

(none)

No cambia ningún requisito de comportamiento; el change es tooling/docs, con `skip_specs: true` en `.openspec.yaml`.

## Impact

- **Ficheros:** `compose.yml`, `SELF-HOSTING.md`, `docs/docker.md`, nuevo `backend/tests/healthcheck_url.rs`, `plans/PLAN-005.md`, `docs/<feature>.md` si procede.
- **Producción (`backend/src`, `frontend/src`, migraciones):** sin cambios.
- **Riesgo:** bajo. Si algún usuario tuviera el healthcheck con barra heredado de la doc, al actualizar imagen/compose la ruta correcta es la sin barra (última versión ya publicada).
- **Follow-ups detectados:** (a) cualquier `/api/v1/*` desconocido devuelve `200` con el `index.html` de la SPA en lugar de `404`; (b) la migración `20260902000000_initial_schema.up.sql` guarda `safe_paths` con `^/api/v1/health/` (regex con barra final), que no casa con `/api/v1/health`. Ambos fuera de alcance.