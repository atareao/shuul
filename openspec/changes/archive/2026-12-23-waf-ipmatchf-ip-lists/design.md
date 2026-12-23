# Design: waf-ipmatchf-ip-lists

## Contexto

`ConditionInput::compile` es pura (sin BD) y `CacheRule::evaluate(&self, request)` es autocontenido (sin `AppState`). La persistencia guarda sólo `operator.name()` y `operator.pattern()`.

## D-A — Resolución por instantánea (patrón `@pm`)

`Operator::IpMatchF { name: String, networks: Vec<IpNetwork> }`. `networks` es una instantánea resuelta en la carga de la regla; el matcheo no cambia de firma. Coherente con `Pm { patterns, matcher }`.

- **Escritura** (`ConditionInput::compile`, con acceso al store): valida que la lista exista (400 si no) y construye la variante (sólo `name`/`pattern` se persisten).
- **Lectura** (`operator_from_row`, con el store): resuelve `name → networks`. Lista ausente → **conjunto vacío**.

## D-B — Referencia por nombre

`pattern` = nombre de la lista (canónico). `name()` → `@ipMatchF`; `pattern()` → el nombre (prestado).

## D-C — Borrado referenciado → 409

`DELETE` comprueba `rule_conditions WHERE operator='@ipMatchF' AND pattern=<name>`; si hay filas → `409 Conflict`.

## D-D — Renombrado con cascada

`UPDATE` de `ip_lists.name` + `UPDATE rule_conditions SET pattern=<nuevo> WHERE operator='@ipMatchF' AND pattern=<viejo>` en una transacción, seguido de `reload_rules()`.

## D-E — Fail-safe: lista ausente → no casa + `debug!`

La condición se **conserva** con conjunto vacío; casa como `@ipMatch` con valor no-IP: no casa + `debug!`. Se evita descartar la fila (una regla sin condiciones casaría todo).

## D-F — Colección y validación

Válido para colecciones de texto; patrón = nombre no vacío; sobre `is_tor` → 400 (como `@ipMatch`). El modo simple no cambia (`project()` sigue con `@rx`/`@truthy`).

## Almacenamiento

- `ip_lists(id INTEGER PK, name TEXT UNIQUE NOT NULL, description TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, updated_at TEXT NOT NULL)`.
- `ip_list_entries(id INTEGER PK, ip_list_id INTEGER NOT NULL REFERENCES ip_lists(id) ON DELETE CASCADE, network TEXT NOT NULL)` + índice en `ip_list_id`.
- `IpListStore`: `RwLock<HashMap<String, Arc<Vec<IpNetwork>>>>` en `AppState`.

## Alternativas descartadas

- Fichero en disco (D1): I/O + path traversal.
- Registro en tiempo de match (registry en `evaluate`): cambiaría la firma del matcheo; la instantánea sigue el precedente de `@pm`.