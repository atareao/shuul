# shuul — AGENTS.md

> Las directivas globales (OpenSpec SDD + TDD, Fases 0–2, tags de estado, subagentes) ya se inyectan
> desde `~/.config/opencode/AGENTS.md`: **no se repiten aquí**. Esto es lo específico de shuul.

## ⚠️ REGLA DE ORO — LEER ANTES DE ACTUAR

**ANTES de escribir o editar CUALQUIER fichero de código fuente (Rust, TypeScript, JSX, CSS…), ejecuta
`just check-spec` para confirmar que existe un change proposal aprobado.**

Si `just check-spec` falla: 1) DETENTE; 2) informa de que no hay change proposal activo; 3) pregunta si
quiere crear uno con `openspec new change <feature>`; 4) **NO escribas código** hasta aprobación
explícita. **SALTARSE ESTO ES VIOLACIÓN DEL PROTOCOLO.**

## OpenSpec: trampas conocidas

- `openspec archive` exige que los headers del delta **coincidan exactamente** con los de la spec
  destino (`### Requirement: …`). No es cosa de `--yes`: esa flag solo salta tareas incompletas.
- Si reescribes `openspec/specs/<module>/spec.md` a mano, el change queda huérfano e inarchivable:
  borra el directorio del change (`rm -rf openspec/changes/<feature>/`).
- Si implementas código sin actualizar los artifacts, el change queda *stuck*: antes de empezar,
  `openspec list` para detectar changes activos huérfanos.
- Tras cada GREEN, `cargo clippy -- -D warnings` para cazar código y variantes muertos (cambios en
  cascada).

## Stack y comandos (este repo)

- Backend Rust en `backend/`; frontend React + TS en `frontend/`. **No** hay `src/` en la raíz.
- `just check-spec` (puerta SDD) · `just lint` (`cargo clippy --all-targets --all-features`) ·
  `just fmt` (`cargo fmt -- --check`) · `just test-integration` · `just dev` (build frontend + `cargo run`).
- Frontend con **`pnpm`** (no npm).
- **SQLite, no PostgreSQL.** `DATABASE_URL` por defecto `sqlite:///app/data/shuul.db?mode=rwc`.

## Arquitectura en una pantalla

Dos pipelines sobre el **mismo** conjunto de reglas (`rules` + `rule_conditions`):

| Pipeline | Fuente | Comportamiento |
|---|---|---|
| **WAF** | `ANY /api/v1/shuul` (ForwardAuth) | Primera regla que casa gana por `weight ASC` (`break`). Un `allow=true` responde `200` sin mirar el ban; sin match, decide el ban. |
| **Jail** | `JournaldReader` (background) + `POST /api/v1/report` | **Todas** las reglas que casan cuentan (sin `break`): rate limit + ban. Fire-and-forget, siempre `200`. |

Ambos caminos del jail convergen en la **misma** función `run_jail_pipeline(app_state, payload)`
(`http/report.rs`).

**Invariantes de arquitectura (obedecer):**

- **El peso de una regla de Jail es siempre 0**: la API lo impone al crear, editar e importar
  (`models::normalized_weight`). El WAF salta las reglas jail-only; allí el peso **sí** decide.
- **Orden de adquisición de locks:** `rules → rate_limiter → ban_manager`, **nunca** invertido. Todo
  `MutexGuard` se libera **antes** de cualquier `.await`.
- **`rule_conditions` es la fuente persistida del matcheo.** La lectura reconstruye la IR; una fila
  irresoluble se **descarta** con diagnóstico (fallo seguro). No matchees desde los 14 campos en
  producción.
- **BanManager:** la unidad de duplicidad es `(ip_address, COALESCE(rule_id,0))`. **Prohibido**
  cualquier agregado global (`MIN`/`MAX(rowid)`) al deduplicar: colapsa la tabla y **un baneo no
  sobrevive al reinicio** (bug real medido). `read_paged` desempata por `rules.id ASC`.
- **Fail-open** donde el diseño lo declara (reader caído, colección ausente, `is_tor` sin resolver): no
  lo conviertas en fail-closed sin spec.
- **`tty: true` está prohibido** en el contenedor de Traefik (rompe el parseo del stream de Docker).
- **Transporte del `JournaldReader`:** **nunca** se envían las cabeceras `Upgrade` ni
  `Connection: Upgrade`: con ellas el motor contesta `101 UPGRADED` en lugar de servir el stream (sin
  ellas, `200 OK` con `application/vnd.docker.raw-stream`).
- **Sockets en Docker (obligatorio):** el contenedor ve el socket de gatewayd porque `compose.yml`
  monta el **directorio** `/run/systemd/journal:/run/systemd/journal:ro` (un bind de fichero se queda
  atado a un inodo muerto cuando systemd recrea el socket). En el modo A de Docker se monta
  `/var/run/docker.sock` y se añade el grupo del socket con `group_add` (el **gid numérico** del grupo
  `docker` del host, **nunca hardcodeado**; Podman resuelve el nombre contra la imagen y exige el gid):
  sin el grupo suplementario `connect()` falla con `EACCES`. El modo B (proxy TCP) no necesita
  `group_add`.

## Componentes y estado (referencia rápida)

| Pieza | Qué recordar |
|---|---|
| `AppState` | `pool`, `rules: Mutex<Vec<CacheRule>>`, `stats`, `ban_manager`, `rate_limiter`, `settings` y locks OIDC. Estado del router: sin `static` global salvo el `LogCollector`. |
| Background tasks | OIDC init (30 s hasta éxito) · Ban cleanup (60 s, memoria + DB) · Stats persist (1800 s) · `JournaldReader` (streaming, reintento 30 s). |
| `LogCollector` | Ring buffer `VecDeque` en memoria (`LazyLock<Mutex<…>>`), macro `audit_log!` con doble salida (stdout + buffer), **sin persistencia**. |
| `StatsCollector` | `AtomicU64` para totales; top-N y series temporales; snapshot JSON a `stats_cache` cada 30 min, cargado al arrancar. |
| Settings | `default_rule_mode`, `log_retention_days` (1–365), `log_all_requests` (`all`/`pass`/`audit`). |
| Auth | Sin auth: `/api/v1/shuul`, `/api/v1/report`, `/health`, `/util/complete`, `/auth/*`, `/templates`. El resto, JWT Bearer (OIDC). |

## Convenciones de código

- Frontend: **React class components** (no hooks para lógica de página).
- `debounce` se tipa siempre con `DebouncedFn` (incluye `.cancel()`).
- Llamadas API independientes: `Promise.all()`.
- `loadData` con query params: pásalos como `Map`, no embebidos en la URL.
- `componentDidUpdate`: early return si el cambio es irrelevante.
- `CustomTable` **no** expone `clientFilter`: pagina en servidor; los filtros viajan como query param.
- Structs y tipos en `src/models/`; tests unitarios `#[cfg(test)]` en el mismo fichero; integración en
  `tests/`. Frontend: componentes en `src/components/`, tests `Component.test.tsx` con
  `@testing-library/react`.

## Dónde está el resto (leer bajo demanda)

| Necesitas… | Lee |
|---|---|
| Transporte del `JournaldReader` (Docker API / gatewayd, sockets, precedencia, frames, tiempos) | `openspec/specs/journald-reader/spec.md`, `docs/arquitectura-backend.md`, `docs/waf-and-jail-architecture.md` |
| IR de condiciones, operadores, `evaluate()`, colecciones, modo simple/avanzado | `openspec/specs/rule-matching/`, `openspec/specs/waf-pipeline/`, `openspec/specs/tor-filter/` |
| Esquema de BD, migraciones y tablas | `openspec/specs/rules/`, `backend/migrations/` |
| Componentes internos del backend (CacheRule, BanManager, AppState, concurrencia, background tasks, `LogCollector`, `StatsCollector`, diagrama WAF/Jail) | `docs/arquitectura-backend.md` |
| Superficie de API (pública y protegida) y handlers | `README.md` (API reference), `openspec/specs/*/spec.md` |
| Páginas, componentes y convenciones frontend detalladas | `docs/frontend-convenciones.md` |
| Docker, compose, variables de entorno y transporte del Jail | `docs/docker.md`, `SELF-HOSTING.md` §2 |
| Templates y perfiles de rate limit | `USER-GUIDE.md`, `SELF-HOSTING.md` |
| Gitflow | `GIT_FLOW.md` |
| Estrategias fail-open y arquitectura WAF/Jail | `docs/fail-open-strategies.md`, `docs/waf-and-jail-architecture.md` |
| Operativa del flujo SDD/TDD (archive, cascada, artifacts) | `docs/openspec-operativa.md` |
