# Tasks — add-body-inspection (SDD+TDD)

## Legend
- `[ ]` — pendiente, no comenzado
- `[x]` — completado / verde
- `[±]` — en progreso

## 1. Modelo y persistencia (Backend / Rust)

### 1.1 Nuevas colecciones en Condition
- [ ] Añadir `RequestBody` y `ArgsPost` a `Collection` en `backend/src/models/condition.rs`.
- [ ] Actualizar `Collection::field_name()` → `"request_body"` / `"args_post"`.
- [ ] Actualizar `Collection::requires_key()` → `RequestBody: false`, `ArgsPost: true`.
- [ ] Actualizar `Collection::from_field_name()` → mapear `"request_body"` y `"args_post"`.
- [ ] Actualizar `Collection::request_value()` → leer `request.body` (unkeyed) y `request.post_args` (keyed).
- [ ] Actualizar `Collection::rule_pattern()` y mapeos relacionados.
- [ ] Añadir operadores `@rx` y `@pm` en `Operator` (name/pattern) si no están ya cubiertos para estas colecciones.

### 1.2 Extensión NewRequest
- [ ] Añadir `pub body: Option<String>` y `pub post_args: BTreeMap<String, String>` a `NewRequest` (`backend/src/models/new_request.rs`).
- [ ] Implementar `derive_body_collections()` que parsee `body` a `post_args` según `Content-Type` (form-urlencoded, JSON simple key/value, multipart básico) con límite de tamaño.
- [ ] Llamar `derive_body_collections()` desde `from_request` y desde el constructor literal de `run_jail_pipeline`.

### 1.3 ReportPayload y pipeline Jail
- [ ] Añadir `body: Option<String>` a `ReportPayload` (`backend/src/models/report.rs` o donde esté definido).
- [ ] En `run_jail_pipeline` (`backend/src/http/report.rs`) propagar `body` a `NewRequest` y derivar colecciones de body.

### 1.4 Settings
- [ ] Añadir `max_body_bytes: u64` a `Settings` (`backend/src/models/settings.rs`) con default 1_000_000, load/save, y env `SHUUL_MAX_BODY_BYTES`.
- [ ] Migración de settings si aplica (o clave nueva en tabla settings).

### 1.5 Matching / evaluación
- [ ] Asegurar que `CacheRule::evaluate()` / `condition_matches()` matchea `RequestBody` y `ArgsPost` con `@rx` y `@pm`.
- [ ] Tests unitarios: body SQLi match con `@rx`, body sin match, `ArgsPost` keyed match, body ausente no casa (fail-safe), límite de tamaño respetado.

## 2. Frontend (React/TS)

### 2.1 Modelo de reglas
- [ ] Añadir `"request_body"` y `"args_post"` a `Collection` union y a `CONDITION_COLLECTIONS` en `frontend/src/models/rule.ts`.
- [ ] Añadir `"args_post"` a `KEYED_COLLECTIONS`.
- [ ] Añadir `@rx`/`@pm` al catálogo de operadores si faltan para body.

### 2.2 Editor de reglas
- [ ] Verificar que el selector de colección muestra las nuevas opciones y que el campo Key aparece solo para `args_post`.
- [ ] Tests de componente para el editor con condición body.

## 3. Templates / presets

- [ ] Añadir plantillas mínimas de inspección de body (SQLi, XSS) en `backend/src/templates.rs` (con condiciones avanzadas / campo `conditions` si se extiende `RuleTemplate`).
- [ ] Test: templates nuevas compilan y se proyectan correctamente.

## 4. API / endpoints

- [ ] Confirmar que el endpoint WAF `/api/v1/shuul` acepta body cuando se envía (extracción axum) y lo pasa a `NewRequest` (respetando `max_body_bytes`).
- [ ] Confirmar que `/api/v1/report` acepta `body` opcional en payload.
- [ ] Test de integración: POST a `/api/v1/report` con body malicioso + regla body @rx → ban/log según pipeline.

## 5. Documentación y spec

- [ ] Crear delta spec en `openspec/changes/add-body-inspection/specs/` (rule-matching / request-extraction / waf-pipeline según corresponda).
- [ ] Documentar en `docs/body-inspection.md` (limitaciones ForwardAuth, config, ejemplos).
- [ ] Actualizar `SELF-HOSTING.md` / README si corresponde.

## 6. Validación

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets --all-features -- -D warnings`
- [ ] `cargo test`
- [ ] `pnpm --dir frontend test` (o `npm`/`pnpm` según proyecto)
- [ ] Smoke manual: regla `request_body @rx (?i)(union\s+select|<script)` en modo log_only detecta payload; allowlist/safe_path tiene prioridad; límite de tamaño aplicado.

## 7. Criterios de aceptación (issue #166)

- [ ] Detección de SQLi/XSS en cuerpo (POST) con modo `log_only` verificable.
- [ ] Límite de tamaño de body configurable y sin impacto apreciable de latencia.
- [ ] Allowlist/safe_paths tienen prioridad.
- [ ] Eventos visibles en el visor de logs/dashboard.
