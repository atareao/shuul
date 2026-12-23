# Listas de IPs gestionadas por la app (ip-lists)

> Feature: **waf-ipmatchf-ip-lists** (F2c-t) · Change: `openspec/changes/waf-ipmatchf-ip-lists/`
> Referencia normativa: `openspec/specs/rule-matching/spec.md`, `openspec/specs/rules/spec.md`

---

## Qué es

Una **lista de IPs** es una entidad persistida en la BD (tablas `ip_lists` + `ip_list_entries`) que agrupa direcciones y rangos CIDR reutilizables. Permite que múltiples reglas WAF compartan una misma lista sin duplicar patrones en cada regla.

La lista se referencia **por nombre** desde el operador `@ipMatchF` (IP Match From list), análogo a `@ipMatchF` de Coraza pero sin ficheros en disco: el «fichero» es la entidad de la app.

---

## Esquema de BD

```sql
CREATE TABLE ip_lists (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    name            TEXT    NOT NULL UNIQUE,
    description     TEXT    NOT NULL DEFAULT '',
    created_at      TEXT    NOT NULL,
    updated_at      TEXT    NOT NULL
);

CREATE TABLE ip_list_entries (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    ip_list_id  INTEGER NOT NULL REFERENCES ip_lists(id) ON DELETE CASCADE,
    network     TEXT    NOT NULL
);
CREATE INDEX idx_ip_list_entries_list_id ON ip_list_entries(ip_list_id);
```

---

## API CRUD — `/api/v1/ip-lists`

Todos los endpoints requieren **JWT Bearer** (OIDC).

| Método | Ruta | Descripción |
|---|---|---|
| GET | `/api/v1/ip-lists` | Listar todas (paginado: `?page=1&per_page=20`) |
| GET | `/api/v1/ip-lists/:id` | Leer una lista con sus entradas |
| POST | `/api/v1/ip-lists` | Crear lista (body: `name, description, entries: string[]`) |
| PUT | `/api/v1/ip-lists/:id` | Editar nombre/descripción/entradas |
| DELETE | `/api/v1/ip-lists/:id` | Borrar lista (409 si referenciada) |
| PATCH | `/api/v1/ip-lists/:id/rename` | Renombrar con cascada en `rule_conditions.pattern` |

### Validaciones

- `name`: único, no vacío, máx 255 chars.
- `entries`: cada entrada debe parsearse como `IpNetwork` (IP o CIDR). Entrada inválida → **400**.
- **Borrado referenciado**: si existe `rule_conditions WHERE operator='@ipMatchF' AND pattern=<name>` → **409 Conflict**.
- **Renombrado**: transacción atómica `UPDATE ip_lists SET name=?` + `UPDATE rule_conditions SET pattern=? WHERE operator='@ipMatchF' AND pattern=?` + `reload_rules()`.

---

## IpListStore (en AppState)

```rust
pub struct AppState {
    // ...
    pub ip_list_store: IpListStore,  // RwLock<HashMap<String, Arc<Vec<IpNetwork>>>>
}
```

- Carga al arranque: `IpListStore::load(&pool)`.
- Refresco automático en cada mutación de lista (create/update/delete/rename) → dispara `reload_rules()`.
- La instantánea `name → Vec<IpNetwork>` se resuelve **en la carga de la regla** (patrón `@pm`).

---

## Operador @ipMatchF

### Sintaxis en condición avanzada

```json
{
  "collection": "ip_address",
  "operator": "@ipMatchF",
  "pattern": "nombre-de-la-lista"
}
```

### Semántica

- **Colección válida**: solo colecciones de texto (ej. `ip_address`, `fqdn`, `path`, `query`, `user_agent`, etc.).
- **Patrón** = **nombre** de la lista (columna `pattern` de `rule_conditions`).
- **Match**: el valor transformado se resuelve como IP; casa si cae en **alguna** red de la instantánea.
- **Valor no-IP**: no casa + `debug!` (fail-safe, igual que `@ipMatch`).
- **Lista inexistente al escribir** → **400** (validación en `ConditionInput::compile`).
- **Lista ausente al leer** (borrada tras crear la regla) → condición con **conjunto vacío** → no casa + `debug!` (fail-safe de lectura, D-E). **No se descarta la fila**.
- **Sobre `is_tor`** → **400** (rechazado en escritura y lectura, igual que `@ipMatch`).

### Ejemplo

```json
{
  "name": "Block office VPNs",
  "pipeline": "waf",
  "mode": "enforce",
  "allow": false,
  "conditions": [
    { "collection": "ip_address", "operator": "@ipMatchF", "pattern": "office-vpns" }
  ]
}
```

Donde la lista `office-vpns` contiene:
```
10.0.0.0/8
172.16.0.0/12
192.168.0.0/16
```

---

## UI — Página de Listas de IPs

Ruta: `/admin/ip-lists` (añadida al sidebar).

### Componentes

- **IpListsPage** — `CustomTable` con columnas: Name, Description, Entries count, Created, Actions.
- **IpListDialog** — `CustomDialog` con tabs: General (name, description), Entries (lista editable de CIDR/IP, uno por línea).
- **ConditionEditor** — selector de lista en el dropdown de operador cuando se elige `@ipMatchF`.

### Flujo

1. Usuario crea lista → `POST /api/v1/ip-lists` → store refresca → reglas recargadas.
2. Usuario edita regla → pestaña Conditions → elige `@ipMatchF` → selector muestra listas disponibles → guarda.
3. Usuario borra lista → si referenciada → **409** con mensaje; si no → borrado + refresh.

---

## Migración

`backend/migrations/20261222000000_create_ip_lists.up.sql` crea las dos tablas, el índice y el **trigger**:

```sql
CREATE TRIGGER ip_lists_referenced_by_ipmatchf
BEFORE DELETE ON ip_lists
FOR EACH ROW
WHEN EXISTS (
    SELECT 1 FROM rule_conditions
    WHERE operator = '@ipMatchF' AND pattern = OLD.name
)
BEGIN
    SELECT RAISE(ABORT, 'ip_list_referenced_by_ipmatchf');
END;
```

El trigger garantiza integridad referencial a nivel BD (complemento al 409 de la API).

---

## Seguridad y límites

- **Validación CIDR estricta**: `ipnetwork` crate; máscara completa implícita en direcciones desnudas (`192.168.1.100` → `192.168.1.100/32`).
- **Sin límite de entradas por lista** (práctico: miles, no millones; SQLite lo aguanta).
- **Sin límite de listas** (práctico: cientos).
- **Fail-open**: lista ausente en lectura → conjunto vacío (no rompe la regla).
- **Auditoría**: cada match `@ipMatchF` anota en evidencia `matched_value` (la IP) y `matched_list` (nombre de la lista).

---

## Testing

- Unitarios: `backend/src/models/ip_list.rs` → `IpListStore::load`/`refresh`, CRUD, validación CIDR, cascada rename, 409 en borrado.
- Integración: `backend/tests/rule_conditions_test.rs` → `test_http_create_rejects_ipmatchf_on_is_tor`, backfill migración, round-trip escritura-lectura.
- Frontend: `IpListsPage.test.tsx`, `IpListDialog.test.tsx`, `ConditionEditor` con `@ipMatchF`.

---

## Referencias

- Spec delta: `openspec/changes/waf-ipmatchf-ip-lists/specs/rule-matching/spec.md`
- Spec delta: `openspec/changes/waf-ipmatchf-ip-lists/specs/rules/spec.md`
- Design: `openspec/changes/waf-ipmatchf-ip-lists/design.md`
- Proposal: `openspec/changes/waf-ipmatchf-ip-lists/proposal.md`
- Tasks: `openspec/changes/waf-ipmatchf-ip-lists/tasks.md`

---

## Related

- [[WAF-ROADMAP.md#F2c-t — @ipMatchF con listas de IPs gestionadas por la app]]
- [[docs/arquitectura-backend.md#IpListStore y @ipMatchF]]
- [[USER-GUIDE.md#IP Lists]]
- [[docs/frontend-convenciones.md#Página de Listas de IPs]]
