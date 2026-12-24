# rule-matching — delta spec (add-body-inspection)

## ADDED Requirements

### Requirement: Colecciones de cuerpo disponibles para el matcheo

El IR de condiciones SHALL soportar las colecciones `request_body` y `args_post`:

- `request_body` (sin clave): resuelve al cuerpo raw de la petición (`NewRequest.body`).
- `args_post` (con clave): resuelve al valor del argumento POST nombrado (`NewRequest.post_args[key]`).

Ambas colecciones SHALL poder usarse con operadores `@rx` y `@pm` (y con los operadores de cadena ya soportados por el motor, cuando apliquen).

Cuando el valor de la colección esté ausente (`None`/clave inexistente), la condición SHALL NO matchear (mismo comportamiento fail-safe que el resto de colecciones).

#### Scenario: SQLi en body detectado con @rx (log_only)
- **GIVEN** una regla activa (mode `log_only`, pipeline `waf`) con condición `request_body @rx (?i)(union\s+select|or\s+1=1)`
- **AND** una petición cuyo body es `username=admin&password=' OR 1=1--`
- **WHEN** se evalúa el WAF
- **THEN** la regla SHALL matchear
- **AND** el evento SHALL quedar visible en logs/audit con la regla que disparó

#### Scenario: XSS en args_post detectado con @pm
- **GIVEN** una regla activa (mode `enforce`) con condición `args_post` key=`q` operator `@pm` pattern `<script`
- **AND** una petición con `post_args["q"] = "<script>alert(1)</script>"`
- **WHEN** se evalúa la regla
- **THEN** la regla SHALL matchear
- **AND** la respuesta SHALL ser 403 (enforce)

#### Scenario: Body ausente no matchea
- **GIVEN** una regla con condición sobre `request_body`
- **AND** una petición sin body (`body = None`)
- **WHEN** se evalúa la regla
- **THEN** la condición SHALL NO matchear

#### Scenario: Clave args_post inexistente no matchea
- **GIVEN** una regla con condición `args_post` key=`password`
- **AND** una petición cuyo `post_args` no contiene `password`
- **WHEN** se evalúa la regla
- **THEN** la condición SHALL NO matchear

#### Scenario: Límite de tamaño respeta memoria
- **GIVEN** `max_body_bytes = 1024`
- **AND** un body de 1MB con patrón malicioso después del byte 1024
- **WHEN** se evalúa la regla
- **THEN** solo los primeros 1024 bytes SHALL ser considerados para el matcheo

## MODIFIED Requirements

### Requirement: El catálogo de colecciones del editor incluye body

El frontend SHALL ofrecer `request_body` y `args_post` en el selector de colecciones del editor de reglas. `args_post` SHALL exigir clave; `request_body` SHALL NO exigir clave.

#### Scenario: Selección de args_post muestra campo Key
- **WHEN** el usuario selecciona la colección `args_post` en el editor de condiciones
- **THEN** el campo "Key" SHALL mostrarse y ser obligatorio

#### Scenario: Selección de request_body no muestra campo Key
- **WHEN** el usuario selecciona la colección `request_body`
- **THEN** el campo "Key" SHALL NO mostrarse
