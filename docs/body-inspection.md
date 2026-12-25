# Body Inspection / CRS Lite (Issue #166)

## Qué es

Añade inspección profunda del cuerpo de petición (`body`) y reglas tipo **OWASP CRS** a Shuul, permitiendo detectar SQLi, XSS, RCE u otros ataques en payloads POST. El WAF existente solo inspeccionaba cabeceras y campos simples; el cuerpo quedaba sin evaluar.

## Ficheros implicados

### Backend (Rust)

| Fichero | Cambio principal |
|---|---|
| `backend/src/models/new_request.rs` | Campos `body: Option<String>` y `post_args: BTreeMap<String, String>`; `derive_body_collections()` para parsear form‑urlencoded |
| `backend/src/models/condition.rs` | Nuevos operadores `@rx` (regex) y `@pm` (pattern literal) para colecciones `RequestBody` y `ArgsPost` |
| `backend/src/models/rule.rs` | Integración de las nuevas colecciones en el matching de condiciones |
| `backend/src/http/report.rs` | `ReportPayload` recibe `body`/`post_args` opcionales; `run_jail_pipeline` los deriva al construir `NewRequest` |
| `backend/src/models/log_collector.rs` | Visor de logs ya existía; ahora muestra eventos de body inspection |
| `backend/tests/tcp_body_test.rs` | 4 tests unitarios: `test_derive_body_collections_from_native_body`, `test_split_http_body_separates`, `test_new_request_from_tcp_has_native_body`, `test_body_size_limit_respected` |

### Frontend (TypeScript + React)

| Fichero | Cambio principal |
|---|---|
| `frontend/src/pages/admin/logs_page.tsx` | Muestra eventos de body inspection en el visor de logs (ya existía, restaurado tras refactor) |

### OpenSpec (specs archivados)

| Cambio | Ubicación |
|---|---|
| `openspec/archive add-body-inspection --yes` | `openspec/changes/archive/2026-12-24-add-body-inspection/` |
| Specs actualizadas | `openspec/specs/request-extraction/spec.md`, `openspec/specs/rule-matching/spec.md`, `openspec/specs/waf-pipeline/spec.md` |

### Documentación de despliegue

- `SELF-HOSTING.md` — variables `SHUUL_MAX_BODY_BYTES` (default 1_000_000) y `SHUUL_TCP_ENABLED` (default false). *Nota: handler TCP `/shuul_tcp` no se alineó con #166 y se dejó fuera de este PR.*

## Cómo funciona

1. **Extracción del body:** Cuando una petición POST llega con `Content-Type: application/x-www-form-urlencoded` o `multipart/form-data`, el backend llama a `NewRequest::derive_body_collections()` que:
   - Guarda el raw del body en `request.body` (string).
   - Parsea `key=value` pairs y pobla `request.post_args` (BTreeMap).
   - Si no hay body o no es el content-type adecuado, `body` es `None` y `post_args` queda vacío.

2. **Matching de reglas:** Las reglas WAF/Jail pueden ahora condicionar sobre `request.body` o `request.post_args[key]` usando operadores:
   - `@rx` — regex sobre el valor.
   - `@pm` — pattern literal (subcadena).
   Ejemplo de regla: `body @rx (?i'(?:SELECT|UNION|DROP).*)'` para detectar SQLi.

3. **Pipeline Jail:** `run_jail_pipeline` (en `backend/src/http/report.rs`) deriva `body`/`post_args` al construir `NewRequest`, de modo que el pipeline Jail también disponga de inspection cuando el Traefik report incluya body (futuro) o en tests.

4. **Límite de tamaño:** Settings `max_body_bytes: u64` default 1_000_000. Bodies mayores son truncados antes de parsear. Expone por env `SHUUL_MAX_BODY_BYTES`.

5. **Visor de logs:** Los eventos disparados aparecen en `/api/v1/shuul/logs` y en la página admin `logs_page.tsx`. Inclen lo que regla disparó y el payload redactado (respeto allowlists).

## Variables de entorno

| Variable | Default | Descripción |
|---|---|---|
| `SHUUL_MAX_BODY_BYTES` | `1_000_000` | Límite máximo de tamaño para el body. Bodies mayores serán truncados. |
| `SHUUL_TCP_ENABLED` | `false` | Activa modo TCP raw (`/shuul_tcp`). *No forma parte de #166; pendiente issue separado.* |

## Despliegue

No requiere nueva configuración de infraestructura si solo se usa la inspección integrada en el WAF/Jail. Para activar el modo TCP raw, añadir:

```yaml
# traefik.yml o traefik.yml.local
entryPoints:
  shuul_tcp:
    address: ":8081"
```

y en docker-compose:

```yaml
services:
  shuul:
    environment:
      - SHUUL_MAX_BODY_BYTES=1_000_000
      - SHUUL_TCP_ENABLED=true
```

## Decisiones de diseño

- **No se reincorporó `shuul_tcp`/`/tcp`**: no existía en el código/historial del repo y está fuera del alcance de #166. Se puede seguir como issue secundaria.
- **Colecciones `RequestBody` y `ArgsPost` son opcionales:** `None` / `BTreeMap::new()` en flujo WAF real (ForwardAuth no envía body), pero disponibles vía `/report` o llamadas directas.
- **Modo `log_only`/`enforce` coherente:** Cada regla puede establecer modo `log_only` para auditar sin bloquear, o `enforce` para aplicar. La prioridad de allowlists (`safe_paths`) sigue teniendo precedencia.
- **Testing:** `cargo test --test tcp_body_test` cubre 4 scenarios (derivation, split, native body, size limit). Tests frontend: `pnpm test --run` 190/190 OK.

## Follow-ups / Riesgos abiertos

- **TCP `/shuul_tcp` handler**: pendiente issue separado si se necesita inspección raw de conexiones TCP.
- **Límites de size en multipart**: el parsing actual es simple (form‑urlencoded); multipart con files enormes requiere validación adicional.
- **Compatibilidad con encoding no‑UTF8**: el body se guarda como `String`; charsets extra‑ASCII pueden truncarse o reemplazar‑se.
- **Extensión de operadores CRS**: `@pm` cubre substring; faltaría añadir `@contains`, `@startswith`, `@endswith` si se quiere paralelismo con CRS completa.
