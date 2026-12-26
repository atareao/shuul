# Design: fix-healthcheck-url

## Context

- `backend/src/main.rs` monta `health_router()` con `.nest("/health", ...)` y `health_router()` define `.route("/", routing::get(check_health))` → la ruta efectiva es exactamente `/api/v1/health` (sin barra).
- `main.rs` termina la app con `.fallback_service(ServeDir::new(STATIC_DIR).fallback(ServeFile::new("static/index.html")))`, así que cualquier ruta no reconocida bajo `/api/v1/...` sirve la SPA con `200`.
- `compose.yml` línea 49 usa `http://localhost:3000/api/v1/health/`; `curl -f` solo mira el código HTTP, luego el fallback SPA `200` pasa el healthcheck.
- `backend/tests/secret_hygiene.rs` ya establece el patrón de guardas de repo basadas en texto, leyendo ficheros desde `CARGO_MANIFEST_DIR`.

## Goals / Non-Goals

**Goals:**
- Que el healthcheck del contenedor llame a `/api/v1/health` (sin barra) y devuelva el JSON del backend.
- Que la documentación (`SELF-HOSTING.md`, `docs/docker.md`) muestre la URL correcta.
- Que una guarda de test impida volver a introducir `/api/v1/health/` en `compose.yml` y los docs.

**Non-Goals:**
- Cambiar el router del backend o la ruta `/api/v1/health`.
- Hacer que `/api/v1/*` desconocido devuelva `404` en lugar de la SPA (follow-up; cambio de comportamiento más amplio).
- Tocar `safe_paths` (`^/api/v1/health/`) de la migración inicial (follow-up).
- Cambiar `Dockerfile` (no tiene `HEALTHCHECK`).

## Decisions

1. **Arreglar la URL, no el router.** Añadir una ruta con barra en axum duplicaría el endpoint y dejaría el `200` HTML de la SPA como comportamiento esperado para rutas mal escritas. La ruta canónica es `/api/v1/health`; el healthcheck debe usar la canónica.
   - Alternativa descartada: registrar también `/health/` en `health_router()`. Doble contrato, no arregla la raíz.
   - Alternativa descartada: cambiar el fallback para que `/api/v1` devuelva `404`. Es la solución de fondo, pero cambia comportamiento y merece su propio change/issue.
2. **Guarda por texto del repo**, en un test nuevo `backend/tests/healthcheck_url.rs`, siguiendo `secret_hygiene.rs`: lee los ficheros desde `CARGO_MANIFEST_DIR/..`, no necesita servidor ni BD, corre en `cargo test`.
   - Test 1: el bloque `healthcheck:` de `compose.yml` contiene `http://localhost:3000/api/v1/health` y NO contiene `/api/v1/health/`.
   - Test 2: `compose.yml`, `SELF-HOSTING.md` y `docs/docker.md` no contienen la subcadena `/api/v1/health/`.
3. **`skip_specs: true`** en `.openspec.yaml` del change: no hay cambio de requisitos de comportamiento, es fix de tooling/docs + guarda. `openspec validate` lo exige para changes con cero deltas.

## Risks / Trade-offs

- La guarda prohíbe `/api/v1/health/` en todo `SELF-HOSTING.md`, incluida una posible nota explicando el fallback; si hiciera falta, reformular la nota sin la subcadena literal.
- El healthcheck `curl -f` contra `/api/v1/health` devuelve `200` con JSON; si el backend falla pero el proceso sirve estáticos, el endpoint sigue respondiendo mientras el handler esté vivo. `check_health` no comprueba BD: no se cambia en este change.
- Riesgo de regresión: nulo en producción; solo cambian `compose.yml` y docs + test nuevo.