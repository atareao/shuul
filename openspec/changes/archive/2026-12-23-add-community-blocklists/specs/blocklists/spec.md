# blocklists Specification

## Purpose

Este capability añade a Shuul una capa de denegación por reputación de IP basada en feeds comunitarios (blocklists / CAPI). Shuul ya tiene `ip_lists` curados manualmente por usuario y referenciados por `@ipMatchF`. Los feeds son auto-sincronizados, versionados por fuente y con cadencia/estado. Este spec define la capa nueva: `blocklist_sources` (config/estado) + `blocklist_entries` (redes CIDR sincronizadas) + integración WAF + dashboard métricas.

## ADDED Requirements

### Requirement: Las fuentes de blocklist se configuran y persisten

Una fuente SHALL persistirse en la tabla `blocklist_sources` con nombre único, URL, formato, modo (`enforce`/`log_only`), enabled/failed estado, cadencia y contadores. El nombre SHALL ser único dentro de las fuentes.

#### Scenario: Se crea una fuente blocklist
- **GIVEN** una petición `POST /api/v1/blocklist-sources` con `{name: "firehol", url: "https://example.com/blocklist.txt", mode: "enforce"}`
- **WHEN** la petición es procesada con JWT válido
- **THEN** la fuente SHALL persistirse y responder `201 Created`
- **AND** `entry_count` inicial a 0, `status` a `unknown`, `last_refresh_at` a NULL.

#### Scenario: El nombre de una fuente es único
- **GIVEN** una fuente existente llamada `firehol`
- **WHEN** se intenta crear otra con el mismo nombre
- **THEN** la API SHALL responder 409 y la nueva fuente NO SHALL persistirse.

#### Scenario: Se lista fuentes con estado
- **GIVEN** N fuentes configuradas (algunas healthy, algunas failed)
- **WHEN** se llama `GET /api/v1/blocklist-sources`
- **THEN** la respuesta SHALL incluir `id`, `name`, `url`, `mode`, `enabled`, `entry_count`, `status`, `last_refresh_at`, `last_error` por cada fuente.

### Requirement: Las entradas de blocklist se persisten y son reutilizables

Las entradas SHALL persistirse en `blocklist_entries` (una red por fila, `source_id` FK, `network` CANONIGADO). Cada entrada SHALL ser una red CIDR en notación validada; una entrada que no parsee SHALL rechazarse en la escritura bulk. El nombre de la red CANONIGADA (ej. `10.0.0.0/8`) SHALL usarse como referencia, no la cadena original.

#### Scenario: Se cargan entradas CIDR de un feed
- **GIVEN** una fuente con `network: "10.0.0.0/8"` y `network: "192.168.1.100"` (se canoniza a `/32`)
- **WHEN** se refresca la fuente
- **THEN** ambas entradas SHALL persistirse con notación canonizada (`10.0.0.0/8`, `192.168.1.100/32`)
- **AND** `entry_count` se actualiza al nuevo total.

#### Scenario: Entrada inválida se descarta y resto se carga
- **GIVEN** feed con líneas: `10.0.0.0/8`, `línea inválida`, `192.168.1.0/24`
- **WHEN** se parsea y carga
- **THEN** las líneas válidas se cargan, la inválida se descarta con warning (no aborta todo el feed)
- **AND** `entry_count` es 2 (no 3).

### Requirement: El matcheo en memoria usa la instantánea cargada

El `BlocklistStore` SHALL mantener una instantánea en memoria `source_id -> { mode, networks: Vec<IpNetwork> }` compilada. El matcheo SHALL consultar esta instantánea (sin I/O por request). El algoritmo es lineal: para cada red compilada, comprobar si `client_ip >= network.network() && client_ip <= network.broadcast()` (o usar `IpNetwork::contains`). Si múltiples fuentes matchean, gana la de mayor prioridad (definida por orden de fuentes habilitadas o peso).

#### Scenario: IP bloqueada en modo enforce
- **GIVEN** fuente `firehol` habilitada, mode `enforce`, redes compiladas `{1.2.3.0/24}`
- **WHEN** llega request WAF con IP `1.2.3.45` y no hay regla allow previa
- **THEN** la condición SHALL casar
- **AND** responder `403 Forbidden`
- **AND** incrementar `blocklist_hits_enforce` en stats
- **AND** audit log `denied` con `source="firehol"`, `source_id=<id>`, `ip=1.2.3.45`

#### Scenario: IP bloqueada en modo log_only
- **GIVEN** fuente `spamhaus` habilitada, mode `log_only`, redes compiladas `{1.2.3.45/32}`
- **WHEN** llega request WAF con IP `1.2.3.45` y no hay regla allow previa
- **THEN** responder `200 OK` (no bloquea)
- **AND** audit log evento `blocklist_log_only` con `source="spamhaus"`, `ip=1.2.3.45`
- **AND** incrementar `blocklist_hits_log_only` en stats

#### Scenario: Allowlist tiene prioridad sobre feed
- **GIVEN** regla WAF allow con `@ipMatchF` sobre lista `infra` que permite IP `1.2.3.45` Y fuente blocklist enforce contiene `1.2.3.45`
- **WHEN** llega request con IP `1.2.3.45`
- **THEN** responder `200` por allow rule, NO se aplica deny del feed
- **AND** no incrementar bloqueo del feed

#### Scenario: Refresh automático actualiza instantánea
- **GIVEN** fuente con redes `{1.2.3.0/24}` versión 1
- **WHEN** pasa el `refresh_interval_secs` y se ejecuta refresh exitoso → redes `{1.2.3.0/24, 1.2.3.0/16}` versión 2
- **WHEN** nuevo request WAF con IP `1.2.3.50`
- **THEN** la instantánea refleja versión 2 → IP coincide → aplicar modo de fuente versión 2
- **AND** la instantánea anterior versión 1 ya no está activa (swap atómico)

#### Scenario: Fallo de refresh deja última buena
- **GIVEN** fuente previamente sincronizada con entries `{10.0.0.0/8}`
- **WHEN** el refresh falla (timeout/500/error parse)
- **THEN** `status=failed`, `last_error` se guarda, `last_success_at` se conserva la marca anterior
- **AND** la instantánea en memoria todavía tiene `{10.0.0.0/8}` (última buena) → WAF continúa operando

#### Scenario: Múltiples fuentes, IP en una sola
- **GIVEN** fuente A (enforce, red `10.0.0.0/8`) y fuente B (log_only, red `192.0.2.0/24`)
- **WHEN** IP `192.0.2.5` y no hay allow rule
- **THEN** fuente A no mata (IP no en su red), fuente B mata → responder `200` con audit log `blocklist_log_only` de fuente B

#### Scenario: IP matchea enforce y log_only simultáneamente
- **GIVEN** fuente A (enforce, red `10.0.0.0/8`) y fuente B (log_only, red `192.0.2.0/24`) Y fuente C (log_only, red `10.0.0.0/8`)
- **WHEN** IP `10.0.0.1` y no hay allow rule
- **THEN** fuente A (enforce) mata Y fuente C (log_only) también mata → **gana fuente A (enforce)** → responder `403 Forbidden` con audit log `denied` de fuente A (la denegación se aplica aún si una log_only también matchee)

### Requirement: El pipeline WAF integra blocklist después del matcheo de reglas

En `shuul.rs`, **después** del bloque de match de reglas WAF (donde `allow=true` ya hace short-circuit a 200), si no hubo allow: el pipeline SHALL consultar `blocklist_store.is_blocked(client_ip)`. La decisión SHALL aplicarse según mode de fuente(s) habilitadas.

#### Scenario: Integración WAF después de reglas
- **GIVEN** pipeline WAF completo: extract request → match rules (allow wins → 200, enforce/other → proceed) → post-match blocklist check
- **WHEN** reglas WAF no hicieron match allow, y blocklist tiene IP con mode enforce
- **THEN** el flujo continúa a bloqueo 403 vía blocklist (no se evalúan más reglas WAF)
- **AND** el path jail/ban posterior continúa sin modificar.

### Requirement: Los API endpoints están protegidos por JWT

Todos los endpoints `/api/v1/blocklist-sources*` SHALL exigir JWT Bearer token. Sin token → 401.

#### Scenario: Endpoint bloqueado sin auth
- **GIVEN** llamada `POST /api/v1/blocklist-sources` sin token
- **WHEN** el servidor procesa
- **THEN** responder 401 Unauthorized.

### Requirement: Métricas de blocklist en dashboard

El `StatsCollector` SHALL incluir contadores de blocklist: `blocklist_hits_enforce_total`, `blocklist_hits_log_only_total`, y por source: `blocklist_hits_enforce_<id>`, `blocklist_hits_log_only_<id>`. Exponer en endpoint `GET /api/v1/stats/blocklist` para dashboard UI.

#### Scenario: Dashboard muestra métricas
- **GIVEN** hits acumulados de blocklist (enforce + log_only) y top sources
- **WHEN** `GET /api/v1/stats/blocklist`
- **THEN** el payload SHALL incluir `hits_enforce_total`, `hits_log_only_total`, `top_sources` (array id/name/count).

## Non-goals (v1)

- Conector CAPI autenticado propietario (requiere API key/scheme especial) — queda como fuente `plain_cidr`/URL genérica; ampliar en follow-up.
- Optimización trie/radix (solo si tamaño lo exige; v1 usa escaneo lineal sobre `IpNetwork` en memoria).
- Auto-aplicar feeds como reglas WAF separadas (quedan como denegación por feed con modos).
- Versionado de esquema de feed más allá de `plain_cidr` v1.

---
*Fin del spec.*
