# Proposal: add-community-blocklists

## Why

Shuul carece de fuente comunitaria de IPs maliciosas comparable a la capa de blocklists (CAPI) que ofrece CrowdSec al retirar este. Actualmente Shuul solo bloquea por reglas propias y rate-limiting (fail2ban-style). Los gaps críticos son:

- Ninguna fuente externa agregada de IPs con reputación.
- Sin carga automática ni refresco programado.
- Sin lookup O(1) por IP para denegación rápida en el camino ForwardAuth.
- Sin integración WAF con modos `enforce` (403) / `log_only` (200 + audit).
- Sin prioridad de allowlist sobre feeds externos.
- Sin métricas/dashboards de visibilidad.

## What Changes

1. **Nuevas tablas SQLite** (`blocklist_sources`, `blocklist_entries`) con migración `V1_2__blocklists.sql`. `blocklist_sources` gestiona config (URL, cadence, mode enforce/log_only, enabled/failed estado). `blocklist_entries` almacena redes CIDR canonizadas por fuente.

2. **`BlocklistStore` en memoria** (`Arc<RwLock<HashMap<...>>`)**.** Mapa `source_id -> { mode, networks: Vec<IpNetwork> }` compilado al arranque y refrescado tras cada sync. El matcheo es lineal sobre redes `IpNetwork` (mismo patrón que `@ipMatchF` en `IpListStore`). Sin I/O por request. Se deja nota para optimizar a trie si la cantidad de entries crece (>100k).

3. **Integración WAF** (`backend/src/http/shuul.rs`). **Después** de evaluar reglas WAF (con allow prioritario), si no hubo match WAF: consultar `blocklist_store.is_blocked(client_ip)`. Decisión según mode de fuente:
   - `enforce` → incrementar `blocklist_hits_enforce`, audit log `denied` (source=blocklist, source_id/name), responder `403 Forbidden`.
   - `log_only` → incrementar `blocklist_hits_log_only`, audit log evento `blocklist_log_only` (o reusando `admitted` con tag source), responder `200 OK` (no bloquea).
   - Si IP está en allowlist natural (regla WAF allow con `@ipMatchF` sobre lista `infra` o peso 0) → bypass total, no se evalúa feed.

4. **Tarea scheduler** background Tokio que itera sobre fuentes `enabled` cuyo `next_refresh` venció, descarga feed (`GET` a URL), parsea líneas CIDR/IP (`#` y `;` comentarios, vacío skip), canoniza con `ipnetwork`, realiza `bulk_upsert` (borrar entries old + insertar new + actualizar `entry_count/last_success_at/last_error`), actualiza `status`. Respeta `BLOCKLIST_REFRESH_ENABLED`, jitter/serialización por fuente, timeout `BLOCKLIST_HTTP_TIMEOUT_SECS`.

5. **API endpoints JWT** (`/api/v1/blocklist-sources`):
   - `POST` — crear fuente (body: `{name, url, format?, mode?, enabled?, refresh_interval_secs?}`)
   - `GET` — listar todas fuentes + estado (entry_count, last_refresh_at, last_error, enabled, mode).
   - `GET {id}` — detalle fuente.
   - `PUT {id}` — edita config (cambio de URL dispara refresh async).
   - `DELETE {id}` — borra fuente + entries (CASCADE).
   - `POST {id}/refresh` — refresh manual inmediato.

6. **Variables de entorno nuevas:**
   - `BLOCKLIST_REFRESH_ENABLED` (default `true`) — mata scheduler global.
   - `BLOCKLIST_REFRESH_TICK_SECS` (default `60`) — tick del scheduler.
   - `BLOCKLIST_HTTP_TIMEOUT_SECS` (default `15`) — timeout descarga feed.
   - `BLOCKLIST_MAX_ENTRIES_PER_SOURCE` (default `200000`) — límite de seguridad.

7. **Frontend (React/TS):** sección “Blocklists” en panel admin: tabla fuentes, crear/editar/borrar/refresh; dashboard métricas (hits enforce/log_only, top sources, hit rate). Usa API client + stats existentes.

8. **Documentación:** `docs/community-blocklists.md` con decisiones, vars de entorno, cómo agregar nueva fuente, modo `log_only` vs `enforce`.

## Non-goals (v1)

- Conector CAPI autenticado propietario (requiere API key/scheme especial) — queda como fuente `plain_cidr`/URL genérica; ampliar en follow-up.
- Optimización trie/radix (solo si tamaño lo exige; v1 usa escaneo lineal sobre `IpNetwork` en memoria).
- Auto-aplicar feeds como reglas WAF separadas (quedan como denegación por feed con modos).
- Versionado de esquema de feed más allá de `plain_cidr` v1.

## Impact

- `backend/src/models/blocklist_source.rs` (nuevo módulo).
- `backend/src/models/blocklist_entry.rs` (nuevo módulo o integrarlo).
- `backend/src/models/blocklist_store.rs` (instantánea en memoria + reload).
- `backend/src/blocklist_fetch.rs` (parser de feed + download).
- `backend/src/blocklist_scheduler.rs` (tarea tokio).
- `backend/src/http/shuul.rs` (nueva etapa post-match WAF).
- `backend/src/http/blocklist_source.rs` (handlers CRUD + refresh).
- `backend/migrations/V1_2__blocklists.sql` (tablas + índices).
- `frontend/src/components/admin/blocklists_page.tsx` (UI gestión).
- `frontend/src/components/admin/stats_blocklists.tsx` (métricas).
- `openspec/specs/blocklists/spec.md` (contratos + escenarios).
- `openspec/changes/add-community-blocklists/` (proposal + delta specs + tasks).

**Consecuencia visible aceptada:** al alta la primera fuente, el catálogo de reglas muestra nueva sección “Blocklist sources” en admin; modo `log_only` por defecto recomendado en docs para evitar bloqueos accidentales hasta validar feeds.

## Dependencies

- `ipnetwork` — ya dependencia del proyecto (parseo y canonización CIDR). Usado ya por `IpList`.
- `reqwest` — ya dependencia (cliente HTTP). Usado en backend.
- `tokio` — ya dependencia (background tasks). Usado ya en otras areas.
- SQLite / sqlx — ya configurado.

## Risks

- Falsos positivos en matching: modo `log_only` por defecto recomendado hasta validar feeds; allowlist prioritaria por orden pipeline.
- SSRF por URL de fuente: validar esquema http/https solo; documentar restricción de redes privadas si necesario.
- Performance en path ForwardAuth: lookup en memoria O(n) sobre redes compiladas; límite `BLOCKLIST_MAX_ENTRIES_PER_SOURCE` (default 200k) + log de tamaño; tolerable para feeds típicos (miles, no cientos de miles).
- Feed malicioso/enorme: timeout HTTP, límite bytes/entries, parseo streaming/línea a línea; abortar feed completo si líneas > límite.
- Race condition refresh concurrent: usar `Mutex` alrededor escrituras SQLite; tareas serialized por fuente; snapshot swap atómico con `RwLock`.
- Race condition enable/disable: si source queda disabled mid-refresh, se conservan entries anteriores.

---
*Fin del proposal.*
