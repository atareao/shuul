//! # Endpoint principal de captura y filtrado (WAF)
//!
//! Pipeline:
//! 1. Extraer `NewRequest` de los encabezados HTTP
//! 2. Cargar settings desde AppState.settings (para `log_all_requests`)
//! 3. WAF rules (first match wins, weight ASC)
//!    - `allow=true` → 200 OK
//!    - `allow=false` → 403 FORBIDDEN
//!    - `mode=log_only` → 200 OK
//!    - `mode=off` → skip
//! 4. Si ninguna regla matcheó → check blocklist comunitario
//!    - fuente `enforce` → 403 FORBIDDEN (audit `denied`, contador `enforce`)
//!    - fuente `log_only` → se audita y se sigue (contador `log_only`)
//! 5. Si tampoco → check Ban
//!    - Baneado → 403 FORBIDDEN
//!    - No baneado → 200 OK
//! 6. Stats + audit log
//!
//! # Seguridad de concurrencia
//!
//! Todos los `MutexGuard` se liberan antes de cualquier `.await` para
//! garantizar que el future sea `Send` (requerido por axum/tokio).

use crate::audit_log;
use crate::models::blocklist_source::MODE_ENFORCE;
use crate::models::{AppState, BanManager, EmptyResponse};
use axum::{Router, extract::State, http::StatusCode, response::IntoResponse, routing};
use std::sync::Arc;
use tracing::{error, trace, warn};

/// Determines if a log category should be logged based on the current mode.
fn should_log(mode: &str, category: &str) -> bool {
    match mode {
        "all" => true,
        "pass" => matches!(category, "admitted" | "cleared" | "unmatched"),
        "audit" => matches!(
            category,
            "denied" | "banned" | "registered" | "sanctioned" | "blocklist_log_only"
        ),
        _ => false,
    }
}

pub fn shuul_router() -> Router<Arc<AppState>> {
    Router::new().route("/", routing::any(shuul))
}

/// Information extracted from a matched rule, used after releasing the rules lock.
struct RuleMatch {
    rule_id: i32,
    rule_name: String,
    allow: bool,
    /// La evidencia del matcheo —campo restringido → valor transformado—, tal
    /// como la devolvió `CacheRule::evaluate`. Es `None` cuando la regla no
    /// declara pipeline de transformaciones, y tampoco hay evidencia cuando la
    /// regla **no casa**: una regla descartada no aporta evidencia de ningún
    /// campo, ni siquiera de los que casaron antes del primero que falló.
    matched: Option<std::collections::BTreeMap<String, String>>,
}

/// Main entry point for the shuul service.
#[allow(clippy::too_many_lines)]
pub async fn shuul(
    State(app_state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> impl IntoResponse {
    let mut request = crate::models::NewRequest::from_request(
        &headers,
        Some(&app_state.geoip),
        Some(&app_state.tor_service),
    );

    // ── Step 1: Load settings (sync, no await after this) ──
    let settings = match app_state.settings.lock() {
        Ok(guard) => guard.clone(),
        Err(e) => {
            error!("Settings mutex poisoned: {e}");
            return EmptyResponse::create(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        },
    };
    let log_all_requests = settings.log_all_requests;

    // ── Step 2: Match against cached WAF rules (sync, releases lock before any await) ──
    let matched: Option<RuleMatch> = {
        let rules = match app_state.rules.lock() {
            Ok(g) => g,
            Err(e) => {
                error!("Rules mutex poisoned: {e}");
                return EmptyResponse::create(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            },
        };

        let mut matched: Option<RuleMatch> = None;

        for cache_rule in rules.iter() {
            // El recorrido único del matcheo: de `evaluate` salen a la vez la
            // decisión (`matched`) y la evidencia (`evidence`).
            let outcome = cache_rule.evaluate(&request);
            if !outcome.matched {
                continue;
            }

            // Skip jail-only rules in WAF pipeline
            if cache_rule.rule.pipeline == "jail" {
                continue;
            }

            // Skip rules that are turned off
            if cache_rule.rule.mode.as_str() == "off" {
                trace!("Rule mode is 'off', skipping");
                continue;
            }

            // First matching rule wins
            if cache_rule.rule.mode.as_str() == "log_only" {
                // El `RuleMatch` se construye ANTES de registrar para poder pasar
                // la evidencia por referencia (`&rm.matched`) y no clonar el mapa
                // en cada petición. `json!` toma su expresión prestada, así que la
                // referencia es suficiente: no hay `clone()` ni asignación extra.
                let rm = RuleMatch {
                    rule_id: cache_rule.rule.id,
                    rule_name: cache_rule.rule.name.clone(),
                    allow: true,
                    matched: outcome.evidence,
                };
                if should_log(&log_all_requests, "admitted") {
                    audit_log!("admitted",
                        "pipeline": "waf",
                        "rule_id": rm.rule_id,
                        "rule_name": rm.rule_name,
                        "ip": request.ip_address,
                        "country": request.country_code,
                        "path": request.path,
                        "method": request.method,
                        "ua": request.user_agent,
                        "fqdn": request.fqdn,
                        "query": request.query,
                        "referer": request.referer,
                        "matched": &rm.matched,
                    );
                }
                matched = Some(rm);
                break;
            }

            // 'enforce' or any other mode — normal enforcement
            matched = Some(RuleMatch {
                rule_id: cache_rule.rule.id,
                rule_name: cache_rule.rule.name.clone(),
                allow: cache_rule.rule.allow,
                matched: outcome.evidence,
            });
            break;
        }

        drop(rules);
        matched
    };
    // rules lock is released here

    // ── Step 3: Apply matched rule or check Ban (async operations allowed now) ──
    let method = request.method.clone().unwrap_or_default();
    let path = request.path.clone().unwrap_or_default();
    let user_agent = request.user_agent.clone().unwrap_or_default();
    let country_code = request.country_code.clone().unwrap_or_default();
    let ip = request.ip_address.clone().unwrap_or_default();

    if let Some(ref rm) = matched {
        // A WAF rule matched — apply it immediately (no ban check)
        request.rule_id = Some(rm.rule_id);
        trace!("Selected rule: id={}, allow={}", rm.rule_id, rm.allow);

        if rm.allow {
            // ALLOW
            app_state
                .stats
                .record_allowed(Some(&method), Some(&path), request.fqdn.as_deref());
            if should_log(&log_all_requests, "admitted") {
                audit_log!("admitted",
                    "pipeline": "waf",
                    "rule_id": rm.rule_id,
                    "rule_name": rm.rule_name,
                    "ip": ip,
                    "country": country_code,
                    "path": path,
                    "method": method,
                    "ua": user_agent,
                    "fqdn": request.fqdn,
                    "query": request.query,
                    "referer": request.referer,
                    "matched": &rm.matched,
                );
            }
            EmptyResponse::create(StatusCode::OK, "Ok")
        } else {
            // BLOCK
            app_state.stats.record_blocked(
                Some(rm.rule_id),
                Some(&country_code),
                Some(&method),
                Some(&path),
                request.fqdn.as_deref(),
            );
            if should_log(&log_all_requests, "denied") {
                audit_log!("denied",
                    "pipeline": "waf",
                    "rule_id": rm.rule_id,
                    "rule_name": rm.rule_name,
                    "ip": ip,
                    "country": country_code,
                    "path": path,
                    "method": method,
                    "ua": user_agent,
                    "fqdn": request.fqdn,
                    "query": request.query,
                    "referer": request.referer,
                    "matched": &rm.matched,
                );
            }
            EmptyResponse::create(StatusCode::FORBIDDEN, "Ko")
        }
    } else {
        // No WAF rule matched → check Ban with rule matching
        let ip_addr: Option<std::net::IpAddr> =
            request.ip_address.as_ref().and_then(|s| s.parse().ok());

        // ── Post-match blocklist check ──
        // Sólo se llega aquí cuando **ninguna** regla del WAF matcheó: un
        // `allow=true` ya habría hecho short-circuit a `200` en el bloque de
        // arriba, así que la allowlist tiene prioridad natural sobre el feed.
        // `enforce` deniega; `log_only` se audita y deja seguir el camino normal
        // —el baneo posterior, si lo hubiera, sigue mandando—.
        if let Some(blocklist_ip) = ip_addr
            && let Some(matched) = app_state.blocklist.store.is_blocked(blocklist_ip)
        {
            app_state
                .stats
                .record_blocklist_hit(matched.source_id, &matched.mode);
            if matched.mode == MODE_ENFORCE {
                app_state.stats.record_blocked(
                    None,
                    Some(&country_code),
                    Some(&method),
                    Some(&path),
                    request.fqdn.as_deref(),
                );
                if should_log(&log_all_requests, "denied") {
                    audit_log!("denied",
                        "pipeline": "blocklist",
                        "source": &matched.source_name,
                        "source_id": matched.source_id,
                        "mode": &matched.mode,
                        "ip": request.ip_address,
                        "country": request.country_code,
                        "path": request.path,
                        "method": request.method,
                        "ua": request.user_agent,
                        "fqdn": request.fqdn,
                        "query": request.query,
                        "referer": request.referer,
                        "category": "blocklist_enforce",
                        "reason": "blocklist_enforce",
                    );
                }
                return EmptyResponse::create(
                    StatusCode::FORBIDDEN,
                    &format!("Blocked by blocklist source «{}»", matched.source_name),
                );
            }
            // `log_only`: se registra y la petición sigue su curso normal.
            if should_log(&log_all_requests, "blocklist_log_only") {
                audit_log!("blocklist_log_only",
                    "pipeline": "blocklist",
                    "source": &matched.source_name,
                    "source_id": matched.source_id,
                    "mode": &matched.mode,
                    "ip": request.ip_address,
                    "country": request.country_code,
                    "path": request.path,
                    "method": request.method,
                    "ua": request.user_agent,
                    "fqdn": request.fqdn,
                    "query": request.query,
                    "referer": request.referer,
                    "category": "blocklist_log_only",
                );
            }
        }

        if let Some(ip) = ip_addr {
            let (reason, should_block, ban_rule_id, ban_rule_name) = {
                let rules = match app_state.rules.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        error!("Rules mutex poisoned: {e}");
                        return EmptyResponse::create(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal error",
                        );
                    },
                };
                let ban_manager = match app_state.ban_manager.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        error!("Ban manager mutex poisoned: {e}");
                        return EmptyResponse::create(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal error",
                        );
                    },
                };
                ban_manager
                    .is_banned(&ip)
                    .map_or((None, false, None, None), |ban| {
                        let rule_matches = ban
                            .rule_id
                            .and_then(|rid| rules.iter().find(|cr| cr.rule.id == rid))
                            .is_none_or(|cr| cr.matches(&request));
                        let ban_rule_name = ban
                            .rule_id
                            .and_then(|rid| rules.iter().find(|cr| cr.rule.id == rid))
                            .map(|cr| cr.rule.name.clone());
                        (
                            Some(ban.reason.clone()),
                            rule_matches,
                            ban.rule_id,
                            ban_rule_name,
                        )
                    })
            };
            if let Some(reason) = reason
                && should_block
            {
                if should_log(&log_all_requests, "banned") {
                    audit_log!("banned",
                        "pipeline": "waf",
                        "rule_id": ban_rule_id,
                        "rule_name": ban_rule_name,
                        "ip": request.ip_address,
                        "country": request.country_code,
                        "path": request.path,
                        "method": request.method,
                        "ua": request.user_agent,
                        "fqdn": request.fqdn,
                        "query": request.query,
                        "referer": request.referer,
                        "reason": reason,
                    );
                }
                app_state.stats.record_blocked(
                    None,
                    request.country_code.as_deref(),
                    Some(&method),
                    Some(&path),
                    request.fqdn.as_deref(),
                );
                return EmptyResponse::create(StatusCode::FORBIDDEN, &format!("Banned: {reason}"));
            }
            // IP is banned but request doesn't match the rule → allow through
        }

        // ── Check pending_bans (created by Jail pipeline, executed here) ──
        if let Some(ip) = ip_addr {
            let should_execute = {
                let rules = match app_state.rules.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        error!("Rules mutex poisoned: {e}");
                        return EmptyResponse::create(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal error",
                        );
                    },
                };

                let pending_bans = match app_state.pending_bans.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        error!("Pending bans mutex poisoned: {e}");
                        return EmptyResponse::create(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Internal error",
                        );
                    },
                };

                // Find a pending ban that matches this IP and whose rule matches the request
                let matched_pending = pending_bans
                    .iter()
                    .find(|pb| {
                        pb.ip == ip
                            && rules
                                .iter()
                                .any(|cr| cr.rule.id == pb.rule_id && cr.matches(&request))
                    })
                    .cloned();

                drop(rules);
                drop(pending_bans);
                matched_pending
            };

            if let Some(pb) = should_execute {
                // Execute the ban (sync, releases locks before await)
                let ban_info = {
                    let mut ban_manager = match app_state.ban_manager.lock() {
                        Ok(g) => g,
                        Err(e) => {
                            error!("Ban manager mutex poisoned: {e}");
                            return EmptyResponse::create(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "Internal error",
                            );
                        },
                    };

                    let info = ban_manager
                        .ban(
                            ip,
                            Some(pb.rule_id),
                            pb.reason.clone(),
                            pb.ban_duration_seconds,
                        )
                        .clone();
                    drop(ban_manager);
                    info
                };

                // Persist to database (async, no locks held)
                if let Err(e) = BanManager::persist_ban(
                    &app_state.pool,
                    ip,
                    Some(pb.rule_id),
                    &pb.reason,
                    ban_info.ban_duration_seconds,
                    ban_info.escalation_level,
                )
                .await
                {
                    warn!("Failed to persist ban from pending: {e}");
                }

                // Remove the executed pending ban
                if let Ok(mut pending) = app_state.pending_bans.lock() {
                    pending.retain(|p| p.ip != ip || p.rule_id != pb.rule_id);
                }

                // Audit log sanctioned
                if should_log(&log_all_requests, "sanctioned") {
                    audit_log!("sanctioned",
                        "pipeline": "waf",
                        "rule_id": pb.rule_id,
                        "rule_name": null,
                        "ip": request.ip_address,
                        "country": request.country_code,
                        "path": request.path,
                        "method": request.method,
                        "ua": request.user_agent,
                        "fqdn": request.fqdn,
                        "query": request.query,
                        "referer": request.referer,
                        "reason": pb.reason,
                    );
                }

                app_state.stats.record_blocked(
                    Some(pb.rule_id),
                    request.country_code.as_deref(),
                    Some(&method),
                    Some(&path),
                    request.fqdn.as_deref(),
                );

                return EmptyResponse::create(
                    StatusCode::FORBIDDEN,
                    &format!("Banned: {}", pb.reason),
                );
            }
        }

        // Not banned or banned but doesn't match → ALLOW (pass)
        if should_log(&log_all_requests, "unmatched") {
            audit_log!("unmatched",
                "pipeline": "waf",
                "rule_id": null,
                "rule_name": null,
                "ip": request.ip_address,
                "country": request.country_code,
                "path": request.path,
                "method": request.method,
                "ua": request.user_agent,
                "fqdn": request.fqdn,
                "query": request.query,
                "referer": request.referer,
            );
        }
        app_state
            .stats
            .record_allowed(Some(&method), Some(&path), request.fqdn.as_deref());
        EmptyResponse::create(StatusCode::OK, "Ok")
    }
}

#[cfg(test)]
mod tests {
    use crate::models::log_collector::{LOG_COLLECTOR, TEST_LOCK};
    use crate::models::{
        AppState, BanManager, CacheRule, GeoIpService, IpListStore, NewRequest, Rule, Settings,
        StatsCollector,
    };
    use axum::extract::State;
    use axum::response::IntoResponse;
    use maxminddb::Reader;
    use sqlx::sqlite::SqlitePoolOptions;
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::{Arc, Mutex};

    /// Build HTTP headers for testing.
    fn build_headers(ip: &str, host: &str, uri: &str) -> http::HeaderMap {
        let mut headers = http::HeaderMap::new();
        headers.insert("x-forwarded-for", ip.parse().unwrap());
        headers.insert("x-forwarded-host", host.parse().unwrap());
        headers.insert("x-forwarded-uri", uri.parse().unwrap());
        headers
    }

    /// Load the GeoIP service from the mmdb file, trying multiple paths.
    fn load_geoip_service() -> Option<GeoIpService> {
        let paths = [
            "../geo/GeoLite2-City.mmdb",
            "/app/geo/GeoLite2-City.mmdb",
            "geo/GeoLite2-City.mmdb",
        ];
        for path in &paths {
            if let Ok(reader) = Reader::open_readfile(path) {
                return Some(GeoIpService::new(reader));
            }
        }
        eprintln!("GeoIP database not found — skipping GeoIP assertions");
        None
    }

    /// RED TEST: When `geoip = None` is passed, country_code should be None
    /// even for a known public IP (8.8.8.8).
    ///
    /// This simulates the OLD behavior where the WAF pipeline skips GeoIP
    /// when no rules use geoip filters.
    #[tokio::test]
    async fn test_from_request_geoip_none() {
        let headers = build_headers("8.8.8.8", "example.com", "/test");
        let request = NewRequest::from_request(&headers, None, None);

        assert_eq!(
            request.ip_address.as_deref(),
            Some("8.8.8.8"),
            "IP should be extracted from x-forwarded-for"
        );
        assert_eq!(
            request.country_code, None,
            "Without GeoIP service, country_code must be None"
        );
        assert_eq!(
            request.country_name, None,
            "Without GeoIP service, country_name must be None"
        );
        assert_eq!(
            request.city_name, None,
            "Without GeoIP service, city_name must be None"
        );
    }

    /// RED TEST: When `geoip = Some(service)` is passed, country_code should
    /// be populated for a known public IP (8.8.8.8 -> US).
    ///
    /// This simulates the NEW behavior where the WAF pipeline always performs
    /// GeoIP lookup regardless of whether rules use geoip filters.
    #[tokio::test]
    async fn test_from_request_with_geoip() {
        let geoip = load_geoip_service();
        let headers = build_headers("8.8.8.8", "example.com", "/test");

        if let Some(ref geoip) = geoip {
            let request = NewRequest::from_request(&headers, Some(geoip), None);

            assert_eq!(
                request.ip_address.as_deref(),
                Some("8.8.8.8"),
                "IP should be extracted from x-forwarded-for"
            );
            assert!(
                request.country_code.is_some(),
                "With GeoIP service, country_code should be Some for 8.8.8.8. Got: {:?}",
                request.country_code
            );
            assert!(
                request.country_name.is_some(),
                "With GeoIP service, country_name should be Some for 8.8.8.8. Got: {:?}",
                request.country_name
            );
        } else {
            eprintln!("Skipping test_from_request_with_geoip — mmdb file not found");
        }
    }

    /// RED TEST: Verify that non-geo fields like fqdn and path are populated
    /// correctly regardless of whether geoip is provided.
    #[tokio::test]
    async fn test_from_request_fields_present_without_geoip() {
        let headers = build_headers("8.8.8.8", "example.com", "/test");
        let request = NewRequest::from_request(&headers, None, None);

        assert_eq!(request.fqdn.as_deref(), Some("example.com"));
        assert_eq!(request.path.as_deref(), Some("/test"));
        assert_eq!(request.ip_address.as_deref(), Some("8.8.8.8"));
    }

    /// RED TEST: Verifies that `should_log` with "audit" mode
    /// includes the new event names (denied, banned, registered, sanctioned)
    /// and excludes old names (block, report_block, report_ban).
    ///
    /// This test asserts the NEW behavior after rename-log-events.
    /// Currently uses old names, so this should fail (RED).
    #[test]
    fn test_should_log_audit_new_event_names() {
        // New event names that SHOULD be in audit category
        assert!(
            super::should_log("audit", "denied"),
            "denied should be in audit category"
        );
        assert!(
            super::should_log("audit", "banned"),
            "banned should remain in audit category"
        );
        assert!(
            super::should_log("audit", "registered"),
            "registered should be in audit category"
        );
        assert!(
            super::should_log("audit", "sanctioned"),
            "sanctioned should be in audit category"
        );

        // Old event names that should NO LONGER be in audit
        assert!(
            !super::should_log("audit", "block"),
            "block should NOT be in audit category after rename"
        );
        assert!(
            !super::should_log("audit", "report_block"),
            "report_block should NOT be in audit category after rename"
        );
        assert!(
            !super::should_log("audit", "report_ban"),
            "report_ban should NOT be in audit category after rename"
        );
    }

    /// RED TEST: Verifies that `should_log` with "pass" mode
    /// includes the new pass event names (admitted, cleared, unmatched).
    #[test]
    fn test_should_log_pass_new_event_names() {
        assert!(
            super::should_log("pass", "admitted"),
            "admitted should be in pass category"
        );
        assert!(
            super::should_log("pass", "cleared"),
            "cleared should be in pass category"
        );

        // unmatched should be in pass and all categories
        assert!(
            super::should_log("pass", "unmatched"),
            "unmatched should be in pass category"
        );
        assert!(
            super::should_log("all", "unmatched"),
            "unmatched should be in all category"
        );
        assert!(
            !super::should_log("audit", "unmatched"),
            "unmatched should NOT be in audit category"
        );

        // Old pass event name should NOT match
        assert!(
            !super::should_log("pass", "pass"),
            "pass event should NOT be in pass category after rename"
        );
    }

    /// RED TEST: Verifies that `should_log` with "audit" mode no longer
    /// includes "whitelist" and "blacklist" categories after pipeline refactor.
    /// Currently returns true (FAIL), after refactor should return false.
    #[test]
    fn test_should_log_audit_excludes_whitelist_blacklist() {
        // After pipeline refactor, whitelist and blacklist categories should
        // be removed from the audit log. This test asserts the NEW behavior.
        assert!(
            !super::should_log("audit", "whitelist"),
            "whitelist should NOT be in audit category after pipeline refactor"
        );
        assert!(
            !super::should_log("audit", "blacklist"),
            "blacklist should NOT be in audit category after pipeline refactor"
        );
    }

    /// Build a minimal AppState for testing the banned audit log.
    async fn build_test_app_state() -> Arc<AppState> {
        // Create an in-memory SQLite pool (required by AppState, not used in ban check path)
        let pool = SqlitePoolOptions::new()
            .connect(":memory:")
            .await
            .expect("Failed to create in-memory SQLite pool");

        // Create a jail rule that matches /wp-admin
        let rule = Rule {
            id: 9,
            name: "Scanner Aggressive".to_string(),
            description: "Test rule".to_string(),
            weight: 10,
            mode: "enforce".to_string(),
            pipeline: "jail".to_string(),
            transformations: String::new(),
            allow: false,
            is_tor: None,
            ip_address: None,
            protocol: None,
            fqdn: None,
            path: Some(r"/wp-admin".to_string()),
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
            rate_limit_profile_id: Some(9),
            rate_limit_profile_name: Some("Scanner Aggressive".to_string()),
            active: true,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let cache_rule = CacheRule::from_rule(&rule);

        // Create a BanManager with a ban for IP 10.0.0.1 with rule_id=9
        let mut ban_manager = BanManager::new(3600, false, vec![1], 86400, 7);
        let _ = ban_manager.ban(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            Some(9),
            "Scanner Aggressive - exceeded rate limit".to_string(),
            None,
        );

        // Settings with log_all_requests = "all"
        let settings = Settings {
            default_rule_mode: "enforce".to_string(),
            log_retention_days: 30,
            log_all_requests: "all".to_string(),
        };

        Arc::new(AppState {
            pool,
            secret: "test-secret".to_string(),
            geoip: {
                // Try to load GeoIP from common paths, fall back to /tmp/test.mmdb
                let paths = [
                    "../geo/GeoLite2-City.mmdb",
                    "/app/geo/GeoLite2-City.mmdb",
                    "geo/GeoLite2-City.mmdb",
                    "/tmp/test.mmdb",
                ];
                let mut geoip = None;
                for path in &paths {
                    if let Ok(reader) = Reader::open_readfile(path) {
                        geoip = Some(GeoIpService::new(reader));
                        break;
                    }
                }
                geoip
                    .expect("No GeoIP database found. Create one with: python3 create_test_mmdb.py")
            },
            tor_service: crate::models::TorService::new(),
            rules: Mutex::new(vec![cache_rule]),
            stats: StatsCollector::new(),
            static_dir: "static".to_string(),
            ban_manager: Mutex::new(ban_manager),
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

    /// RED TEST: Verifies that the banned audit log includes the ban's rule_id
    /// and rule_name instead of hardcoded null.
    ///
    /// Currently the audit_log! macro hardcodes `rule_id: null` and
    /// `rule_name: null` for banned events. This test asserts the NEW
    /// behavior where the ban's rule info is propagated.
    #[tokio::test]
    async fn test_banned_audit_includes_rule_info() {
        let _guard = TEST_LOCK.lock().await;
        // Clear the LOG_COLLECTOR before the test
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            // Create a fresh collector
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_test_app_state().await;
        let headers = build_headers("10.0.0.1", "example.com", "/wp-admin");

        let response = super::shuul(State(app_state), headers).await;
        let status = response.into_response().status();
        assert_eq!(status, 403, "Banned IP should get 403 FORBIDDEN");

        // Check the LOG_COLLECTOR for the banned entry
        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();

        let banned_entry = entries.iter().find(|e| e.event == "banned");
        assert!(
            banned_entry.is_some(),
            "Should have a 'banned' audit log entry"
        );

        let entry = banned_entry.unwrap();
        assert_eq!(
            entry.rule_id,
            Some(9),
            "banned audit log should include rule_id from the ban"
        );
        assert_eq!(
            entry.rule_name.as_deref(),
            Some("Scanner Aggressive"),
            "banned audit log should include rule_name from the ban"
        );
    }

    // ── waf-transformations 1.17: el evento lleva el valor transformado ──

    /// Construye una regla del WAF con `path` y `transformations` dados y el
    /// resto de campos neutros, lista para el pipeline del WAF.
    fn waf_rule(id: i32, name: &str, weight: i32, transformations: &str, path: &str) -> Rule {
        Rule {
            id,
            name: name.to_string(),
            description: String::new(),
            weight,
            mode: "enforce".to_string(),
            pipeline: "waf".to_string(),
            transformations: transformations.to_string(),
            allow: false,
            is_tor: None,
            ip_address: None,
            protocol: None,
            fqdn: None,
            path: Some(path.to_string()),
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
            rate_limit_profile_id: None,
            rate_limit_profile_name: None,
            active: true,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// Construye un `AppState` con **dos** reglas del WAF y **sin** baneos.
    ///
    /// No reutiliza `build_test_app_state` a propósito: aquél trae una regla de
    /// Jail y un baneo para `10.0.0.1`, de modo que una petición acabaría en 403
    /// por **baneo** y no por **regla**, y el evento observado sería `banned` en
    /// vez de `denied`.
    async fn build_waf_rules_app_state() -> Arc<AppState> {
        let pool = SqlitePoolOptions::new()
            .connect(":memory:")
            .await
            .expect("Failed to create in-memory SQLite pool");

        // Regla A: pipeline `lowercase`. El patrón es insensible a mayúsculas a
        // propósito: el matcheo por sí solo no distingue el valor crudo del
        // transformado, así que lo que este test mide es la **evidencia** —que el
        // evento lleve `/admin` y no `/ADMIN`—, no la decisión.
        // Regla B: sin pipeline, sólo para el caso negativo.
        let rules = vec![
            CacheRule::from_rule(&waf_rule(
                101,
                "con-pipeline",
                10,
                "lowercase",
                r"(?i)^/admin$",
            )),
            CacheRule::from_rule(&waf_rule(102, "sin-pipeline", 20, "", r"^/banned$")),
        ];

        let settings = Settings {
            default_rule_mode: "enforce".to_string(),
            log_retention_days: 30,
            log_all_requests: "all".to_string(),
        };

        Arc::new(AppState {
            pool,
            secret: "test-secret".to_string(),
            geoip: load_geoip_service()
                .expect("No GeoIP database found. Create one with: python3 create_test_mmdb.py"),
            tor_service: crate::models::TorService::new(),
            rules: Mutex::new(rules),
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

    // ── blocklists: la etapa post-match del WAF ──

    /// Pool `SQLite` en memoria con el esquema de producción aplicado.
    async fn migrated_pool() -> sqlx::SqlitePool {
        use sqlx::migrate::Migrator;
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
        use std::str::FromStr;

        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .expect("url sqlite válida")
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .expect("pool en memoria");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        Migrator::new(path)
            .await
            .expect("cargar migraciones")
            .run(&pool)
            .await
            .expect("aplicar migraciones");
        pool
    }

    /// AppState con fuentes de blocklist sembradas (`name`, `mode`, redes) y la
    /// instantánea en memoria ya cargada, más las reglas del WAF que se indiquen.
    async fn build_blocklist_app_state(
        sources: &[(&str, &str, &[&str])],
        rules: Vec<CacheRule>,
    ) -> Arc<AppState> {
        use crate::models::blocklist_entry::bulk_replace;
        use crate::models::blocklist_source::{BlocklistSource, NewBlocklistSource};

        let pool = migrated_pool().await;
        for (name, mode, networks) in sources {
            let created = BlocklistSource::create(
                &pool,
                NewBlocklistSource {
                    name: (*name).to_string(),
                    url: format!("https://x.test/{name}.txt"),
                    format: None,
                    mode: Some((*mode).to_string()),
                    enabled: None,
                    refresh_interval_secs: None,
                },
            )
            .await
            .expect("crear la fuente de blocklist");
            let entries: Vec<String> = networks.iter().map(|n| (*n).to_string()).collect();
            bulk_replace(&pool, created.id, &entries)
                .await
                .expect("cargar las entradas del feed");
        }
        let store = crate::models::BlocklistStore::load(&pool)
            .await
            .expect("cargar la instantánea de blocklists");

        let settings = Settings {
            default_rule_mode: "enforce".to_string(),
            log_retention_days: 30,
            log_all_requests: "all".to_string(),
        };

        Arc::new(AppState {
            pool,
            secret: "test-secret".to_string(),
            geoip: load_geoip_service().expect("GeoIP database not found"),
            tor_service: crate::models::TorService::new(),
            rules: Mutex::new(rules),
            stats: StatsCollector::new(),
            static_dir: "static".to_string(),
            ban_manager: Mutex::new(BanManager::new(3600, false, vec![1], 86400, 7)),
            rate_limiter: Mutex::new(HashMap::new()),
            settings: Mutex::new(settings),
            pending_bans: Mutex::new(Vec::new()),
            ip_list_store: IpListStore::empty(),
            blocklist: crate::models::BlocklistRuntime {
                store,
                config: Default::default(),
                refresh_lock: tokio::sync::Mutex::new(()),
            },
            oidc_metadata: tokio::sync::RwLock::new(None),
            jwt_validator: tokio::sync::RwLock::new(None),
            oidc_states: tokio::sync::Mutex::new(HashMap::new()),
            oidc_client_id: None,
            oidc_redirect_url: None,
        })
    }

    /// Limpia el colector de logs y toma el test-lock: los eventos de auditoría
    /// viven en un buffer global compartido por todos los tests.
    async fn lock_and_clear_logs() -> tokio::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().await;
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }
        guard
    }

    /// Una fuente `enforce` con la IP del cliente responde `403`, audita `denied`
    /// y suma al contador de blocklist.
    #[tokio::test]
    async fn test_blocklist_enforce_blocks_with_audit_and_stats() {
        let _guard = lock_and_clear_logs().await;
        let app_state =
            build_blocklist_app_state(&[("firehol", "enforce", &["1.2.3.0/24"])], Vec::new()).await;

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("1.2.3.45", "example.com", "/"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            403,
            "una IP de un feed `enforce` debe denegarse"
        );

        assert_eq!(app_state.stats.get_blocklist_hits_enforce(), 1);
        assert_eq!(app_state.stats.get_blocklist_hits_log_only(), 0);
        assert_eq!(app_state.stats.get_total_blocked(), 1);

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let denied = entries
            .iter()
            .find(|e| e.event == "denied")
            .expect("debe haber un evento `denied`");
        assert_eq!(denied.pipeline, "blocklist");
        assert_eq!(denied.ip.as_deref(), Some("1.2.3.45"));
        assert_eq!(
            denied.reason.as_deref(),
            Some("blocklist_enforce"),
            "el evento debe marcar la categoría del feed; evento: {denied:?}"
        );
    }

    /// Una fuente `log_only` **no** bloquea: responde `200`, audita
    /// `blocklist_log_only` y suma al contador de log_only.
    #[tokio::test]
    async fn test_blocklist_log_only_registers_without_blocking() {
        let _guard = lock_and_clear_logs().await;
        let app_state =
            build_blocklist_app_state(&[("spamhaus", "log_only", &["1.2.3.45"])], Vec::new()).await;

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("1.2.3.45", "example.com", "/"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            200,
            "`log_only` registra pero no bloquea"
        );

        assert_eq!(app_state.stats.get_blocklist_hits_log_only(), 1);
        assert_eq!(app_state.stats.get_blocklist_hits_enforce(), 0);
        assert_eq!(app_state.stats.get_total_blocked(), 0);

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        let log_only = entries
            .iter()
            .find(|e| e.event == "blocklist_log_only")
            .expect("debe haber un evento `blocklist_log_only`");
        assert_eq!(log_only.pipeline, "blocklist");
        assert_eq!(log_only.ip.as_deref(), Some("1.2.3.45"));
    }

    /// Una IP fuera de todo feed no produce hit de blocklist ni evento.
    #[tokio::test]
    async fn test_blocklist_ignores_ips_outside_the_feeds() {
        let _guard = lock_and_clear_logs().await;
        let app_state =
            build_blocklist_app_state(&[("firehol", "enforce", &["1.2.3.0/24"])], Vec::new()).await;

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("8.8.8.8", "example.com", "/"),
        )
        .await;
        assert_eq!(response.into_response().status(), 200);
        assert_eq!(app_state.stats.get_blocklist_hits_enforce(), 0);
        assert_eq!(app_state.stats.get_blocklist_hits_log_only(), 0);
    }

    /// La prioridad de la allowlist es la del pipeline: una regla `allow=true` que
    /// casa hace short-circuit a `200` **antes** del feed, aunque la IP esté en
    /// una fuente `enforce`.
    #[tokio::test]
    async fn test_blocklist_does_not_override_an_allow_rule() {
        let _guard = lock_and_clear_logs().await;
        let allow_rule = Rule {
            allow: true,
            ..waf_rule(201, "allow-infra", 10, "", r"^/allowed$")
        };
        let app_state = build_blocklist_app_state(
            &[("firehol", "enforce", &["1.2.3.45"])],
            vec![CacheRule::from_rule(&allow_rule)],
        )
        .await;

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("1.2.3.45", "example.com", "/allowed"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            200,
            "la regla `allow` gana y el feed no llega a evaluarse"
        );
        assert_eq!(
            app_state.stats.get_blocklist_hits_enforce(),
            0,
            "un allow no puede contabilizarse como hit de blocklist"
        );

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        assert!(
            !entries.iter().any(|e| e.pipeline == "blocklist"),
            "el feed no debe auditar nada cuando la allowlist gana; eventos: {entries:?}"
        );
    }

    /// Con varias fuentes, manda la que contiene la IP: una IP que sólo está en la
    /// fuente `log_only` responde `200` y se audita como `log_only`.
    #[tokio::test]
    async fn test_blocklist_multiple_sources_apply_the_matching_one() {
        let _guard = lock_and_clear_logs().await;
        let app_state = build_blocklist_app_state(
            &[
                ("netblock-enforce", "enforce", &["10.0.0.0/8"]),
                ("spamhaus", "log_only", &["1.2.3.45"]),
            ],
            Vec::new(),
        )
        .await;

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("1.2.3.45", "example.com", "/"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            200,
            "la IP sólo está en la fuente `log_only`"
        );
        assert_eq!(app_state.stats.get_blocklist_hits_log_only(), 1);
        assert_eq!(app_state.stats.get_blocklist_hits_enforce(), 0);

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();
        assert!(
            entries
                .iter()
                .any(|e| e.event == "blocklist_log_only" && e.pipeline == "blocklist"),
            "el evento debe nombrar la fuente que casó; eventos: {entries:?}"
        );
    }

    /// La allowlist del WAF no impide que un **baneo** siga mandando: el feed no
    /// rompe el camino de baneo posterior.
    #[tokio::test]
    async fn test_blocklist_does_not_break_the_ban_pipeline() {
        let _guard = lock_and_clear_logs().await;
        let app_state =
            build_blocklist_app_state(&[("spamhaus", "log_only", &["1.2.3.45"])], Vec::new()).await;
        if let Ok(mut ban_manager) = app_state.ban_manager.lock() {
            let _ = ban_manager.ban(
                IpAddr::V4(Ipv4Addr::new(1, 2, 3, 45)),
                None,
                "manual".to_string(),
                None,
            );
        }

        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("1.2.3.45", "example.com", "/"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            403,
            "con `log_only` el baneo existente sigue denegando"
        );
        assert_eq!(app_state.stats.get_blocklist_hits_log_only(), 1);
    }

    /// Tarea 1.17: una denegación por una regla **con** pipeline produce un
    /// evento de auditoría que lleva el valor **transformado**; una denegación
    /// por una regla **sin** pipeline produce un evento **sin** la clave.
    #[tokio::test]
    async fn test_waf_denied_event_carries_the_transformed_value() {
        let _guard = TEST_LOCK.lock().await;
        // Clear the LOG_COLLECTOR before the test
        if let Ok(mut collector) = LOG_COLLECTOR.lock() {
            // Create a fresh collector
            *collector = crate::models::log_collector::LogCollector::new(1000);
        }

        let app_state = build_waf_rules_app_state().await;

        // Regla A (`lowercase`): `/ADMIN` se compara con `(?i)^/admin$` y casa.
        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("10.0.0.9", "example.com", "/ADMIN"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            403,
            "una regla del WAF con allow=false debe denegar"
        );

        // Regla B (sin pipeline): `/banned` casa `^/banned$`.
        let response = super::shuul(
            State(Arc::clone(&app_state)),
            build_headers("10.0.0.9", "example.com", "/banned"),
        )
        .await;
        assert_eq!(
            response.into_response().status(),
            403,
            "la regla sin pipeline también deniega"
        );

        let entries = LOG_COLLECTOR.lock().map(|c| c.all()).unwrap_or_default();

        // ── Regla A: la evidencia lleva el valor transformado, no el crudo ──
        let with_pipeline = entries
            .iter()
            .find(|e| e.event == "denied" && e.path.as_deref() == Some("/ADMIN"))
            .expect("debe haber un evento `denied` para `/ADMIN`");

        assert_eq!(
            with_pipeline
                .matched
                .as_ref()
                .and_then(|matched| matched.get("path"))
                .map(String::as_str),
            Some("/admin"),
            "la evidencia debe llevar el valor TRANSFORMADO `/admin`, no el crudo \
             `/ADMIN`; evento: {with_pipeline:?}"
        );
        assert_eq!(
            with_pipeline
                .matched
                .as_ref()
                .map(std::collections::BTreeMap::len),
            Some(1),
            "sólo `path` está restringido: no puede haber evidencia de otros campos; \
             evento: {with_pipeline:?}"
        );

        // ── Regla B: sin pipeline, la clave no aparece ──
        let without_pipeline = entries
            .iter()
            .find(|e| e.event == "denied" && e.path.as_deref() == Some("/banned"))
            .expect("debe haber un evento `denied` para `/banned`");

        assert!(
            without_pipeline.matched.is_none(),
            "una regla sin pipeline NO debe anotar la clave `matched`; evento: \
             {without_pipeline:?}"
        );
    }
}
