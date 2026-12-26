# Healthcheck URL (/api/v1/health)

## Qué es

Fix del issue [#174](https://github.com/atareao/shuul/issues/174): el healthcheck del contenedor
apuntaba a `http://localhost:3000/api/v1/health/` **con barra final**. El backend registra la ruta
exactamente en `/api/v1/health` (sin barra), así que la variante con barra no casa con el router de
la API y cae en el fallback de la SPA (`ServeDir` + `ServeFile("static/index.html")`), que responde
`200 text/html`. Como `curl -f` solo mira el código HTTP, el contenedor se declaraba `healthy` sin
consultar nunca el endpoint de salud (falso positivo permanente).

## Estado

- **Change OpenSpec:** `openspec/changes/archive/2026-12-26-fix-healthcheck-url/`
- **Plan:** `plans/PLAN-005-ARCHIVED.md`
- **Rama:** `feature/174-healthcheck-url` → PR a `develop` (`Closes #174`)

## Ficheros implicados

| Fichero | Cambio |
|---|---|
| `compose.yml` | `healthcheck.test` → `http://localhost:3000/api/v1/health` (sin barra) |
| `SELF-HOSTING.md` | 4 URLs de ejemplo/salud sin barra final (líneas ~1115, 1168, 1291, 1473) |
| `docs/docker.md` | línea del healthcheck sin barra final |
| `backend/tests/healthcheck_url.rs` | guarda de texto nueva (5 tests) |
| `backend/src/` | **sin cambios** |
| `Dockerfile` | **sin cambios** (no define `HEALTHCHECK`) |

## Cómo funciona

### Backend
- `backend/src/main.rs`: `.nest("/health", health_router())` dentro de `api_routes`, montado bajo `/api/v1`.
- `backend/src/http/health.rs`: `health_router()` define `.route("/", routing::get(check_health))` →
  ruta efectiva exactamente `/api/v1/health`. Responde `200 application/json`
  `{"status":200,"message":"Up and running","data":null}`.
- `backend/src/main.rs` cierra la app con
  `.fallback_service(ServeDir::new(STATIC_DIR).fallback(ServeFile::new("static/index.html")))`.
  Cualquier ruta desconocida bajo `/api/v1/...` (incluida `/api/v1/health/`) sirve la SPA con `200`.

Medido contra el contenedor local (`localhost/shuul:local`, v0.27.0, axum 0.8.7):
`/api/v1/health` → `200 application/json` · `/api/v1/health/` → `200 text/html`.

### Guarda de test (`backend/tests/healthcheck_url.rs`)
Patrón de `backend/tests/secret_hygiene.rs`: lee ficheros del repo desde `CARGO_MANIFEST_DIR/..`
(no necesita servidor ni BD ni depende del cwd). Comprueba:

1. El bloque `healthcheck:` de `compose.yml` usa exactamente `http://localhost:3000/api/v1/health` y
   no la variante con barra.
2. Ningún fichero del alcance (`compose.yml`, `SELF-HOSTING.md`, `docs/docker.md`) contiene la
   subcadena `/api/v1/health/`.
3. Tests unitarios del helper: detecta la variante con barra y no marca la canónica.

Si alguien reintroduce la barra, `cargo test --test healthcheck_url` falla en CI.

## Configuración / despliegue

No hay variables de entorno nuevas ni migraciones. Basta con desplegar el `compose.yml` corregido
(`docker compose up -d --force-recreate` o el equivalente en Podman): el healthcheck usa la URL sin
barra. No requiere rebuild de la imagen.

Verificación manual:

```bash
curl -f -sS http://127.0.0.1:3000/api/v1/health     # → JSON "Up and running"
docker inspect --format '{{json .Config.Healthcheck}}' shuul
```

## Decisiones

- **Se corrige la URL, no el router.** Registrar también `/api/v1/health/` duplicaría el contrato y
  dejaría el `200` de la SPA como comportamiento normal para URLs mal escritas.
- **Guarda por texto del repo** en vez de test de integración: el invariante es de configuración
  (`compose.yml` + docs), no de la aplicación; es rápido y corre en `cargo test`.
- **`skip_specs: true`** en el change de OpenSpec: no cambia comportamiento de la aplicación, es
  fix de tooling/docs + guarda de test.

## Follow-ups

1. **SPA fallback en `/api/v1/*` desconocido:** devuelve `200` con `index.html` en vez de `404`;
   enmascara URLs mal escritas (raíz de este issue).
2. **`safe_paths` con barra:** `backend/migrations/20260902000000_initial_schema.up.sql` guarda
   `'safe_paths', '^/api/v1/auth/, ^/api/v1/health/'` — la regex con barra final no casa con
   `/api/v1/health`.
3. `check_health` responde OK sin comprobar la BD (diseño actual, no es un bug de este issue).