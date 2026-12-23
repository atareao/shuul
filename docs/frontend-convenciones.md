# Frontend: páginas, componentes y convenciones TypeScript

> Contenido extraído **literalmente** de `AGENTS.md`. Referencia que se lee al tocar `frontend/`.

### Frontend — React Class Components

#### Páginas

| Ruta | Componente | Descripción |
|---|---|---|
| `/` | HomePage | Landing page pública |
| `/login` | LoginPage | SSO redirect |
| `/admin/` | DashboardPage | Resumen del sistema |
| `/admin/rules` | RulesPage | CRUD de reglas |
| `/admin/rate-limit-profiles` | RateLimitProfilesPage | CRUD de perfiles |
| `/admin/bans` | BansPage | Baneos activos |
| `/admin/templates` | TemplatesPage | Biblioteca de templates |
| `/admin/charts` | ChartsPage | Analíticas y gráficos |
| `/admin/logs` | LogsPage | Visor de eventos en tiempo real (buffer en memoria) |
| `/admin/ip-lists` | IpListsPage | CRUD de listas de IPs/CIDR reutilizables (para `@ipMatchF`) |
| `/admin/settings` | SettingsPage | Configuración global |
| `/admin/logout` | LogoutPage | Cerrar sesión |

#### Componentes clave

- **CustomTable** — Tabla CRUD genérica con paginación servidor, sorting, filtros, auto-refresh
- **CustomDialog** — Modal genérico que auto-genera formularios desde `FieldDefinition<T>`
- **RuleDialog** — Modal especializado con 5 tabs (General, Network, Location, Request, Conditions). La pestaña **Conditions** es el editor de la autoría avanzada de reglas: un conmutador `Segmented` simple/avanzado; la lista ordenada de condiciones (colección, clave condicional, transformaciones por chips canónicos, patrón y un **selector de operador por fila** con los **diecisiete** editables —`@rx` por defecto, más `@contains`, `@streq`, `@beginsWith`, `@endsWith`, `@within`, `@pm`, `@ipMatch`, `@unconditionalMatch`, los cinco comparadores `@gt`/`@ge`/`@lt`/`@le`/`@eq`, `@validateByteRange` y los validadores de codificación `@validateUrlEncoding`/`@validateUtf8Encoding`—); la siembra al pasar a avanzado y la confirmación (`Popconfirm` controlado) al volver a simple. `@unconditionalMatch`, `@validateUrlEncoding` y `@validateUtf8Encoding` **ocultan** el campo de patrón y envían patrón vacío; la fila `is_tor` conserva `@truthy` **sin** selector, con patrón, clave y transformaciones ocultos. El patrón se escribe en el mismo campo —la lista separada por comas para `@within`, el **entero** para los cinco comparadores, la lista de bytes y rangos `min-max` para `@validateByteRange`— y el diálogo **no permite guardar** con el patrón vacío salvo en `@unconditionalMatch`, `@validateUrlEncoding` y `@validateUtf8Encoding`, valida en cliente el **entero estricto** de los comparadores y los **rangos `0-255`** de `@validateByteRange`, señalando la fila pendiente. La inferencia de modo simple/avanzado **no cambia**. Al editar infiere el modo comparando las condiciones recibidas con la proyección de los 14 campos.
- **ConditionEditor** — el editor de condiciones de `RuleDialog`, extraído a `condition_editor.tsx` (presentacional) con su modelo puro en `condition_editor_model.ts`; los 18 tokens canónicos de transformación viven en `rule_transformations.ts`.
- **RateLimitProfileDialog** — Modal especializado con 2 tabs (General, Penalty)
- **AuthContext** — Contexto de autenticación JWT (token, login, logout, auto-logout timer)
- **ModeContext** — Contexto de tema (dark/light, persistido en localStorage)

#### Convenciones TypeScript

Ver sección completa en AGENTS.md más abajo.

### TypeScript

#### `debounce` siempre debe tiparse con `.cancel()`

```typescript
import type { DebouncedFn } from '@/common/utils';

// ✅ BIEN
private debouncedSetFilter: DebouncedFn<(key: string, value: string) => void>;

// ❌ MAL (TypeScript error TS2339: Property 'cancel' does not exist)
private debouncedSetFilter: (key: string, value: string) => void;
```

#### `loadData` con query params: usar `Map`, no embeker en URL

```typescript
// ❌ MAL: query params en el endpoint
loadData(`requests/evolution?unit=${unit}&last=${last}`)

// ✅ BIEN: query params como Map
loadData("requests/evolution", new Map([["unit", unit], ["last", last.toString()]]))
```

### Llamadas API secuenciales: usar `Promise.all()`

```typescript
// ❌ MAL: ~1.5s de carga
const a = await loadData(...);
const b = await loadData(...);
const c = await loadData(...);

// ✅ BIEN: ~300ms (lo que dure la más lenta)
const [a, b, c] = await Promise.all([
    loadData(...),
    loadData(...),
    loadData(...),
]);
```

#### `componentDidUpdate`: early return para cambios irrelevantes

```typescript
componentDidUpdate = async (prevProps, prevState) => {
    if (prevState.loading !== this.state.loading || prevState.items !== this.state.items) {
        return;
    }
    // ... resto de la lógica
}
```

#### `extraHeaderContent` en CustomTable

```typescript
<CustomTable<Item>
    ...
    extraHeaderContent={<Select ... />}
/>
```

`CustomTable` **no** expone un `clientFilter`: la tabla pagina en servidor y no aplica
ningún filtrado local. Cualquier filtro de una vista viaja al servidor como parámetro
de consulta (o se resuelve en la página, como en el Log Viewer, que pagina en cliente
sobre su propio conjunto ya filtrado).

#### `type: 'tag'` en FieldDefinition

```typescript
{
    key: 'type',
    label: 'Type',
    type: 'tag',
    options: [
        { value: 'waf', label: 'WAF', color: 'blue' },
        { value: 'jail', label: 'Jail', color: 'green' },
        { value: 'both', label: 'WAF+Jail', color: 'purple' },
    ],
}
```

#### `getRuleType()` helper

```typescript
import { getRuleType } from "@/models/rule";
const ruleType = getRuleType(rule); // "waf" | "jail" | "both"
```

Lógica: si tiene `rate_limit_profile_id` → jail. Si tiene algún filtro → waf. Si ambos → both.
