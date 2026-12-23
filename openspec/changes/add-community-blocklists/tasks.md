# Tasks — add-community-blocklists (SDD+TDD)

## Legend
- `[ ]` — pendiente, no comenzado
- `[x]` — completado / verde
- `[±]` — en progreso

## 1. Modelo y persistencia (Backend / Rust)

### 1.1 Modelos SQLx
- [ ] `backend/src/models/blocklist_source.rs`: structs `BlocklistSource`, `NewBlocklistSource`, `BlocklistSourceStatus` con serde/sqlx; CRUD completo (create, list_all, get_by_id, update_status, delete).
- [ ] `backend/src/models/blocklist_entry.rs` (o integrarlo en blocklist_source.rs): struct `BlocklistEntry` + método `bulk_upsert(conn, source_id, entries)` que: transacción `DELETE FROM blocklist_entries WHERE source_id = ?` + `INSERT INTO blocklist_entries ...` + `UPDATE blocklist_sources SET entry_count = ?, last_refresh_at = now(), last_error = NULL`.
- [ ] Registrar ambos módulos en `backend/src/models/mod.rs` y añadirlos a `AppState` (campo `blocklist_store: Arc<RwLock<...>>`).

### 1.2 Migración SQLite
- [ ] Nueva migración `backend/migrations/V1_2__blocklists.sql` que:
  - Crea tabla `blocklist_sources` con todas las columnas definidas (PK, UNIQUE name, URL, format default plain_cidr, mode CHECK enforce/log_only, enabled default 1, refresh_interval_secs default 1800, last_refresh_at NULL, last_error NULL, entry_count default 0, etag NULL, timestamps).
  - Crea tabla `blocklist_entries` con PK, source_id FK ON DELETE CASCADE, network TEXT NOT NULL, UNIQUE(source_id, network).
  - Índice `idx_blocklist_entries_source_id ON blocklist_entries(source_id)`.

### 1.3 Store en memoria
- [ ] `backend/src/models/blocklist_store.rs`: struct `BlocklistStore` con `Arc<RwLock<HashMap<u64, BlocklistSourceSnapshot>>>` donde `BlocklistSourceSnapshot = { source_id: u64, mode: String, networks: Vec<IpNetwork> }`.
- [ ] Método `store.reload(pool)` que:
  1. `SELECT source_id, mode, network FROM blocklist_entries INNER JOIN blocklist_sources ON blocklist_entries.source_id = blocklist_sources.id WHERE blocklist_sources.enabled = 1`.
  2. Agrupar por source_id, compilar cada red con `ipnetwork::IpNetwork::parse` y almacenar.
- [ ] Método `store.is_blocked(ip: std::net::IpAddr) -> Option<MatchInfo { source_id: u64, source_name: String, mode: String }` que escaneá la red compilada por source y devuelva el primero que coincide.

## 2. Fetch y parseo de feeds

### 2.1 Fetch descarga
- [ ] `backend/src/blocklist_fetch.rs` (o `models/blocklist_fetch.rs`): función `fetch_source(url: &str, timeout_secs: u64) -> Result<Vec<String>, String` que usa `reqwest::Client::get(url).timeout(Duration::from_secs(timeout_secs)).await?.text().await?`; validar esquema http/https; devolver error si no es GET-friendly.

### 2.2 Parser CIDR/IP
- [ ] Mismo módulo o `blocklist_fetch.rs`: función `parse_feed_lines(lines: Vec<String>, max_entries: u64) -> Result<Vec<String>, String` que:
  - Itera líneas, trima, ignora vacío y líneas que empiezan con `#` o `;`.
  - Para cada candidata, `ipnetwork::IpNetwork::parse(candidate)`:
    - Si OK, añadir a vector candidatas (con `to_string()` canónico).
    - Si error, `warn!` y skip (no abortar todo).
  - Si `vec.len() > max_entries`, cortar y `warn!` excedente.
  - Devolver `Ok(canonical_networks)`.

### 2.3 Tests unitarios del parser
- [ ] Test: líneas válidas + comentarios + vacío → solo válidas cargadas.
- [ ] Test: línea inválida (ej. `999.999.999.999`) → warning + skip, resto continúa.
- [ ] Test: límite max_entries → corte + warning.
- [ ] Test: IP simple (sin máscara) → canonización automática a /32.

## 3. Scheduler background

### 3.1 Tarea en main.rs
- [ ] En `backend/src/main.rs`: después del bloque de inicialización, crear `tokio::spawn(async move { ... })` que:
  - Tick cada `BLOCKLIST_REFRESH_TICK_SECS` segundos (default 60).
  - Iterar sobre fuentes `enabled` del store.
  - Para cada fuente, comprobar si `now >= source.next_refresh` (almacenar `next_refresh = now + refresh_interval_secs`).
  - Si toca refrescar: llamar a `refresh_source(conn, source_id)` (ver 4.1).
  - Actualizar `source.status`, `source.last_refresh_at`, `source.entry_count` en DB.
  - Loguear resultado (éxito: entries_count, fallo: error type).
  - Respetar `BLOCKLIST_REFRESH_ENABLED` (si false, scheduler no inicia / sale al primo tick).

### 3.2 Refresh manual via endpoint
- [ ] Reutilizar la misma función `refresh_source` también en endpoint `POST /api/v1/blocklist-sources/{id}/refresh`.

## 4. Integración WAF (`http/shuul.rs`)

### 4.1 Nueva etapa post-match
- [ ] En `backend/src/http/shuul.rs`, **después** del bloque donde `matched` ya no es `None` (allow rule ganó → 200, o todas las reglas procesadas sin allow), añadir:
  ```rust
  // Post-match blocklist check — solo si no hubo allow short-circuit
  let blocklist_match = blocklist_store.is_blocked(client_ip);
  if let Some(mbi) = blocklist_match {
    let source = &mbi.source_name;
    let mode = &mbi.mode;
    if *mode == "enforce" {
      // blocked
      audit_log!("denied", "pipeline": "blocklist", "source": source, "source_id": mbi.source_id, "ip": client_ip, "category": "blocklist_enforce");
      increment_stats_blocklist_enforce();
      return StatusCode::FORBIDDEN;
    } else if *mode == "log_only" {
      // log_only → 200 pero registramos
      audit_log!("admitted", "pipeline": "blocklist", "source": source, "source_id": mbi.source_id, "ip": client_ip, "category": "blocklist_log_only");
      increment_stats_blocklist_log_only();
      // continuar normal (200)
    }
  }
  ```
- [ ] Asegurar que el `drop(rules)` ya sucedió antes y no hay lock contention.
- [ ] Verificar que no rompe pipeline jail/ban existente (no entra en ese camino; es WAF-only).

### 4.2 Funciones de stats helper
- [ ] `increment_stats_blocklist_enforce()` / `increment_stats_blocklist_log_only()` que suman a `StatsCollector` (o añadimos campos nuevos al snapshot `stats_cache`).

## 5. API HTTP handlers

### 5.1 CRUD handlers
- [ ] `backend/src/http/blocklist_source.rs`: handlers asíncronos protegidos por JWT (`axum::extract::State<AppState>`, `auth::Jwt`) para:
  - `POST /api/v1/blocklist-sources` → validar body `{name, url, format?, mode?, enabled?, refresh_interval_secs?}`; validar nombre único; crear fila; return 201 + source resumido.
  - `GET /api/v1/blocklist-sources` → listar todas con `entry_count`, `status`, `last_refresh_at`, `last_error`, `mode`, `enabled`.
  - `GET /api/v1/blocklist-sources/{id}` → detalle; 404 si no existe.
  - `PUT /api/v1/blocklist-sources/{id}` → editar config (nombre, url, mode, enabled). **Cambio de URL** → disparar refresh async (no bloquear respuesta). Cambio de `mode` → recargar store instantánea.
  - `DELETE /api/v1/blocklist-sources/{id}` → borrar (CASCADE entries); 409 si hay reglas que la referencian (opcional v1, bloqueado por FK CASCADE).

### 5.2 Refresh handler
- [ ] `POST /api/v1/blocklist-sources/{id}/refresh` → función async que:
  1. Validar fuente existe.
  2. Ejecutar `refresh_source(conn, source_id)` (fetch + parse + bulk_upsert + store.reload).
  3. Return 202 Accepted con estado actualizado (entry_count, status, last_refresh_at).
  4. Si error: return 200 con `last_error` y `status=failed`.

## 6. Frontend (React/TS)

### 6.1 API client
- [ ] `frontend/src/lib/blocklistApi.ts`: funciones `fetchSources()`, `createSource(body)`, `refreshSource(id)`, `deleteSource(id)`, `getSource(id)`.

### 6.2 Página Blocklists admin
- [ ] `frontend/src/components/admin/BlocklistsTable.tsx`: tabla con columnas Name, URL, Mode (badge enforce/log_only), Enabled, Entries count, Last refresh, Status (healthy/failed), Actions (refresh, edit, delete).
- [ ] `frontend/src/components/admin/BlocklistForm.tsx`: formulario crear/editar con campos Name (text), URL (text, validar http/https), Mode select (enforce/log_only), Enabled toggle, Refresh interval (opcional).
- [ ] `frontend/src/components/admin/BlocklistsPage.tsx`: página que usa el Layout admin, muestra la tabla + formulario submit; loading, error, empty states.

### 6.3 Dashboard métricas
- [ ] `frontend/src/components/admin/BlocklistStats.tsx`: tarjetas `hits_enforce`, `hits_log_only`, tabla `top_sources` (name + count), hit rate %.
- [ ] Usar `useQuery` `GET /api/v1/stats` (extender existing stats endpoint o crear bloque `blocklist` en response).
- [ ] Mostrar modo “sincronizando…” mientras scheduler no ha corrido suficiente tiempo.

### 6.4 Tests frontend
- [ ] `frontend/src/BlocklistsPage.test.tsx`: render tabla, submit form válido, submit form inválido (URL sin http), modo badge.
- [ ] `frontend/src/BlocklistStats.test.tsx`: métricas render con datos mock, Estados loading/error.

## 7. Escenarios de aceptación (Given/When/Then) — checkeo manual/smoke

### Escenario A — Flujo completo end-to-end
1. **Given** un contenedor `shuul` en `develop` con la migración aplicada y el scheduler corriendo.
2. **When** se crea una fuente `POST /api/v1/blocklist-sources {name: "firehol", url: "http://example.com/blocklist.txt", mode: "enforce"}`.
3. **And** se hace refresh manual `POST /api/v1/blocklist-sources/1/refresh` con un feed que contiene `1.2.3.0/24`.
4. **And** se envía request WAF con IP `1.2.3.45` y **sin** regla allow previa.
5. **Then** respuesta `403 Forbidden`, audit log `denied` con source=`firehol`, stats `blocklist_hits_enforce +1`.

### Escenario B — Modo log_only
1. **Given** misma configuración pero `mode: "log_only"`.
2. **When** request IP `1.2.3.45` como arriba.
3. **Then** respuesta `200 OK`, audit log `blocklist_log_only` con source=`spamhaus` (o firehol), stats `blocklist_hits_log_only +1`.

### Escenario C — Allowlist prioridad
1. **Given** regla WAF allow con `@ipMatchF` sobre lista `infra` que permite IP `1.2.3.45` + misma fuente enforce con `1.2.3.45`.
2. **When** request IP `1.2.3.45`.
3. **Then** respuesta `200`, NO se aplica deny del feed (allow wins por orden pipeline).

### Escenario D — Refresh automático
1. **Given** fuente con `refresh_interval_secs=60` y scheduler activo 61 segundos después.
2. **When** nuevo request con IP que estaba en feed anterior pero no en nuevo feed refrescado.
3. **Then** IP ya no bloqueada (bypass o allow), instantánea refleja nueva data, `last_success_at` actualizado.

### Escenario E — Fallo de refresh (degradación)
1. **Given** fuente con entries previas, se fuerza fallo (URL inválida o timeout).
2. **When** pasa tick scheduler siguiente.
3. **Then** `status=failed`, `last_error` guardado, instantánea conserva última buena, WAF sigue con data antigua.

### Escenario F — Múltiples fuentes
1. **Given** fuente A (enforce, red `1.2.3.0/24`) y fuente B (log_only, red `1.2.3.45/32`).
2. **When** IP `1.2.3.45`, no allow rule.
3. **Then** fuente A no mata (IP no en su red), fuente B mata → `200` con audit log `blocklist_log_only` de fuente B.

### Escenario G — Endpoint sin auth
1. **Given** llamada any `POST/GET/DELETE /api/v1/blocklist-sources*` sin JWT.
2. **When** servidor procesa.
3. **Then** 401 Unauthorized.

## 8. Gates de validación (por ejecutar tras implementación)

### Backend
- [ ] `cargo fmt --check` — formato correcto.
- [ ] `cargo clippy -- -D warnings` — cero warnings (incluir nuevos módulos).
- [ ] `cargo test` — todos los tests nuevos pasan (unit + integration: parser, store reload, WAF post-match, API CRUD).
- [ ] `cargo test -- integration` — tests de extremo a extremo que cubran los escenarios A-F.

### Frontend
- [ ] `pnpm run build` — build exitoso.
- [ ] `npx tsc --noEmit` — sin errores de tipo.
- [ ] `pnpm test` — tests vitest pasan para BlocklistsPage y BlocklistStats.

### Manual/Smoke
- [ ] Crear fuente con URL local (ej. `http://127.0.0.1:PORT/feeds/test_blocklist.txt` con entradas CIDR), refresh, verificar 403/200 según modo, verificar prioridad allowlist.
- [ ] Detener scheduler (`BLOCKLIST_REFRESH_ENABLED=false`), verificar que source queda paused y no refresca automáticamente.
- [] Dashboard muestra métricas después de varios hits.

## 9. Referencias

- Issue #165
- `openspec/specs/ip-lists/spec.md` (lista manual, concepto separada)
- `backend/src/models/ip_list.rs`, `backend/src/http/shuul.rs`, `backend/src/models/stats.rs`
- `AGENTS.md` (SDD+TDD, gitflow, never pony tail)
- `openspec/specs/rules/spec.md` (contraste: este change MODIFICA adding blocklist reqs; ip_lists unchanged)
- `openspec/operativa.md` (ciclo change→spec→tasks→archive)
SCHEDULING_EOF
echo "tasks.md creado"
wc -l openspec/changes/add-community-blocklists/tasks.md
