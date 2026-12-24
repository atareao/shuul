//! # Endpoint de reporte de status codes
//!
//! Endpoint sin autenticación JWT donde el plugin de Traefik reporta
//! los status codes reales del backend. Esto permite al rate limiter
//! actuar incluso cuando el backend responde con errores internos.
//!
//! ## Flujo
//!
//! 1. Recibe `ReportPayload` (ip, `` `status_code` ``, path, method)
//! 2. Matchea contra TODAS las reglas activas (fail2ban-style: múltiples jails)
//! 3. Para cada regla que matchee con `rate_limit_profile_id`:
//!    a. Carga el perfil de rate limiting
//!    b. Si `status_code` está en `profile.fail_codes`:
//!       - Obtiene/crea el `RateLimiter` y llama a `rl.record(ip)`
//!       - Si excede el umbral → banea la IP
//! 4. Devuelve 200 OK siempre (fire-and-forget)

use crate::audit_log;
use crate::models::{
    AppState, EmptyResponse, Error as AppError, NewRequest, PendingBan, RateLimitProfile,
    RateLimiter, ReportPayload,
};
use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use tracing::{error, trace, warn};

/// Determines if a log category should be logged based on the current mode.
fn should_log(mode: &str, category: &str) -> bool {
    match mode {
        "all" => true,
        "pass" => matches!(category, "admitted" | "cleared"),
        "audit" => matches!(category, "denied" | "banned" | "registered" | "pending"),
        _ => false,
    }
}

pub fn report_router() -> Router<Arc<AppState>> {
    Router::new().route("/", routing::post(report_handler))
}

/// Handler HTTP de reporte de status codes.
///
/// Delega toda la lógica en [`run_jail_pipeline`] y traduce el resultado
/// a una respuesta HTTP. Sigue siendo fire-and-forget: devuelve 200 OK
/// salvo error interno.
async fn report_handler(
    State(app_state): State<Arc<AppState>>,
    Json(payload): Json<ReportPayload>,
) -> impl IntoResponse {
    match run_jail_pipeline(&app_state, &payload).await {
        Ok(()) => EmptyResponse::create(StatusCode::OK, "Ok"),
        Err(e) => e.into_response(),
    }
}

/// Núcleo del pipeline Jail: rate limiting post-factum (fail2ban-style).
///
/// Es invocado tanto desde el endpoint HTTP [`report_handler`] como desde
/// el lector del socket de journald (`journald_reader`), de modo que ambos
/// caminos comparten exactamente la misma lógica.
///
/// # Seguridad de concurrencia
///
/// Todos los `MutexGuard` se liberan antes de cualquier `.await` para
/// garantizar que el future sea `Send`.
///
/// # Errors
///
/// Devuelve [`AppError::CachePoisoned`] si un mutex compartido queda
/// envenenado.
#[allow(clippy::cast_sign_loss, clippy::too_many_lines)]
pub async fn run_jail_pipeline(
    app_state: &Arc<AppState>,
    payload: &ReportPayload,
) -> Result<(), AppError> {
    let log_all_requests = app_state
        .settings
        .lock()
        .map_or_else(|_| "all".to_string(), |g| g.log_all_requests.clone());

    // ── GeoIP lookup (needed for matching and all audit logs) ──
    let ip_data = app_state.geoip.lookup(&payload.ip_address);

    // ── Tor lookup ──
    let is_tor = app_state.tor_service.is_exit_node(&payload.ip_address);

    // ── Step 1: Build NewRequest for matching ──
    let mut request = NewRequest {
        ip_address: Some(payload.ip_address.clone()),
        protocol: payload.protocol.clone(),
        fqdn: payload.fqdn.clone(),
        body: None,
        post_args: BTreeMap::new(),
        path: payload.path.clone(),
        query: payload.query.clone(),
        city_name: ip_data
            .city_name
            .as_ref()
            .filter(|s| !s.is_empty())
            .cloned(),
        country_name: ip_data
            .country_name
            .as_ref()
            .filter(|s| !s.is_empty())
            .cloned(),
        country_code: ip_data
            .country_code
            .as_ref()
            .filter(|s| !s.is_empty())
            .cloned(),
        user_agent: payload.user_agent.clone(),
        method: payload.method.clone(),
        referer: payload.referer.clone(),
        content_type: payload.content_type.clone(),
        accept_language: payload.accept_language.clone(),
        x_request_id: payload.x_request_id.clone(),
        // El payload del Jail no trae cookies ni el mapa completo de cabeceras;
        // de él se derivan los argumentos del query, el basename y la extensión
        // con `derive_path_collections`.
        cookies: BTreeMap::new(),
        headers: BTreeMap::new(),
        query_args: BTreeMap::new(),
        basename: None,
        extension: None,
        is_tor,
        rule_id: None,
        created_at: chrono::Utc::now(),
    };
    request.derive_path_collections();

    request.derive_body_collections();
    // ── Step 2: Match against ALL cached rules (fail2ban-style: múltiples jails) ──
    let matches: Vec<(i32, i32, String)> = {
        let rules = match app_state.rules.lock() {
            Ok(g) => g,
            Err(e) => {
                error!("Rules mutex poisoned: {e}");
                return Err(AppError::CachePoisoned);
            },
        };

        let mut results: Vec<(i32, i32, String)> = Vec::new();
        for cache_rule in rules.iter() {
            if !cache_rule.matches(&request) {
                continue;
            }
            // Skip waf-only rules in Jail pipeline
            if cache_rule.rule.pipeline == "waf" {
                continue;
            }
            if cache_rule.rule.mode.as_str() == "off" {
                continue;
            }
            if let Some(profile_id) = cache_rule.rule.rate_limit_profile_id {
                results.push((cache_rule.rule.id, profile_id, cache_rule.rule.name.clone()));
            }
        }
        drop(rules);
        results
    };
    // rules lock is released here

    if matches.is_empty() {
        if should_log(&log_all_requests, "cleared") {
            audit_log!("cleared",
                "pipeline": "jail",
                "rule_id": null,
                "rule_name": null,
                "ip": payload.ip_address,
                "country": ip_data.country_code,
                "path": payload.path,
                "method": payload.method,
                "fqdn": payload.fqdn,
                "query": payload.query,
                "referer": payload.referer,
                "ua": payload.user_agent,
                "status_code": payload.status_code,
            );
        }
        return Ok(());
    }

    // ── Step 3: Apply rate limiting for each matched rule (fail2ban-style) ──
    let ip: Option<IpAddr> = payload.ip_address.parse().ok();

    for (rule_id, profile_id, rule_name) in &matches {
        // Load the profile from DB (async, no locks held)
        let profile = match RateLimitProfile::read(&app_state.pool, *profile_id).await {
            Ok(p) => p,
            Err(e) => {
                warn!("Failed to load RateLimitProfile {profile_id}: {e}");
                continue;
            },
        };

        // Check if the reported status_code is in the profile's fail_codes
        let status_i32 = i32::from(payload.status_code);
        if !profile.fail_codes.contains(&status_i32) {
            if should_log(&log_all_requests, "cleared") {
                audit_log!("cleared",
                    "pipeline": "jail",
                    "rule_id": rule_id,
                    "rule_name": rule_name,
                    "ip": payload.ip_address,
                    "country": ip_data.country_code,
                    "path": payload.path,
                    "method": payload.method,
                    "fqdn": payload.fqdn,
                    "query": payload.query,
                    "referer": payload.referer,
                    "ua": payload.user_agent,
                    "status_code": status_i32,
                    "fail_codes": profile.fail_codes,
                    "profile": profile.name,
                );
            }
            continue;
        }

        trace!(
            "Status code {} is in fail_codes {:?} for profile '{}'",
            status_i32, profile.fail_codes, profile.name
        );

        // ── Record stats and audit log for this match + fail_code ──
        app_state.stats.record_blocked(
            Some(*rule_id),
            None,
            payload.method.as_deref(),
            payload.path.as_deref(),
            payload.fqdn.as_deref(),
        );
        if let Some(ip) = ip {
            // Rate limiter check (sync)
            let should_ban = {
                let mut rate_limiters = match app_state.rate_limiter.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        error!("Rate limiter mutex poisoned: {e}");
                        return Err(AppError::CachePoisoned);
                    },
                };
                let rl = rate_limiters.entry(*profile_id).or_insert_with(|| {
                    RateLimiter::new(profile.max_retry as u32, profile.find_time_seconds)
                });
                let result = rl.record(ip);
                drop(rate_limiters);
                result
            };
            // rate_limiter lock released

            if should_ban {
                if should_log(&log_all_requests, "pending") {
                    audit_log!("pending",
                        "pipeline": "jail",
                        "rule_id": rule_id,
                        "rule_name": rule_name,
                        "ip": payload.ip_address,
                        "country": ip_data.country_code,
                        "path": payload.path,
                        "method": payload.method,
                        "fqdn": payload.fqdn,
                        "query": payload.query,
                        "referer": payload.referer,
                        "ua": payload.user_agent,
                        "profile": profile.name,
                        "status_code": payload.status_code,
                    );
                }

                // Create PendingBan instead of executing ban directly
                let pending_ban = PendingBan {
                    ip,
                    rule_id: *rule_id,
                    reason: format!(
                        "Rate limit threshold exceeded: {} requests in {}s (profile: {})",
                        profile.max_retry, profile.find_time_seconds, profile.name
                    ),
                    ban_duration_seconds: if profile.bantime_increment {
                        None
                    } else {
                        Some(i64::from(profile.ban_time_seconds))
                    },
                    escalation_level: 0, // escalation handled by WAF when executing the ban
                    created_at: std::time::Instant::now(),
                };

                if let Ok(mut pending) = app_state.pending_bans.lock() {
                    pending.push(pending_ban);
                }
            } else if should_log(&log_all_requests, "registered") {
                audit_log!("registered",
                    "pipeline": "jail",
                    "rule_id": rule_id,
                    "rule_name": rule_name,
                    "ip": payload.ip_address,
                    "country": ip_data.country_code,
                    "path": payload.path,
                    "method": payload.method,
                    "fqdn": payload.fqdn,
                    "query": payload.query,
                    "referer": payload.referer,
                    "ua": payload.user_agent,
                    "profile": profile.name,
                    "status_code": payload.status_code,
                );
            }
        }
    }

    // Fire-and-forget semantics: the caller decides the HTTP response
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::models::log_collector::{LOG_COLLECTOR, TEST_LOCK};
    use crate::models::{
        AppState, BanManager, CacheRule, GeoIpService, IpListStore, ReportPayload, Rule, Settings,
        StatsCollector,
    };
    use axum::Json;
    use axum::extract::State;
    use axum::response::IntoResponse;
    use chrono::Utc;
    use maxminddb::Reader;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// Helper to load a GeoIP service from well-known paths.
    /// Returns `None` if no database file is found.
    fn load_geoip_service() -> Option<GeoIpService> {
        let paths = [
            "../geo/GeoLite2-City.mmdb",
            "/app/geo/GeoLite2-City.mmdb",
            "geo/GeoLite2-City.mmdb",
            "/tmp/test.mmdb",
        ];
        for path in &paths {
            if let Ok(reader) = Reader::open_readfile(path) {
                return Some(GeoIpService::new(reader));
            }
        }
        None
    }

    /// Helper to create the `rate_limit_profiles` table in an in-memory SQLite pool.
    async fn create_profiles_table(pool: &sqlx::SqlitePool) {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS rate_limit_profiles (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT UNIQUE NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                max_retry INTEGER NOT NULL DEFAULT 5,
                find_time_seconds INTEGER NOT NULL DEFAULT 600,
                ban_time_seconds INTEGER NOT NULL DEFAULT 3600,
                bantime_increment INTEGER NOT NULL DEFAULT 0,
                bantime_multipliers TEXT NOT NULL DEFAULT '[1,2,4,8]',
                bantime_maxtime_seconds INTEGER NOT NULL DEFAULT 604800,
                ban_count_decay_days INTEGER NOT NULL DEFAULT 30,
                fail_codes TEXT NOT NULL DEFAULT '[401,403,404]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    /// Helper to insert a rate limit profile for testing.
    #[allow(clippy::cast_possible_wrap)]
    async fn insert_profile(
        pool: &sqlx::SqlitePool,
        id: i32,
        name: &str,
        max_retry: i32,
        find_time_seconds: i32,
        ban_time_seconds: i32,
        fail_codes_json: &str,
    ) {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO rate_limit_profiles
             (id, name, description, max_retry, find_time_seconds, ban_time_seconds,
              bantime_increment, bantime_multipliers, bantime_maxtime_seconds,
              ban_count_decay_days, fail_codes, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(name)
        .bind("")
        .bind(max_retry)
        .bind(find_time_seconds)
        .bind(ban_time_seconds)
        .bind(false) // bantime_increment
        .bind("[1]") // bantime_multipliers
        .bind(604_800) // bantime_maxtime_seconds
        .bind(30) // ban_count_decay_days
        .bind(fail_codes_json)
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Build a minimal AppState with empty rules (no Jail matches).
    async fn build_empty_app_state() -> Arc<AppState> {
        let pool = SqlitePoolOptions::new()
            .connect(":memory:")
            .await
            .expect("Failed to create in-memory SQLite pool");

        let settings = Settings {
            default_rule_mode: "enforce".to_string(),
            log_retention_days: 30,
            log_all_requests: "all".to_string(),
        };

        let geoip = load_geoip_service().expect(
            "No GeoIP database found. Expected at geo/GeoLite2-City.mmdb or ../geo/GeoLite2-City.mmdb",
        );

        Arc::new(AppState {
            pool,
            secret: "test-secret".to_string(),
            geoip,
            tor_service: crate::models::TorService::new(),
            rules: Mutex::new(Vec::new()),
            stats: StatsCollector::new(),
            static_dir: "static".to_string(),
            ban_manager: Mutex::new(BanManager::new(3600, false, vec![1], 86400, 7)),
            rate_limiter: Mutex::new(HashMap::new()),
            settings: Mutex::new(settings),
            pending_bans: Mutex::new(Vec::new()),
            ip_list_store: IpListStore::empty(),
            blocklist: Default::default(),
            oidc_metadata: tokio::sync::RwLock::new(None),
            jwt_validator: tokio::sync::RwLock::new(None),
            oidc_states: tokio::sync::Mutex::new(HashMap::new()),
            oidc_client_id: None,
            oidc_redirect_url: None,
        })
    }

    /// Build an AppState with a single Jail rule and matching profile in DB.
    /// `max_retry` controls whether the first hit exceeds threshold or not.
    async fn build_jail_app_state(max_retry: i32) -> Arc<AppState> {
        let pool = SqlitePoolOptions::new()
            .connect(":memory:")
            .await
            .expect("Failed to create in-memory SQLite pool");

        // Create table and insert profile
        create_profiles_table(&pool).await;
        insert_profile(&pool, 1, "Test Jail Profile", max_retry, 60, 300, "[401]").await;

        // Create a Jail rule that matches path = /test
        let rule = Rule {
            id: 1,
            name: "Test Jail Rule".to_string(),
            description: "Test".to_string(),
            weight: 10,
            mode: "enforce".to_string(),
            pipeline: "jail".to_string(),
            transformations: String::new(),
            allow: false,
            is_tor: None,
            ip_address: None,
            protocol: None,
            fqdn: None,
            path: Some(r"/test".to_string()),
            query: None,
            city_name: None,
            country_name: None,
            country_code: None,
            user_agent: None,
            method: None,
            referer: None,
            content_type: None,
            accept_language: None,
            x_request_id: None,
            rate_limit_profile_id: Some(1),
            rate_limit_profile_name: Some("Test Jail Profile".to_string()),
            active: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let cache_rule = CacheRule::from_rule(&rule);

        let settings = Settings {
            default_rule_mode: "enforce".to_string(),
            log_retention_days: 30,
            log_all_requests: "all".to_string(),
        };

        let geoip = load_geoip_service().expect(
            "No GeoIP database found. Expected at geo/GeoLite2-City.mmdb or ../geo/GeoLite2-City.mmdb",
        );

        Arc::new(AppState {
            pool,
            secret: "test-secret".to_string(),
            geoip,
            tor_service: crate::models::TorService::new(),
            rules: Mutex::new(vec![cache_rule]),
            stats: StatsCollector::new(),
            static_dir: "static".to_string(),
            ban_manager: Mutex::new(BanManager::new(3600, false, vec![1], 86400, 7)),
            rate_limiter: Mutex::new(HashMap::new()),
            settings: Mutex::new(settings),
            pending_bans: Mutex::new(Vec::new()),
            ip_list_store: IpListStore::empty(),
            blocklist: Default::default(),
            oidc_metadata: tokio::sync::RwLock::new(None),
            jwt_validator: tokio::sync::RwLock::new(None),
            oidc_states: tokio::sync::Mutex::new(HashMap::new()),
            oidc_client_id: None,
            oidc_redirect_url: None,
        })
    }

    /// Build a default ReportPayload with a 401 status code.
    fn make_report_payload(status_code: u16) -> ReportPayload {
        ReportPayload {
            ip_address: "10.0.0.1".to_string(),
            status_code,
            path: Some("/test".to_string()),
            method: Some("GET".to_string()),
            user_agent: None,
            referer: None,
            fqdn: None,
            query: None,
            content_type: None,
            accept_language: None,
            x_request_id: None,
            protocol: None,
        }
    }

    // ── Existing should_log tests ──

    #[test]
    fn test_should_log_audit_new_event_names() {
        assert!(
            super::should_log("audit", "denied"),
            "denied should be in audit"
        );
        assert!(
            super::should_log("audit", "banned"),
            "banned should be in audit"
        );
        assert!(
            super::should_log("audit", "registered"),
            "registered should be in audit"
        );
        assert!(
            super::should_log("audit", "pending"),
            "pending should be in audit (replaces sanctioned in Jail)"
        );
        assert!(
            !super::should_log("audit", "sanctioned"),
            "sanctioned should NOT be in audit in Jail (moved to WAF)"
        );
        assert!(
            !super::should_log("audit", "block"),
            "block should NOT be in audit"
        );
        assert!(
            !super::should_log("audit", "report_block"),
            "report_block should NOT be in audit"
        );
        assert!(
            !super::should_log("audit", "report_ban"),
            "report_ban should NOT be in audit"
        );
    }

    #[test]
    fn test_should_log_pass_new_event_names() {
        assert!(
            super::should_log("pass", "admitted"),
            "admitted should be in pass"
        );
        assert!(
            super::should_log("pass", "cleared"),
            "cleared should be in pass"
        );
        assert!(
            !super::should_log("pass", "pass"),
            "pass should NOT be in pass"
        );
    }

    // ── Tests: status_code missing from audit_log! ──

    /// Test: `cleared` audit log (no matches, line 129) should include `status_code`.
    ///
    /// El log de auditoría de "cleared" debe incluir `status_code`.
    #[tokio::test]
    async fn test_cleared_log_includes_status_code() {
        let _guard = TEST_LOCK.lock().await;
        // Clear the LOG_COLLECTOR before the test
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_empty_app_state().await;
        let payload = make_report_payload(404);

        let response = super::report_handler(State(app_state), Json(payload)).await;
        let status = response.into_response().status();
        assert_eq!(status, 200, "No matches should return 200 OK");

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let cleared = entries.iter().find(|e| e.event == "cleared");
        assert!(cleared.is_some(), "Should have a 'cleared' audit log entry");

        let entry = cleared.unwrap();
        assert_eq!(
            entry.status_code,
            Some(404),
            "cleared audit log should include status_code from payload"
        );
    }

    /// Test: `pending` audit log (threshold exceeded, line 220) should include `status_code`.
    ///
    /// Configurado con max_retry=1 para que el primer golpe supere el umbral.
    /// El log de "pending" debe incluir `status_code`.
    #[tokio::test]
    async fn test_pending_log_includes_status_code() {
        let _guard = TEST_LOCK.lock().await;
        // Clear the LOG_COLLECTOR before the test
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_jail_app_state(1).await; // max_retry=1 → exceeds on first hit
        let payload = make_report_payload(401);

        let response = super::report_handler(State(app_state), Json(payload)).await;
        let status = response.into_response().status();
        assert_eq!(status, 200, "Jail pipeline should always return 200 OK");

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let pending = entries.iter().find(|e| e.event == "pending");
        assert!(
            pending.is_some(),
            "Should have a 'pending' audit log entry (threshold exceeded)"
        );

        let entry = pending.unwrap();
        assert_eq!(
            entry.status_code,
            Some(401),
            "pending audit log should include status_code from payload"
        );
    }

    /// Test: `registered` audit log (within threshold, line 257) should include `status_code`.
    ///
    /// Configurado con max_retry=5 para que el primer golpe esté dentro del umbral.
    /// El log de "registered" debe incluir `status_code`.
    #[tokio::test]
    async fn test_registered_log_includes_status_code() {
        let _guard = TEST_LOCK.lock().await;
        // Clear the LOG_COLLECTOR before the test
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_jail_app_state(5).await; // max_retry=5 → within threshold on first hit
        let payload = make_report_payload(401);

        let response = super::report_handler(State(app_state), Json(payload)).await;
        let status = response.into_response().status();
        assert_eq!(status, 200, "Jail pipeline should always return 200 OK");

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let registered = entries.iter().find(|e| e.event == "registered");
        assert!(
            registered.is_some(),
            "Should have a 'registered' audit log entry (within threshold)"
        );

        let entry = registered.unwrap();
        assert_eq!(
            entry.status_code,
            Some(401),
            "registered audit log should include status_code from payload"
        );
    }

    // ── Task 5 (journald-reader): run_jail_pipeline extraction ──

    /// Test: `run_jail_pipeline` debe ser invocable directamente (sin capa HTTP)
    /// y ejecutar toda la lógica del Jail (registro de rate limit + log de auditoría).
    #[tokio::test]
    async fn test_run_jail_pipeline_direct_records_and_logs() {
        let _guard = TEST_LOCK.lock().await;
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_jail_app_state(5).await; // max_retry=5 → within threshold
        let payload = make_report_payload(401);

        let result = super::run_jail_pipeline(&app_state, &payload).await;
        assert!(
            result.is_ok(),
            "run_jail_pipeline should succeed: {result:?}"
        );

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let registered = entries.iter().find(|e| e.event == "registered");
        assert!(
            registered.is_some(),
            "direct run_jail_pipeline call must produce a 'registered' audit log"
        );
        assert_eq!(
            registered.unwrap().status_code,
            Some(401),
            "status_code must be propagated through run_jail_pipeline"
        );
    }

    /// Test: `run_jail_pipeline` debe crear un PendingBan cuando se supera el
    /// umbral, demostrando que la ruta de baneo funciona sin HTTP.
    #[tokio::test]
    async fn test_run_jail_pipeline_direct_creates_pending_ban() {
        let app_state = build_jail_app_state(1).await; // max_retry=1 → exceeded immediately
        let payload = make_report_payload(401);

        let result = super::run_jail_pipeline(&app_state, &payload).await;
        assert!(
            result.is_ok(),
            "run_jail_pipeline should succeed: {result:?}"
        );

        let pending = app_state
            .pending_bans
            .lock()
            .map(|g| g.len())
            .unwrap_or_default();
        assert_eq!(
            pending, 1,
            "run_jail_pipeline must push a PendingBan when the threshold is exceeded"
        );
    }

    /// Test: `report_handler` debe delegar en `run_jail_pipeline`,
    /// produciendo exactamente los mismos efectos secundarios que una llamada directa.
    #[tokio::test]
    async fn test_report_handler_delegates_to_run_jail_pipeline() {
        let _guard = TEST_LOCK.lock().await;
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_jail_app_state(5).await;
        let payload = make_report_payload(401);

        let response = super::report_handler(State(Arc::clone(&app_state)), Json(payload)).await;
        assert_eq!(
            response.into_response().status(),
            200,
            "report_handler must keep returning 200 OK"
        );

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        assert!(
            entries.iter().any(|e| e.event == "registered"),
            "report_handler must produce the same audit log as run_jail_pipeline"
        );
    }

    /// Test: una llamada directa sin reglas que casen debe loguear `cleared`.
    #[tokio::test]
    async fn test_run_jail_pipeline_direct_no_match_logs_cleared() {
        let _guard = TEST_LOCK.lock().await;
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_empty_app_state().await;
        let payload = make_report_payload(404);

        let result = super::run_jail_pipeline(&app_state, &payload).await;
        assert!(
            result.is_ok(),
            "run_jail_pipeline should succeed: {result:?}"
        );

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        assert!(
            entries
                .iter()
                .any(|e| e.event == "cleared" && e.status_code == Some(404)),
            "no matching rules must log 'cleared' with status_code=404"
        );
    }

    // ── missing-header-fields: misma semántica en el pipeline Jail ──

    /// Escenario: The same semantics apply to both pipelines.
    ///
    /// Una regla Jail que filtra `user_agent` y un payload sin esa cabecera:
    /// La regla NO casa y NO se acumula ninguna observación de rate limit.
    /// (Comportamiento final esperado).
    ///
    /// Reutiliza el arnés `build_jail_app_state` sustituyendo sólo el filtro de
    /// la regla, para no montar un arnés nuevo.
    #[tokio::test]
    async fn test_jail_rule_with_absent_user_agent_does_not_accumulate() {
        let _guard = TEST_LOCK.lock().await;
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_jail_app_state(5).await;

        // Sustituye la regla del arnés por una que filtra `user_agent`, con el
        // mismo perfil de rate limit.
        {
            let mut rules = app_state.rules.lock().expect("rules lock");
            let mut rule = rules[0].rule.clone();
            rule.path = None;
            rule.user_agent = Some("curl".to_string());
            rules[0] = CacheRule::from_rule(&rule);
        }

        let payload = make_report_payload(401);
        assert!(
            payload.user_agent.is_none(),
            "el payload del arnés no trae la cabecera user_agent"
        );

        let result = super::run_jail_pipeline(&app_state, &payload).await;
        assert!(result.is_ok(), "run_jail_pipeline debe suceder: {result:?}");

        let tracked_profiles = app_state.rate_limiter.lock().map(|g| g.len()).unwrap_or(0);
        assert_eq!(
            tracked_profiles, 0,
            "sin la cabecera user_agent la regla no casa y no debe acumular observaciones"
        );

        let pending = app_state
            .pending_bans
            .lock()
            .map(|g| g.len())
            .unwrap_or_default();
        assert_eq!(pending, 0, "no debe crearse un PendingBan");
    }
}
