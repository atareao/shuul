# Proposal: waf-ipmatchf-ip-lists

**Issue:** #156 · **Estado:** propuesto, pendiente de aprobación del usuario · **Fase:** F2c-t del `WAF-ROADMAP.md` · **Predecesora:** F2c-3 (`waf-comparison-and-validation-operators`, PR #155).

## Why

`@ipMatchF` es la última pieza pendiente de F2c. En Coraza es *ipMatch from file*: el operador compara la IP de la petición contra una lista de direcciones/CIDR leída de un fichero. Shuul no tiene ficheros de reglas —la BD es la fuente de verdad—, de modo que sin una lista reutilizable gestionada por la app no hay forma de expresar el operador. `@ipMatch` cubre sólo la lista **inline**, que no se comparte entre reglas ni se mantiene en un solo sitio.

## What Changes

- Nueva entidad **lista de IPs** (`ip_lists` + `ip_list_entries`) con migración.
- API CRUD protegida `/api/v1/ip-lists` (JWT): crear, listar, leer, editar (incl. entradas), borrar y renombrar.
- Borrado de una lista **referenciada** por reglas → **409**; renombrado → **cascada** sobre `rule_conditions.pattern`.
- `IpListStore` en `AppState`: instantánea `name → Vec<IpNetwork>` cargada al arranque y refrescada en cada cambio de lista; cada cambio dispara `reload_rules()`.
- Nuevo operador `@ipMatchF`: por colección de texto; patrón = **nombre** de la lista; matchea como `@ipMatch` pero contra la instantánea. Sobre `is_tor` → rechazado.
- Validación de escritura: lista inexistente → **400**; la lectura resuelve el nombre; lista ausente → condición con conjunto vacío → no casa + `debug!` (fail-safe).
- UI: página de gestión de listas + selector de lista en `ConditionEditor` para `@ipMatchF`.
- **Con migración** (a diferencia de F2c-1/2/3).

## Capabilities

- **Modificadas:** `rule-matching` (conjunto de operadores y semántica de red), `rules` (catálogo de operadores y validación de la autoría).
- **Añadidas:** `ip-lists` (persistencia, API, store, UI).

## Impact

- **Backend:** `condition.rs`, `rule.rs`, `models/mod.rs` (AppState), `http/` (rutas nuevas), migraciones.
- **Frontend:** `rule.ts`, API client, página de listas, `ConditionEditor`.
- **API:** endpoints nuevos `/api/v1/ip-lists`; `conditions[].operator` admite `@ipMatchF`.
- **Documentación:** `docs/ip-lists.md` (nuevo), `docs/arquitectura-backend.md`, `docs/frontend-convenciones.md`, `USER-GUIDE.md`, `WAF-ROADMAP.md`.

## Out of Scope

- Ficheros de IPs en disco (descartado por decisión D1).
- Lógica booleana (`negate`, `condition_operator`) — F2d.
- `capture` y variables `TX`.

## Success Criteria

- Gates verdes (backend/frontend) + `openspec validate --strict` limpio.
- `@ipMatchF` cubre: match/no-match, valor no-IP, lista inexistente (400), lista ausente (fail-safe), `is_tor` (400), ciclo escritura-lectura y round-trip.
- CRUD de listas con 409 en borrado referenciado y cascada en rename.
- Change archivado y PR a `develop` mergeado; issue #156 cerrado.