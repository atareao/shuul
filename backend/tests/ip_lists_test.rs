//! Tests de integración (fase RED) del change `waf-ipmatchf-ip-lists`, delta
//! `ip-lists`, tarea 1.4: API CRUD de `/api/v1/ip-lists`.
//!
//! Spec: `openspec/changes/waf-ipmatchf-ip-lists/specs/ip-lists/spec.md`
//! → «Las listas de IPs se persisten y son reutilizables» y «La API gestiona el
//! ciclo de vida de las listas».
//!
//! Cubre los escenarios:
//!
//! - el CRUD exige autenticación JWT (401 sin token);
//! - se crea una lista con entradas CIDR y cada entrada se canoniza;
//! - listado y lectura por id;
//! - edición de las entradas;
//! - borrado;
//! - una entrada que no es una red se rechaza con 400 y no persiste;
//! - el nombre de lista es único (400 al duplicar);
//! - borrar una lista referenciada por una regla `@ipMatchF` responde 409 (D-C);
//! - renombrar cascada a `rule_conditions.pattern` de las `@ipMatchF` (D-D).
//!
//! ## Estado esperado en RED
//!
//! Ni el router `ip_list_router()` ni las tablas `ip_lists`/`ip_list_entries`
//! existen todavía: la compilación falla por el import ausente. Es el modo
//! natural en que la ronda GREEN siguiente pone estos tests en verde.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::middleware as axum_middleware;
use backend::http::{ip_list_router, require_auth};
use backend::models::{
    AppState, BanManager, CacheRule, GeoIpService, IpListStore, RateLimiter, Settings,
    StatsCollector, TokenClaims, TorService,
};
use jsonwebtoken::{EncodingKey, Header};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tower::util::ServiceExt;

/// Secreto con el que se firman los JWT del harness.
const TEST_SECRET: &str = "test-secret";
/// Prefijo de la superficie protegida, igual que el router principal.
const API: &str = "/api/v1/ip-lists";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Pool `SQLite` en memoria con el esquema de producción: todas las migraciones
/// de `backend/migrations/` aplicadas, como al arrancar el servidor.
async fn create_migrated_pool() -> SqlitePool {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .expect("url sqlite válida")
        .create_if_missing(true);
    let pool: SqlitePool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("pool en memoria");

    let migrations_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let migrator = Migrator::new(migrations_path)
        .await
        .expect("cargar las migraciones");
    migrator.run(&pool).await.expect("aplicar las migraciones");

    pool
}

/// Construye el `AppState` mínimo que necesitan los handlers de listas.
///
/// La instantánea arranca vacía —el pool está recién migrado— y son los propios
/// handlers quienes la refrescan tras cada mutación (`reload_ip_lists`), así que
/// el camino de refresco se ejercita de verdad.
fn build_app_state(pool: SqlitePool) -> Arc<AppState> {
    Arc::new(AppState {
        pool,
        secret: TEST_SECRET.to_string(),
        geoip: GeoIpService::new(
            maxminddb::Reader::open_readfile("geo/GeoLite2-City.mmdb").expect("geo mmdb"),
        ),
        tor_service: TorService::new(),
        rules: Mutex::new(Vec::<CacheRule>::new()),
        stats: StatsCollector::new(),
        static_dir: ".".to_string(),
        ban_manager: Mutex::new(BanManager::new(3600, false, vec![1], 86400, 30)),
        rate_limiter: Mutex::new(HashMap::<i32, RateLimiter>::new()),
        pending_bans: Mutex::new(Vec::new()),
        settings: Mutex::new(Settings::default()),
        ip_list_store: IpListStore::empty(),
        blocklist: Default::default(),
        oidc_metadata: tokio::sync::RwLock::new(None),
        jwt_validator: tokio::sync::RwLock::new(None),
        oidc_states: tokio::sync::Mutex::new(HashMap::new()),
        oidc_client_id: None,
        oidc_redirect_url: None,
    })
}

/// Monta el router real de listas bajo `/api/v1/ip-lists` con el middleware de
/// autenticación, igual que el router principal (`src/main.rs`).
fn ip_lists_app(state: &Arc<AppState>) -> Router {
    Router::new()
        .nest(
            API,
            ip_list_router().route_layer(axum_middleware::from_fn_with_state(
                Arc::clone(state),
                require_auth,
            )),
        )
        .with_state(Arc::clone(state))
}

/// JWT HS256 válido, con la forma que emite el callback SSO.
fn admin_token() -> String {
    let now = chrono::Utc::now().timestamp() as usize;
    let claims = TokenClaims {
        sub: "admin".to_string(),
        role: "admin".to_string(),
        iat: now,
        exp: now + 3600,
    };
    jsonwebtoken::encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(TEST_SECRET.as_bytes()),
    )
    .expect("firmar el token de test")
}

/// Conduce el router de listas y devuelve `(status, cuerpo JSON)`.
async fn call(
    state: &Arc<AppState>,
    method: Method,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let payload = body.map_or_else(String::new, |value| value.to_string());
    let response = ip_lists_app(state)
        .oneshot(builder.body(Body::from(payload)).expect("petición válida"))
        .await
        .expect("respuesta del handler");

    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("leer el cuerpo");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

/// Ítems de un listado, tolerando las formas habituales del proyecto
/// (`data` como array, o `data.items`).
fn items(body: &Value) -> Vec<Value> {
    let data = &body["data"];
    if let Some(array) = data.as_array() {
        return array.clone();
    }
    if let Some(array) = data["items"].as_array() {
        return array.clone();
    }
    Vec::new()
}

/// El `id` que la API devuelve al crear una lista.
fn created_id(body: &Value) -> i64 {
    body["data"]["id"]
        .as_i64()
        .or_else(|| body["data"]["list"]["id"].as_i64())
        .unwrap_or_else(|| panic!("la creación debe devolver el id de la lista: {body}"))
}

/// Crea una lista con `name`/`entries` y devuelve su id.
async fn create_list(state: &Arc<AppState>, token: &str, name: &str, entries: &[&str]) -> i64 {
    let (status, body) = call(
        state,
        Method::POST,
        API,
        Some(json!({
            "name": name,
            "description": "lista de prueba",
            "entries": entries,
        })),
        Some(token),
    )
    .await;
    assert!(
        status.is_success(),
        "crear la lista «{name}» debe responder 2xx; fue {status}: {body}"
    );
    created_id(&body)
}

/// Siembra una regla con dos condiciones: una `@ipMatchF` sobre `list_name`
/// (posición 0) y una `@rx` con el mismo texto (posición 1, **control**: la
/// cascada del renombrado no debe tocarla). Devuelve el id de la regla.
async fn seed_rule_referencing(pool: &SqlitePool, list_name: &str) -> i64 {
    let rule_id: i64 = sqlx::query_scalar(
        "INSERT INTO rules (name, mode, pipeline, created_at, updated_at) \
         VALUES (?1, 'enforce', 'waf', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z') \
         RETURNING id",
    )
    .bind(format!("regla {list_name}"))
    .fetch_one(pool)
    .await
    .expect("crear la regla que referencia la lista");

    sqlx::query(
        "INSERT INTO rule_conditions \
         (rule_id, position, collection, transformations, operator, pattern) \
         VALUES (?1, 0, 'ip_address', '', '@ipMatchF', ?2), \
                (?1, 1, 'path',        '', '@rx',       ?2)",
    )
    .bind(rule_id)
    .bind(list_name)
    .execute(pool)
    .await
    .expect("sembrar las condiciones de la regla");

    rule_id
}

/// Nombres de las entradas persistidas de una lista, ordenados.
async fn stored_entries(pool: &SqlitePool, name: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT e.network FROM ip_list_entries e \
         JOIN ip_lists l ON l.id = e.ip_list_id \
         WHERE l.name = ?1 ORDER BY e.network",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .expect("leer las entradas persistidas")
}

/// Patrones de las condiciones con `operator` dado, ordenados por posición.
async fn patterns_for(pool: &SqlitePool, rule_id: i64, operator: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT pattern FROM rule_conditions \
         WHERE rule_id = ?1 AND operator = ?2 ORDER BY position",
    )
    .bind(rule_id)
    .bind(operator)
    .fetch_all(pool)
    .await
    .expect("leer los patrones de las condiciones")
}

// ---------------------------------------------------------------------------
// Autenticación
// ---------------------------------------------------------------------------

/// Escenario «El CRUD de listas exige autenticación»: sin token, 401.
#[tokio::test]
async fn ip_lists_require_authentication() {
    let state = build_app_state(create_migrated_pool().await);

    let (status, _body) = call(&state, Method::GET, API, None, None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET /api/v1/ip-lists sin token debe responder 401"
    );

    let (status, _body) = call(
        &state,
        Method::POST,
        API,
        Some(json!({ "name": "blocklist", "entries": ["10.0.0.0/8"] })),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST /api/v1/ip-lists sin token debe responder 401"
    );
}

// ---------------------------------------------------------------------------
// CRUD
// ---------------------------------------------------------------------------

/// Escenario «Se crea una lista con entradas CIDR»: persiste y canoniza
/// (`192.168.1.100` → `192.168.1.100/32`).
#[tokio::test]
async fn create_persists_list_and_canonizes_entries() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let (status, body) = call(
        &state,
        Method::POST,
        API,
        Some(json!({
            "name": "blocklist",
            "description": "redes bloqueadas",
            "entries": ["10.0.0.0/8", "192.168.1.100"],
        })),
        Some(&token),
    )
    .await;

    assert!(
        status == StatusCode::CREATED || status == StatusCode::OK,
        "crear una lista debe responder 201/200; fue {status}: {body}"
    );
    assert!(
        created_id(&body) > 0,
        "la respuesta debe traer el id: {body}"
    );

    let stored: (String,) = sqlx::query_as("SELECT name FROM ip_lists WHERE name = ?1")
        .bind("blocklist")
        .fetch_one(&pool)
        .await
        .expect("la lista debe persistirse en ip_lists");
    assert_eq!(stored.0, "blocklist");

    assert_eq!(
        stored_entries(&pool, "blocklist").await,
        vec!["10.0.0.0/8".to_string(), "192.168.1.100/32".to_string()],
        "las entradas deben persistirse canonizadas"
    );
}

/// Listado y lectura por id.
#[tokio::test]
async fn list_and_read_by_id() {
    let state = build_app_state(create_migrated_pool().await);
    let token = admin_token();

    let id = create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;

    let (status, body) = call(&state, Method::GET, API, None, Some(&token)).await;
    assert!(
        status.is_success(),
        "GET de listas debe responder 2xx: {body}"
    );
    let names: Vec<String> = items(&body)
        .iter()
        .filter_map(|item| item["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"blocklist".to_string()),
        "el listado debe incluir «blocklist»: {body}"
    );

    let (status, body) = call(
        &state,
        Method::GET,
        &format!("{API}/{id}"),
        None,
        Some(&token),
    )
    .await;
    assert!(status.is_success(), "GET por id debe responder 2xx: {body}");
    assert_eq!(
        body["data"]["name"].as_str(),
        Some("blocklist"),
        "la lectura por id debe devolver la lista: {body}"
    );
}

/// La edición reemplaza las entradas de la lista.
#[tokio::test]
async fn patch_updates_entries() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let id = create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;

    let (status, body) = call(
        &state,
        Method::PATCH,
        &format!("{API}/{id}"),
        Some(json!({ "entries": ["203.0.113.0/24", "198.51.100.7"] })),
        Some(&token),
    )
    .await;
    assert!(status.is_success(), "PATCH debe responder 2xx: {body}");

    assert_eq!(
        stored_entries(&pool, "blocklist").await,
        vec!["198.51.100.7/32".to_string(), "203.0.113.0/24".to_string()],
        "PATCH debe reemplazar las entradas persistidas"
    );
}

/// El borrado elimina la lista y sus entradas.
#[tokio::test]
async fn delete_removes_list() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let id = create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;

    let (status, body) = call(
        &state,
        Method::DELETE,
        &format!("{API}/{id}"),
        None,
        Some(&token),
    )
    .await;
    assert!(
        status.is_success() || status == StatusCode::NO_CONTENT,
        "DELETE debe responder 2xx/204: {body}"
    );

    let remaining: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ip_lists")
        .fetch_one(&pool)
        .await
        .expect("contar las listas");
    assert_eq!(remaining.0, 0, "la lista debe haberse borrado");

    let entries: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ip_list_entries")
        .fetch_one(&pool)
        .await
        .expect("contar las entradas");
    assert_eq!(
        entries.0, 0,
        "las entradas deben irse con la lista (CASCADE)"
    );
}

// ---------------------------------------------------------------------------
// Validación
// ---------------------------------------------------------------------------

/// Escenario «Una entrada que no es una red se rechaza»: 400 y nada persiste.
#[tokio::test]
async fn invalid_cidr_entry_is_rejected() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let (status, body) = call(
        &state,
        Method::POST,
        API,
        Some(json!({
            "name": "blocklist",
            "description": "",
            "entries": ["192.168.999.999"],
        })),
        Some(&token),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "una entrada que no es una red debe responder 400: {body}"
    );

    let lists: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ip_lists")
        .fetch_one(&pool)
        .await
        .expect("contar las listas");
    assert_eq!(lists.0, 0, "la lista no debe persistirse");
}

/// Escenario «El nombre de una lista es único»: la segunda alta responde 400.
#[tokio::test]
async fn duplicate_name_is_rejected() {
    let state = build_app_state(create_migrated_pool().await);
    let token = admin_token();

    create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;

    let (status, body) = call(
        &state,
        Method::POST,
        API,
        Some(json!({
            "name": "blocklist",
            "description": "duplicada",
            "entries": ["192.168.0.0/16"],
        })),
        Some(&token),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "un nombre duplicado debe responder 400: {body}"
    );
}

// ---------------------------------------------------------------------------
// Integridad referencial (D-C y D-D)
// ---------------------------------------------------------------------------

/// Escenario «Una lista referenciada no se puede borrar»: 409 y nada se borra.
#[tokio::test]
async fn deleting_referenced_list_conflicts() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let id = create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;
    seed_rule_referencing(&pool, "blocklist").await;

    let (status, body) = call(
        &state,
        Method::DELETE,
        &format!("{API}/{id}"),
        None,
        Some(&token),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "borrar una lista referenciada por `@ipMatchF` debe responder 409: {body}"
    );

    let remaining: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM ip_lists WHERE name = ?1")
        .bind("blocklist")
        .fetch_one(&pool)
        .await
        .expect("contar las listas");
    assert_eq!(remaining.0, 1, "la lista NO debe borrarse");
}

/// Escenario «Renombrar una lista actualiza las reglas que la referencian»:
/// cascada sobre `rule_conditions.pattern` de las `@ipMatchF`, y sólo de ellas.
#[tokio::test]
async fn rename_cascades_to_rule_conditions() {
    let pool = create_migrated_pool().await;
    let state = build_app_state(pool.clone());
    let token = admin_token();

    let id = create_list(&state, &token, "blocklist", &["10.0.0.0/8"]).await;
    let rule_id = seed_rule_referencing(&pool, "blocklist").await;

    let (status, body) = call(
        &state,
        Method::PATCH,
        &format!("{API}/{id}"),
        Some(json!({ "name": "tor_blocklist" })),
        Some(&token),
    )
    .await;
    assert!(status.is_success(), "renombrar debe responder 2xx: {body}");

    let renamed: (String,) = sqlx::query_as("SELECT name FROM ip_lists WHERE id = ?1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("la lista debe seguir existiendo");
    assert_eq!(renamed.0, "tor_blocklist", "ip_lists.name debe cambiar");

    assert_eq!(
        patterns_for(&pool, rule_id, "@ipMatchF").await,
        vec!["tor_blocklist".to_string()],
        "rule_conditions.pattern debe pasar al nombre nuevo"
    );

    // Control: la condición `@rx` con el mismo texto no se toca.
    assert_eq!(
        patterns_for(&pool, rule_id, "@rx").await,
        vec!["blocklist".to_string()],
        "sólo las condiciones `@ipMatchF` se reescriben"
    );
}
