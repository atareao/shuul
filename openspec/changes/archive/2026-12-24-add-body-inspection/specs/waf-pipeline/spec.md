# waf-pipeline — delta spec (add-body-inspection)

## ADDED Requirements

### Requirement: Etapa post-match de bloqueo por body (WAF)

Después de que el pipeline WAF haya procesado todas las reglas (o la primera regla allow short-circuit haya ganado), SI ninguna regla WAF hizo match allow, SE AÑADE una nueva etapa de decisión usando el `BlocklistStore`/`body` check:

1. Se evalúa si la IP cumple alguna condición de body (`request_body @rx` / `args_post @rx`/`@pm`) según las reglas activas.
2. Si una regla body matcheó y su `mode` es `enforce`, la petición recibe `403 Forbidden`, se incrementa el contador `blocklist_hits_body_enforce` y se registra audit log `denied` con pipeline `body_inspection`, source=<source_name>.
3. Si la regla body matcheó y su `mode` es `log_only`, la petición recibe `200 OK`, se incrementa `blocklist_hits_body_log_only` y se registra audit log `blocklist_log_only` con source=<source_name>.
4. Si no hay regla body matcheando, el pipeline continúa normalmente (ban check, etc.).

**Restricción clave (arquitectura ForwardAuth):** En el flujo WAF real (`POST /api/v1/shuul` con ForwardAuth), el cuerpo de la petición **no suele estar disponible** porque Traefik `forwardAuth` solo reenvía cabeceras. Por ello, esta etapa es efectiva hoy **únicamente** cuando el payload llega por el endpoint `/report` (`POST /api/v1/report` con body) o cuando se prueba contra el handler directo (`cargo test` o llamada HTTP con body). Se documenta esto en `docs/body-inspection.md`.

#### Scenario: Body SQLi detectado enforce (body disponible vía /report)
- **GIVEN** una regla con `mode: enforce`, condición `request_body @rx (?i)(union\s+select)`
- **AND** una petición con body `1'; DROP table users;--` y IP bloqueable
- **WHEN** la petición llega por `/api/v1/report` con body
- **THEN** respuesta `403 Forbidden`, audit log `denied`, contador `blocklist_hits_body_enforce +1`.

#### Scenario: Body detectado log_only
- **GIVEN** misma regla pero `mode: log_only`
- **WHEN** la petición llega por `/api/v1/report` con body
- **THEN** respuesta `200 OK`, audit log `blocklist_log_only`, contador `blocklist_hits_body_log_only +1`.

#### Scenario: ForwardAuth sin body (default WAF)
- **GIVEN** petición vía ForwardAuth sin cuerpo
- **WHEN** se evalúa el WAF
- **THEN** `body` es `None`, las reglas body SKIP (no matchean); pipeline continúa sin body inspection (modo degrade).

### Requirement: Allowlist prioridad sobre body inspection (orden pipeline)

El orden del pipeline WAF ya garantiza que las reglas allow ganan antes. El body inspection check SOLO se ejecuta SI ninguna regla WAF hizo allow short-circuit. Esto significa:

- Si existe una regla allow con `@ipMatchF` sobre una allowlist que cubre la IP/body, la denegación por body nunca se evalúa (bypass total).
- Si no hay allow rule matcheando, THEN se evalúa el body check como etapa posterior.

#### Scenario: Allowlist gana sobre body enforce
- **GIVEN** regla allow WAF con `@ipMatchF` lista `infra` que permite IP/IP-range y una regla body enforce sobre mismo IP
- **AND** petición con body que coincide con la regla body
- **WHEN** la petición llega
- **THEN** respuesta `200 OK` (allow wins por orden pipeline), NO se aplica deny del body.

#### Scenario: No allow rule, body enforce activa
- **GIVEN** sin regla allow previa, regla body enforce activa
- **AND** body coincide
- **WHEN** la petición llega
- **THEN** respuesta `403 Forbidden` (body enforce aplica).

## MODIFIED Requirements

### Requirement: Pipeline WAF prioridad y modo

El pipeline WAF continúa con su comportamiento first-match-wins por weight ASC, con tres modos (`off`, `log_only`, `enforce`). El nuevo body check se integra **después** del bloque de reglas (fuera del loop) y comparte la misma noción de modo, pero su `mode` es independiente (puede definirse por regla body o por configuración global defaults).

- `mode = enforce` en regla body → 403.
- `mode = log_only` en regla body → 200 + audit.
- Si una regla WAF hizo allow antes, el body check no se ejecuta (corto circuito allow).

#### Scenario: Body check fuera del loop de reglas
- **GIVEN** el loop de reglas WAF itera por weight ASC, ninguna regla made allow
- **WHEN** se termina el loop sin allow
- **THEN** se ejecuta la etapa post-match de body inspection (nueva etapa independiente).
