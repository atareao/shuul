# Proposal: add-body-inspection

## Why

Shuul carece de inspección profunda del cuerpo de petición (`body`) y reglas tipo **OWASP CRS** que detecten SQLi, XSS, RCE u otros ataques en payloads POST. Hoy el `WAF` solo ve cabeceras y campos de petición simples; el cuerpo bruto queda sin evaluar. El issue #166 solicita:
- Inspección de `body` para patrones peligrosos con modo `log_only`/`enforce`.
- Soporte de `content-type` (form‑urlencoded, JSON, multipart).
- Límites de tamaño configurables.
- Allowlist/safe_paths prioridad.
- Visibilidad en logs/audit trail.
- Integración coherente con el pipeline existente.

## What Changes

### 1. Nuevas colecciones en el backend

Añadimos dos variantes al `enum Collection` (`backend/src/models/condition.rs`):

- **`RequestBody`** (unkeyed) → valor `request.body`, una cadena con el cuerpo raw. No exige clave; todo el cuerpo se compara como valor único.
- **`ArgsPost`** (keyed) → valor `request.post_args`, un `BTreeMap<String,String>` con los pares `nombre=valor` parseados del `application/x-www-form-urlencoded` o `multipart` post. **Exige clave** (el nombre del campo).

**Métodos que requieren nuevo brazo por colección:**
- `field_name` → `"request_body"`, `"args_post"`.
- `requires_key` → `RequestBody: false`, `ArgsPost: true`.
- `from_field_name` → `"request_body"` → `RequestBody`; `"args_post"` → `ArgsPost`.
- `request_value` → lee `&NewRequest::body` (unkeyed) o `&NewRequest::post_args` (keyed, lookup por nombre).
- `rule_pattern` → mapea al campo `Rule` correspondiente; nuevos operadores `@rx` (regex) y `@pm` (pattern literal) admiten matching contra body.

### 2. Extensión `NewRequest` y parsing de cuerpo

`backend/src/models/new_request.rs`:
- Añadimos `pub body: Option<String>` y `pub post_args: BTreeMap<String,String>` al struct `NewRequest`.
- En `from_request`, añadimos lógica para extraer el cuerpo de la petición (cuando esté disponible a través de ForwardAuth headers o cuerpo directo en modo directo).
- Añadimos `derive_body_collections()` llamado junto a `derive_path_collections()` para recalcular `post_args` y completar `body` desde el payload del WAF/Jail.
- Nota: ForwardAuth (Traefik) no suele enviar el cuerpo al auth endpoint, por lo que `body`/`post_args` serán `None`/`BTreeMap::new()` en el flujo WAF por defecto, pero sí disponibles cuando el payload llega por el endpoint `/report` o pruebas directas.

### 3. Soporte de operadores mínimos (v1)

Operadores nuevos o ampliados en `enum Operator` (`condition.rs`):
- **`@rx`** — regex sobre el valor de la colección. Para `RequestBody` coincide contra el string completo del body; para `ArgsPost` contra el valor de la clave keyed.
- **`@pm`** — pattern literal (subcadena). Igual que `@rx` pero sin anclas.

**Actualizaciones en `condition.rs`:**
- `Operator::name()` y `Operator::pattern()`: nuevo caso `RequestBody`/`ArgsPost` con `@rx`/`@pm`.
- `condition_matches` en `rule.rs`: nuevo `match` brazo que evalúa `@rx` y `@pm` sobre el valor extraído de `request.body` o `request.post_args[key]`.
- `resolve_operator` y `ConditionInput::compile`: registran los nuevos operadores en el catálogo frontend `CONDITION_OPERATORS`.

### 4. Extensión `ReportPayload` y pipeline Jail

`backend/src/http/report.rs` y `backend/src/models/report.rs`:
- Añadimos campo opcional `body: Option<String>` y `post_args: BTreeMap<String,String>` a `ReportPayload`.
- En `run_jail_pipeline`, al construir el `NewRequest` literal (L90), llamamos a `derive_body_collections()` después de `derive_path_collections()` para que el pipeline Jail también disponga de `post_args` cuando el Traefik report incluye body (futuro) o en tests.

### 5. Variables de configuración

Añadimos a `Settings` (`backend/src/models/settings.rs`):
- `max_body_bytes: u64` — límite máximo de bytes para el cuerpo de petición (default `1_000_000` ≈ 1 MiB). Se expone en el panel de admin y por env `SHUUL_MAX_BODY_BYTES` vía `from_env`‑style.

### 6. Frontend: Colecciones y editor de reglas

A actualizaciones en `frontend/src/models/rule.ts`:
- Añadimos `"request_body"` y `"args_post"` a `FIELD_COLLECTIONS` (estos dos son **no keyed**/no keyed respectivamente; `request_body` no requiere clave, `args_post` sí, pero ambos se muestran en el selector `Collection`).
- `CONDITION_COLLECTIONS` ahora incluye `request_body` y `args_post` (tras las 14 field collections y las 5 F2b-2a).
- `KEYED_COLLECTIONS` gana `"args_post"` (añadido al array existente).
- El `condition_editor.tsx` y `rule_dialog.tsx` ya renderizan el Input «Key» según `collectionRequiresKey`, por lo que `args_post` mostrará el campo de nombre y `request_body` quedará sin clave.
- `CONDITION_OPERATORS` gana `@rx` y `@pm` como operadores editables (además de los ya existentes).

### 7. Plantillas de reglas (presets) — mínimo v1

`backend/src/templates.rs`:
- Extendemos `RuleTemplate` con un campo opcional `conditions: Vec<ConditionTemplate>` que permite definir condiciones preconstruidas tipo “SQLi en body”, “XSS en body”, etc.
- `all_rule_templates()` devuelve 4 plantillas nuevas (2 WAF + 2 Jail) que usan `RequestBody` + `@rx` para detectar patrones SQLi y XSS habituales. Cada template define colección, operador y patrón; el usuario las puede editar al crear la regla.

### 8. Non‑goals (v1)

- Motor CRS completo tipo Coraza/OWASP CRS integrado como pipeline independiente — queda como conjunto de reglas/plantillas personalizadas.
- Transformaciones avanzadas (double‑encoding, etc.) — v1 cubre `@rx`/@`pm` simples.
- Inspección de `multipart` más allá del nombre del field y los valores simples.
- Soporte nativo de ForwardAuth body (véase la nota de arquitectura arriba); `body`/`post_args` disponibles cuando el payload llega por `/report` o API directa.
- Rate‑limit sobre body (puede añadirse después por perfil).

## Impact

### Backend (Rust)
- `backend/src/models/condition.rs`: +2 variantes `Collection`, +5 métodos new arm, +2 operadores `@rx`/`@pm`.
- `backend/src/models/new_request.rs`: +2 campos `body`, `post_args`; `derive_body_collections()`.
- `backend/src/http/report.rs`: `ReportPayload` + `body`, `post_args`.
- `backend/src/models/settings.rs`: `max_body_bytes`.
- `backend/src/templates.rs`: plantillas body‑inspection mínimas.
- `backend/src/blocklist_fetch.rs` (no toca; reutiliza `reqwest` pattern ya existente).
- Migración opcional: `collection` es free‑TEXT, no requiere schema change; solo backfill si se usan presets.

### Frontend (React/TS)
- `frontend/src/models/rule.ts`: `"request_body"` y `"args_post"` añadidos a colecciones, operadores `@rx`/`@pm`.
- `frontend/src/components/dialogs/rule_dialog.tsx` / `condition_editor.tsx`: el Input «Key» aparece/desaparece automáticamente según `collectionRequiresKey`.
- `frontend/src/pages/admin/rules_page.tsx`: nuevas filas de condición en el diálogo para body inspection.
- `frontend/src/components/admin/stats_blocklists.tsx` (o reutilizar stats existente): nuevas métricas `hits_body_enforce`, `hits_body_log_only` (opcional v1, pueden añadirse después).

### Documentación
- `docs/body-inspection.md` con decisiones, vars de entorno, cómo agregar condiciones de body, modo `log_only` vs `enforce`.

## Impact (visualmente aceptado)

Al crear la primera regla con condición `request_body` + `@rx`, el catálogo de reglas muestra nueva sección “Body inspection” en el editor; modo `log_only` por defecto recomendado en docs hasta validar patrones.

### Dependencies
- `ipnetwork` — ya dependencia (canonización CIDR); usado ya por `IpList`.
- `regex` — ya dependencia (usado en operators existentes `@rx`).
- `reqwest` — ya dependencia (cliente HTTP, no nuevo).
- `tokio` — ya dependencia (background tasks, no nuevo).
- SQLite / sqlx — ya configurado (no nuevo).
- `serde_json` — ya dependencia.

### Risks
- **Body no disponible en ForwardAuth:** la arquitectura actual (Traefik `forwardAuth`) no envía el cuerpo a shuul. `body`/`post_args` serán `None`/`BTreeMap::new()` en el flujo WAF real; estarán disponibles en `/report` y en pruebas directas. Documentar claramente: la inspección de body hoy requiere que el payload llegue por el endpoint de reporte o API directa, no por ForwardAuth.
- **Tamaño de body:** sin un límite, un cuerpo enorme puede consumir memoria. `max_body_bytes` (default 1 MiB) mitiga; el frontend y backend lo validan antes de parsear.
- **Falsos positivos en `@rx`:** los patrones regex pueden coincidir con contenido legítimo. Recomendado modo `log_only` inicial y allowlist por `safe_paths`/reglas WAF.
- **Opera (`@pm`) vs `@rx`:** `@pm` es substring (más permisivo); `@rx` es regex completa (más preciso). El editor muestra ambos; documentación aclara cuándo usar cuál.
- **Race condition derive_body_collections:** llamado junto a `derive_path_collections`; ambos son síncronos y no comparten mutable state más allá de `self`, así que seguro.

## Referencias

- Issue #166 — AppSec / CRS: inspección de cuerpo y reglas virtuales
- `openspec/specs/rule-matching/spec.md` (pipeline de matching existente)
- `openspec/specs/waf-pipeline/spec.md` (pipeline WAF)
- `openspec/specs/request-extraction/spec.md` (extracción de campos)
- `AGENTS.md` (SDD+TDD, gitflow, never pony tail)
- `openspec/operativa.md` (ciclo change→spec→tasks→archive)
- `docs/waf-and-jail-architecture.md` (arquitectura de pipelines)
