# Blocklists comunitarias (feeds de IPs maliciosas)

> Capabilities: denegación por reputación de IP basada en feeds comunitarios
> (FireHOL, Spamhaus DROP, CAPI…) sincronizados en *push* por Shuul, no
> referenciadas por reglas `@ipMatchF`. Distinto de las listas de IPs curadas
> por usuario (`ip_lists`), que se editan a mano: una **fuente** es auto-sync,
> con cadencia, estado y modo de decisión.

## Qué es

Una fuente de blocklist es una URL de un feed de IPs maliciosas —texto plano,
una red por línea— que Shuul descarga, parsea, persiste y carga en una
instantánea en memoria que consulta el WAF en cada petición, sin I/O por
request.

- `blocklist_sources` — configuración y estado de cada feed (URL, formato,
  modo, enabled, cadencia, marcas de la última sincronización).
- `blocklist_entries` — una red por fila (`network` con notación CIDR
  canonizada), `UNIQUE(source_id, network)`, FK `ON DELETE CASCADE`.
- `BlocklistStore` — instantánea en memoria `source_id → { nombre, modo, redes
  compiladas }`, que se carga al arrancar y se refresca tras cada cambio.

## Cómo funciona

### El pipeline del WAF (etapa post-match)

En `http/shuul.rs`, **después** del bloque de matcheo de reglas (donde un
`allow=true` ya hace short-circuit a `200`), si no hubo allow y **ninguna** regla
matcheó, el pipeline consulta `app_state.blocklist.store.is_blocked(client_ip)`:

| Modo de la fuente | Efecto |
|---|---|
| `enforce` | responde `403`, audita `denied` con `pipeline=blocklist` y `category=blocklist_enforce`, suma al contador `blocklist_hits_enforce` |
| `log_only` | responde `200` (no bloquea), audita `blocklist_log_only`, suma al contador `blocklist_hits_log_only` |

La prioridad entre varias fuentes que matchean la misma IP: `enforce` gana
`log_only`; a igualdad de modo, la de `source_id` menor. Es un orden total,
determinista, que no depende del orden del `HashMap`.

La allowlist del WAF tiene prioridad natural sobre el feed: un regla `allow=true`
que casa hace short-circuit a `200` **antes** del bloque de blocklist, así que
el feed no llega a evaluarse. El camino de baneo posterior (`log_only`) no se
rompe: la petición sigue su curso normal.

### El ciclo de refresco

`blocklist_fetch::refresh_source(app_state, source_id)`:

1. Toma el lock `blocklist.refresh_lock` (serializa el scheduler y un refresco
   manual sobre la misma fuente).
2. Descarga el feed (`fetch_source`, timeout `BLOCKLIST_HTTP_TIMEOUT_SECS`,
   esquema http/https, límite de cuerpo 64 MiB).
3. Parsea (`parse_feed_lines`): ignora comentarios (`#`, `;`) y vacías,
   canoniza y deduplica, descarta con `warn!` lo que no parsea, corta en
   `BLOCKLIST_MAX_ENTRIES_PER_SOURCE`.
4. Persiste (`bulk_replace`, transacción) y marca la fuente:
   - éxito → `entry_count`, `last_success_at`, `last_error = NULL`;
   - fallo → `last_error`, `last_success_at` se **conserva** (la marca de la
     última sincronización buena).
5. Refresca la instantánea en memoria (`store.refresh`), que intercambia el
   snapshot atómica.

El scheduler (`main.rs`) iterra cada `BLOCKLIST_REFRESH_TICK_SECS` las fuentes
`enabled` cuyo intervalo venció (`is_due`, comparación en Rust con chrono, no en
SQL).

### La estado derivado

El `status` que expone la API **no** se persiste: se deriva de `last_error` y
`last_success_at`.

| `last_error` | `last_success_at` | `status` |
|---|---|---|
| `NULL` | `NULL` | `unknown` (nunca sincronizada) |
| `NULL` | marca | `healthy` |
| mensaje | se conserva la marca anterior | `failed` |

## Ficheros implicados

- `backend/migrations/20261223000000_create_blocklists.{up,down}.sql` — tablas
  e índice.
- `backend/src/models/blocklist_source.rs` — struct `BlocklistSource`, `New`,
  `Update`, CRUD, marcas de refresco, `is_due`, validación (nombre slug, URL,
  modo, formato, cadencia).
- `backend/src/models/blocklist_entry.rs` — struct `BlocklistEntry`, `bulk_replace`
  (transacción DELETE + INSERT OR IGNORE), lecturas paginadas.
- `backend/src/models/blocklist_store.rs` — instantánea en memoria, `load`,
  `refresh`, `is_blocked`, prioridad de fuentes.
- `backend/src/blocklist_fetch.rs` — configuración de entorno, `fetch_source`,
  `parse_feed_lines`, `refresh_source`, `refresh_due_sources`.
- `backend/src/http/blocklist_source.rs` — endpoints del router
  `/api/v1/blocklist-sources` (protegidos por JWT).
- `backend/src/http/shuul.rs` — la etapa post-match del WAF.
- `backend/src/models/stats.rs` — contadores de blocklist (`record_blocklist_hit`).
- `backend/src/http/stats.rs` — endpoint `GET /api/v1/stats/blocklist`.
- `backend/tests/blocklists_test.rs` — tests de integración del API.

## Variables / configuración

| Variable | Por defecto | Qué es |
|---|---|---|
| `BLOCKLIST_REFRESH_ENABLED` | `true` | Interruptor global del scheduler |
| `BLOCKLIST_REFRESH_TICK_SECS` | `60` | Tick del scheduler (se eleva a ≥ 1) |
| `BLOCKLIST_HTTP_TIMEOUT_SECS` | `15` | Timeout de descarga de un feed (se eleva a ≥ 1) |
| `BLOCKLIST_MAX_ENTRIES_PER_SOURCE` | `200000` | Tope de entradas aceptadas por fuente |

## Cómo habilitar / desplegar

1. Levar la migración `20261223000000_create_blocklists.up.sql` (al arrancar el
   servidor las corre `sqlx::migrate`; en un despliegue se aplica las
   migraciones pendientes).
2. Crear las fuentes por la API `POST /api/v1/blocklist-sources` (o al
   arrancar, sin ellas, el store arranca vacío y el WAF no deniega nada).
3. Levantar el scheduler por defecto (`BLOCKLIST_REFRESH_ENABLED=true`); para
   deshabilitarlo, pon `false` (el refresco manual sigue vivo).

## Endpoints (protegidos por JWT, prefijo `/api/v1`)

| Método | Ruta | Qué hace |
|---|---|---|
| `POST` | `/blocklist-sources` | Crea una fuente (`201`; `409` nombre duplicado; `400` config inválida) |
| `GET` | `/blocklist-sources` | Lista todas con su estado (id, name, url, mode, enabled, entry_count, status, last_refresh_at, last_error) |
| `GET` | `/blocklist-sources/{id}` | Lee una fuente (`404` si no existe) |
| `PUT` | `/blocklist-sources/{id}` | Edita la configuración; un cambio de `mode`/`enabled` refresca la instantánea antes de responder |
| `DELETE` | `/blocklist-sources/{id}` | Borra la fuente; sus entradas caen por `ON DELETE CASCADE` |
| `POST` | `/blocklist-sources/{id}/refresh` | Refresca ya (fetch + parse + persist + instantánea); un feed que falló responde `200` con `status=failed` y `last_error` |
| `GET` | `/blocklist-sources/{id}/entries?limit&offset` | Lista una página de las entradas, con el total |
| `GET` | `/stats/blocklist` | Métricas: `hits_enforce_total`, `hits_log_only_total`, `top_sources` (id/name/count) |

## Decisiones

- **`status` derivado, no persistido**: una segunda origen de verdad podría
  desincronizarse de sus columnas; derivarlo lo hace imposible.
- **Prioridad `enforce` > `log_only`**: un denegación no degrada a un simple
  registro porque otra fuente también matchee; el empate lo rompe por
  `source_id` menor (orden total).
- **`bulk_replace` no toca las marcas**: las escribe `mark_refresh_success`,
  para que un refresco fallido no vacie las entradas anteriores (degradación
  segura); la escritura bulk es `INSERT OR IGNORE` + `UNIQUE(source_id, network)`
  del esquema.
- **Lectura del store `LEFT JOIN`**: una fuente habilitada sin entradas aparece
  con cero redes, que es el estado honesto tras un refresco que no trajo nada.
- **`/stats/blocklist` vs `/stats`**: el spec pide el campo `blocklist` en
  `/api/v1/stats` («o equivalent»). Se optiza por un sub-recurso dedicado
  (`read_blocklist`), como en las métricas que ya existen (`/stats/top_rules`),
  para no inflar el payload del endpoint general.
- **`refresh` vs `reload`**: la store usa `refresh` (como `IpListStore`), no
  `reload`, por coherencia del código.

## Follow-ups / riesgos

- Optimización trie/radix si los feeds crecian hasta las decenas de miles de
  redes (hoy escaneo lineal sobre `IpNetwork`; anotado como extensión futura).
- Conector CAPI autoso (requiere API key / scheme especial): queda como fuente
  `plain_cidr`/URL genérica; ampliar en un follow-up.
- El escaneo del store es lineal; si los feeds crecian mucho, el primer paso
  sería un radix/trie (no es una deuda silenciosa, se la deuda anotada).
