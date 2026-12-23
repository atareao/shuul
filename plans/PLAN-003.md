# PLAN-003 — Community blocklists (CAPI) / feeds de IPs maliciosas (Issue #165)

> Estado: **PENDIENTE DE APROBACIÓN** (SDD fase 1). No se escribe código hasta aprobación explícita.
> Issue: #165 — Community blocklists (CAPI): feed de IPs maliciosas de la comunidad
> Base: `develop` (árbol limpio)

## 1. Objetivo

Añadir a Shuul una capa de **denegación por reputación de IP** basada en feeds comunitarios, como sustituto del gap que deja CrowdSec CAPI al retirar CrowdSec.

Criterios de aceptación (del issue):
- [ ] Configurar N fuentes de blocklist y refrescarlas automáticamente.
- [ ] Una IP presente en el feed recibe `403` en modo `enforce` y se registra en modo `log_only`.
- [ ] La allowlist tiene prioridad sobre el feed.
- [ ] Métricas visibles en el dashboard.

## 2. Decisiones de diseño (a confirmar en aprobación)

1. **Entidad propia, no reutilizar `ip_lists` manuales.** Las `ip_lists` existentes son curadas por usuario (CRUD manual, referenciadas por `@ipMatchF`). Los feeds son auto-sincronizados, versionados por fuente y con cadencia/estado. Se crea concepto nuevo: `blocklist_sources` (config) + `blocklist_entries` (IPs/redes sincronizadas). Se reutiliza `ipnetwork` y el patrón de instantánea en memoria.
2. **Lookup en memoria.** Instantánea `source_id -> { mode, networks: Vec<IpNetwork> }` cargada al arranque y refrescada tras sync. El matcheo es lineal sobre redes compiladas (mismo patrón que `IpListStore`/`@ipMatchF`), suficiente para feeds típicos; se deja nota para optimizar a trie si crece. (El issue pide O(1); para CIDR real el equivalente práctico es estructura en memoria sin I/O por request — se documenta la complejidad real).
3. **Punto de integración WAF.** En `backend/src/http/shuul.rs`, **después** de evaluar reglas WAF y **solo cuando ninguna regla WAF hizo match** (o cuando no hubo allow). Las reglas `allow=true` ya hacen short-circuit a 200 antes → la allowlist/allow-rule tiene prioridad natural. La comprobación de feed ocurre antes del chequeo de ban/no-match final. Se evalúa por fuente habilitada según su `mode` (`enforce`/`log_only`).
4. **Formato de feed v1.** Texto plano, una entrada por línea: IPv4/IPv6 o CIDR. Líneas vacías y comentarios `#`/`;` ignorados. Cubre FireHOL/Spamhaus DROP y listas tipo CAPI exportadas como texto. (El conector CAPI-auth específico queda como extensión futura si el formato difiere).
5. **Degradación segura.** Si un refresh falla: se conserva la última instantánea buena, se marca `status=failed` + `last_error`, el WAF sigue operando (fail-open respecto al refresco, no respecto a la última data válida).
6. **Allowlist prioritaria.** Se cumple por orden del pipeline (allow rule gana primero). Además se documenta el patrón recomendado: regla WAF allow con `@ipMatchF` sobre lista `infra` con peso bajo.

## 3. Modelo de datos (SQLite / sqlx)

Migración nueva en `backend/migrations/` (timestamp siguiente libre):

### `blocklist_sources`
- `id` INTEGER PK
- `name` TEXT NOT NULL UNIQUE (slug)
- `url` TEXT NOT NULL
- `format` TEXT NOT NULL DEFAULT 'plain_cidr'  (v1 solo `plain_cidr`)
- `mode` TEXT NOT NULL DEFAULT 'enforce' CHECK(mode IN ('enforce','log_only'))
- `enabled` INTEGER NOT NULL DEFAULT 1
- `refresh_interval_secs` INTEGER NOT NULL DEFAULT 1800
- `last_refresh_at` DATETIME NULL
- `last_success_at` DATETIME NULL
- `last_error` TEXT NULL
- `entry_count` INTEGER NOT NULL DEFAULT 0
- `etag` TEXT NULL (soporte futuro/condicional)
- `created_at` DATETIME NOT NULL
- `updated_at` DATETIME NOT NULL

### `blocklist_entries`
- `id` INTEGER PK
- `source_id` INTEGER NOT NULL FK -> blocklist_sources(id) ON DELETE CASCADE
- `network` TEXT NOT NULL (CIDR canonizado, ej `1.2.3.0/24`, `1.2.3.4/32`)
- UNIQUE(source_id, network)
- índice por `source_id`

Nota: no se guarda `ip_int`; el matcheo se hace contra `IpNetwork` en memoria. La BD es persistencia/recarga, no el camino caliente.

## 4. Contratos de API (protegidos por JWT, bajo `/api/v1`)

- `GET /api/v1/blocklist-sources` → lista fuentes + estado (entry_count, last_refresh_at, last_error, enabled, mode).
- `POST /api/v1/blocklist-sources` → crea fuente. Body: `{ name, url, format?, mode?, enabled?, refresh_interval_secs? }`. Valida URL, mode, nombre único.
- `GET /api/v1/blocklist-sources/{id}` → detalle fuente.
- `PUT /api/v1/blocklist-sources/{id}` → edita config (no las entries). Cambios de mode/enabled refrescan comportamiento; cambio de URL dispara refresh async.
- `DELETE /api/v1/blocklist-sources/{id}` → borra fuente y entries (CASCADE).
- `POST /api/v1/blocklist-sources/{id}/refresh` → refresh manual inmediato (async job / inline con timeout acotado). Responde 202/200 con estado.
- `GET /api/v1/blocklist-sources/{id}/entries?limit&offset` → (opcional v1) listar entries paginadas para inspección.

Respuestas de error: 400 input inválido, 401 sin auth, 404 no existe, 409 nombre duplicado.

### Variables de entorno (nuevas)
- `BLOCKLIST_REFRESH_ENABLED` (default `true`) — mata el scheduler globalmente.
- `BLOCKLIST_REFRESH_TICK_SECS` (default `60`) — tick del scheduler; cada fuente decide por su `refresh_interval_secs`.
- `BLOCKLIST_HTTP_TIMEOUT_SECS` (default `15`) — timeout descarga feed.
- `BLOCKLIST_MAX_ENTRIES_PER_SOURCE` (default `200000`) — límite de seguridad.

## 5. Backend (Rust) — tareas

### 5.1 Modelo y persistencia
- [ ] `backend/src/models/blocklist_source.rs`: structs `BlocklistSource`, `NewBlocklistSource`, `UpdateBlocklistSource`, `BlocklistSourceStatus` (serde/sqlx). CRUD SQLx.
- [ ] `backend/src/models/blocklist_entry.rs` (o dentro del mismo módulo): bulk replace entries por source (transacción: borrar entries de source + insertar nuevas + actualizar entry_count/last_refresh).
- [ ] `BlocklistStore` (in-memory): `Arc<RwLock<...>>` o `Mutex` consistente con el proyecto, mapa de fuentes habilitadas a redes compiladas; método `reload(pool)` y `is_blocked(ip: IpAddr) -> Option<MatchInfo { source_id, source_name, mode }>`.
- [ ] Registrar módulo en `models/mod.rs` y en `AppState` (store + config).

### 5.2 Migración
- [ ] Nueva migración SQL en `backend/migrations/` creando tablas + índices.

### 5.3 Fetch/parse de feeds
- [ ] `backend/src/blocklist_fetch.rs` (o `models/`): descargar URL (reqwest, ya dependencia), parsear líneas CIDR/IP, canonizar con `ipnetwork`, dedup, respetar límite max entries. Soportar comentarios `#`/`;` y líneas vacías. Validar esquema http/https.
- [ ] Tests unitarios del parser (CIDR, IP suelta, comentarios, líneas inválidas -> warning+skip, vacío, límite).

### 5.4 Scheduler
- [ ] Tarea background en `main.rs`: cada tick revisa fuentes enabled cuyo `next_refresh` venció; refresca con jitter/serialización por fuente; actualiza DB + store.reload(). Loguea resultado. Respeta `BLOCKLIST_REFRESH_ENABLED`.
- [ ] Refresh manual via endpoint reutiliza la misma función.

### 5.5 Integración WAF (`http/shuul.rs`)
- [ ] Tras el bloque de match de reglas WAF, si no hubo match: consultar `blocklist_store.is_blocked(client_ip)`.
- [ ] Si match y mode=`enforce`: incrementar stats blocked, audit log `denied` (category/source=`blocklist`, source_name/id), responder 403.
- [ ] Si match y mode=`log_only`: audit log `admitted`/evento específico `blocklist_log_only` (según convención existente de `should_log`), responder 200 (no bloquear). Contabilizar métrica.
- [ ] Si allow rule matcheó antes: NO llegar aquí (prioridad allowlist) — cubrir con test.
- [ ] Asegurar que no rompe pipeline jail/ban existente.

### 5.6 API HTTP
- [ ] `backend/src/http/blocklist_source.rs`: handlers CRUD + refresh. Registrar router en `main.rs`.
- [ ] Validación de input (nombre no vacío/slug, URL válida http/https, mode válido, interval >= min).

### 5.7 Stats / métricas
- [ ] Extender `StatsCollector` / `stats_cache` o añadir contador por fuente: `blocklist_hits_total`, hits por source, último refresh. Exponer en endpoint de stats existente (`/api/v1/stats` o equivalente) para que el dashboard lo pinte.
- [ ] Decisión mínima: añadir campos `blocklist` al snapshot de stats (hits enforce/log_only, top sources) sin romper schema existente.

## 6. Frontend (React/TS) — tareas

- [ ] API client: funciones para CRUD/refresh de blocklist sources.
- [ ] Página/Sección "Blocklists" (en menú): tabla de fuentes (nombre, url, modo, enabled, entries, last refresh, status/error, acciones refresh/edit/delete). Formulario crear/editar.
- [ ] Dashboard: tarjeta/métrica de "Blocklist hits" (enforce vs log_only) y/o por fuente, usando stats existentes.
- [ ] Estados vacíos, loading, errores; i18n si el proyecto lo usa.
- [ ] Tests frontend (Vitest) para componentes clave (render lista, submit form, modo badge).

## 7. Escenarios (Given/When/Then) — aceptación

1. **IP bloqueada en enforce**
   - GIVEN una fuente `firehol` habilitada, mode `enforce`, sincronizada con `1.2.3.0/24`
   - WHEN llega request WAF de `1.2.3.45` sin regla allow previa
   - THEN responde 403, audit log registra deny con source=`firehol`, stats blocked +1

2. **IP bloqueada en log_only**
   - GIVEN fuente mode `log_only` contiene `1.2.3.45/32`
   - WHEN llega request de `1.2.3.45`
   - THEN responde 200 (no bloquea), se registra evento/audit de log_only con source, métrica blocklist_log_only +1

3. **Allowlist tiene prioridad**
   - GIVEN regla WAF allow (peso menor / match) que permite `1.2.3.45` (o allowlist infra) Y fuente blocklist enforce contiene `1.2.3.45`
   - WHEN llega request de `1.2.3.45`
   - THEN responde 200 por allow rule, NO se aplica deny del feed

4. **Refresh automático**
   - GIVEN fuente con `refresh_interval_secs=60` y scheduler activo
   - WHEN pasa el intervalo
   - THEN se descarga el feed, se actualizan entries/entry_count/last_success_at, la instantánea en memoria refleja cambios sin reinicio

5. **Fallo de refresh (degradación)**
   - GIVEN fuente previamente sincronizada con entries
   - WHEN el refresh falla (timeout/500/parse error total)
   - THEN `status=failed` y `last_error` se guardan, la última instantánea buena sigue activa, el WAF no se cae

6. **Entrada inválida en feed**
   - GIVEN feed con líneas válidas y una línea inválida
   - WHEN se parsea
   - THEN líneas válidas se cargan, la inválida se descarta con warning (no aborta todo el feed)

7. **Múltiples fuentes**
   - GIVEN fuente A (enforce) y fuente B (log_only) configuradas
   - WHEN IP está en B pero no en A
   - THEN se aplica modo de B (log_only, 200 + log)

8. **CRUD fuente protegido**
   - GIVEN usuario sin JWT
   - WHEN llama POST/GET/DELETE /api/v1/blocklist-sources
   - THEN 401

9. **Métricas dashboard**
   - GIVEN hits de blocklist acumulados
   - WHEN GET /api/v1/stats
   - THEN el payload incluye métricas de blocklist (totales y/o por fuente) visibles en UI

## 8. Gates de validación

Backend:
- `cargo fmt --check`
- `cargo clippy -- -D warnings`
- `cargo test` (unit + integration relevantes)

Frontend:
- `pnpm run lint` (si aplica)
- `pnpm run build`
- `npx tsc --noEmit`
- `pnpm test`

Manual/smoke:
- crear fuente con URL de prueba local, refresh, verificar 403/200 según modo, verificar prioridad allow.

## 9. Riesgos y mitigaciones

- **Falsos positivos / bloqueo de IP legítima:** modo `log_only` por defecto recomendado en docs; allowlist prioritaria; refresh conserva última buena.
- **Rendimiento en ForwardAuth:** lookup en memoria (sin DB por request); límite `BLOCKLIST_MAX_ENTRIES_PER_SOURCE`; log de tamaño.
- **Feed malicioso/enorme:** timeout HTTP, límite de bytes/entries, parseo streaming/línea a línea.
- **SSRF por URL de fuente:** validar esquema http/https; (opcional) restringir redes privadas según política — documentar.
- **Concurrencia:** refresh swaps snapshot atómicamente (RwLock/Mutex); no bloquear path de request.

## 10. Fuera de alcance (v1)

- Conector CAPI autenticado propietario (si requiere API key/formato especial) — se deja como fuente `plain_cidr`/URL genérica primero; ampliar en follow-up.
- Trie/radix optimizado (solo si tamaño lo exige).
- Auto-aplicar feeds como reglas WAF separadas.

## 11. Secuencia de ejecución (tras aprobación)

1. Fase SDD: crear change OpenSpec `openspec/changes/add-community-blocklists/` (proposal + delta specs + tasks) → **STOP para aprobación**.
2. Implementación por delegación (TDD): 
   - `@backend-dev` modelo+migración+store+parser+scheduler+integración WAF+API
   - `@frontend-dev` UI + cliente API + métricas dashboard
3. Auditoría: `@rust-reviewer` y `@react-reviewer`.
4. Verificación end-to-end contra criterios de aceptación.
5. Docs `docs/community-blocklists.md` + archivar plan.

## 12. Referencias

- Issue #165
- `openspec/specs/ip-lists/spec.md`
- `backend/src/models/ip_list.rs`, `backend/src/http/shuul.rs`, `backend/src/models/stats.rs`, `backend/src/main.rs`
- `AGENTS.md` (SDD+TDD, gitflow)
