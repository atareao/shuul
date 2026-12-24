# request-extraction — delta spec (add-body-inspection)

## ADDED Requirements

### Requirement: El cuerpo de la petición se captura de forma acotada

Cuando una petición incluye cuerpo, `NewRequest` SHALL exponerlo como `body: Option<String>` y sus argumentos parseados como `post_args: BTreeMap<String, String>`.

La captura SHALL respetar el límite `max_body_bytes` (configuración, default 1_000_000 bytes). Un cuerpo que exceda el límite SHALL ser truncado/descartado para el matcheo (no se carga completo en memoria más allá del límite) y NO SHALL provocar un error 500 en el pipeline.

Cuando el cuerpo no está disponible (p. ej. flujo ForwardAuth sin body, o petición sin body), `body` SHALL ser `None` y `post_args` SHALL estar vacío. La ausencia de body NO SHALL producir diagnóstico de error.

#### Scenario: Cuerpo form-urlencoded presente
- **GIVEN** una petición POST con `Content-Type: application/x-www-form-urlencoded` y cuerpo `user=admin&pass=' OR 1=1--`
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL contener el cuerpo raw (sujeto al límite)
- **AND** `post_args` SHALL contener `{"user": "admin", "pass": "' OR 1=1--"}` (valores crudos)

#### Scenario: Cuerpo JSON presente
- **GIVEN** una petición POST con `Content-Type: application/json` y cuerpo `{"q":"<script>alert(1)</script>"}`
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL contener el cuerpo raw
- **AND** `post_args` SHALL exponer pares clave/valor de primer nivel extraíbles como cadenas (best-effort)

#### Scenario: Cuerpo ausente (ForwardAuth sin body)
- **GIVEN** una petición que llega por ForwardAuth sin cuerpo
- **WHEN** se construye el `NewRequest`
- **THEN** `body` SHALL ser `None`
- **AND** `post_args` SHALL estar vacío
- **AND** NO SHALL emitirse error

#### Scenario: Cuerpo excede el límite
- **GIVEN** `max_body_bytes = 1024` y una petición con cuerpo de 2048 bytes
- **WHEN** se construye el `NewRequest`
- **THEN** el matcheo SHALL usar como máximo 1024 bytes del cuerpo
- **AND** el pipeline SHALL continuar (sin 500)

### Requirement: El payload de report puede transportar cuerpo

`ReportPayload` SHALL aceptar un campo opcional `body` (string). Cuando esté presente y no vacío, el pipeline Jail SHALL construir el `NewRequest` incluyendo ese cuerpo y derivando `post_args`.

#### Scenario: Report con body
- **GIVEN** un `POST /api/v1/report` con `body` conteniendo un payload sospechoso
- **WHEN** el pipeline Jail evalúa reglas
- **THEN** las reglas con colección `request_body`/`args_post` SHALL poder matchear sobre ese cuerpo

#### Scenario: Report sin body (compatibilidad)
- **GIVEN** un `POST /api/v1/report` sin campo `body`
- **WHEN** se deserializa el payload
- **THEN** SHALL deserializarse correctamente (backward compatible)
- **AND** `body` SHALL ser `None`
