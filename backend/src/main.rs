//! # shuul — Backend
//!
//! Punto de entrada de la aplicación. Configura el servidor HTTP,
//! la conexión a `PostgreSQL`, las migraciones, el logging, CORS,
//! y monta todas las rutas de la API.
//!
//! ## Flujo de inicio
//! 1. Carga variables de entorno (`.env`)
//! 2. Inicializa el subscriber de tracing
//! 3. Verifica/crea la base de datos
//! 4. Ejecuta migraciones `SQLx`
//! 5. Carga las reglas activas en memoria
//! 6. Carga las estadísticas desde la BD
//! 7. Arranca el servidor Axum en `0.0.0.0:3000`

mod blocklist_fetch;
mod constants;
mod http;
mod journald_reader;
mod models;
mod templates;
use axum::{
    Router,
    http::{
        Method,
        header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
    },
    middleware as axum_middleware,
};
use dotenv::dotenv;
use http::{
    auth_router, ban_router, blocklist_source_router, health_router, ip_list_router, log_router,
    rate_limit_profile_router, report_router, require_auth, rule_router, settings_router,
    shuul_router, stats_router, template_router, util_router,
};
use maxminddb::Reader;
use models::CacheRule;
use models::{
    AppState, BanManager, BlocklistStore, Error, GeoIpService, IpListStore, JwtValidator,
    OidcMetadata, PendingBan, RateLimitProfile, RateLimiter, Settings, StatsCollector, TorService,
};
use sqlx::{
    migrate::{MigrateDatabase, Migrator},
    sqlite::SqlitePoolOptions,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::{env::var, str::FromStr};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::{
    cors::{Any, CorsLayer},
    trace::TraceLayer,
};
use tracing::{debug, info, warn};
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

const STATIC_DIR: &str = "static";

/// Longitud mínima exigida al secreto de firma (README.md y SELF-HOSTING.md).
const MIN_SECRET_LEN: usize = 32;

/// Devuelve el aviso a registrar si el secreto es demasiado corto. No menciona
/// el secreto de ninguna forma: ni su valor, ni truncado, ni su longitud.
const fn weak_secret_warning(secret: &str) -> Option<&'static str> {
    // El aviso nombra el mínimo exigido —el literal, no una interpolación— y
    // jamás lo que mide el secreto que hay: ni su valor, ni truncado, ni su
    // longitud. Es `const fn` porque el cuerpo lo permite y
    // `clippy::missing_const_for_fn` está activo en este crate.
    if secret.len() < MIN_SECRET_LEN {
        return Some(
            "SECRET is shorter than the 32 characters required to sign the JWTs; \
             rotate it with `openssl rand -hex 32`",
        );
    }
    None
}

#[allow(
    clippy::too_many_lines,
    clippy::duration_suboptimal_units,
    clippy::cast_sign_loss
)]
#[tokio::main]
async fn main() -> Result<(), Error> {
    // Runtime: migrations at ./migrations/ (Docker: /app/migrations, dev: project root)
    const MIGRATIONS_DIR: &str = "migrations";
    dotenv().ok();
    // Nivel de log (por defecto "debug")
    let log_level = var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    let env_filter = EnvFilter::from_str(&log_level).unwrap_or_else(|e| {
        eprintln!("Invalid RUST_LOG value '{log_level}': {e}, falling back to 'info'");
        EnvFilter::new("info")
    });
    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer())
        .init();
    info!("Log level: {log_level}");

    let db_url = var("DATABASE_URL").expect("DATABASE_URL environment mandatory");
    debug!("DATABASE_URL url: {}", db_url);
    let port = var("PORT").unwrap_or_else(|_| "3000".to_string());
    info!("Port: {}", port);
    let maxmind_db_path =
        var("MAXMIND_DB_PATH").unwrap_or_else(|_| "geo/GeoLite2-City.mmdb".to_string());
    info!("Maxmin DB Path: {}", maxmind_db_path);
    let secret = var("SECRET").expect("SECRET environment variable is mandatory");

    if let Some(warning) = weak_secret_warning(&secret) {
        warn!("{warning}");
    }

    if !sqlx::Sqlite::database_exists(&db_url).await.unwrap() {
        sqlx::Sqlite::create_database(&db_url).await.unwrap();
    }

    // Crear el pool de conexiones (propagar error con `?`)
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect(&db_url)
        .await
        .map_err(|e| {
            tracing::error!("Failed to create DB pool: {}", e);
            Error::Other(format!("Failed to create DB pool: {e}"))
        })?;
    debug!("Created databae pool");

    // Ejecutar migraciones
    let migrations_path = if var("RUST_ENV").as_deref() == Ok("production") {
        // En producción: relativo al ejecutable, no al working directory
        let exe_dir = std::env::current_exe().map_or_else(
            |_| std::path::PathBuf::from("."),
            |p| p.parent().unwrap().to_path_buf(),
        );
        exe_dir.join(MIGRATIONS_DIR)
    } else if std::path::Path::new(MIGRATIONS_DIR).exists() {
        std::path::PathBuf::from(MIGRATIONS_DIR)
    } else {
        // Fallback for development via cargo run
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        manifest_dir.join(MIGRATIONS_DIR)
    };
    debug!("Migrations path: {:?}", migrations_path);
    Migrator::new(migrations_path)
        .await
        .map_err(|e| {
            tracing::error!("Failed to load migrations: {}", e);
            Error::Other(format!("Failed to load migrations: {e}"))
        })?
        .run(&pool)
        .await
        .map_err(|e| {
            tracing::error!("Migration run failed: {}", e);
            Error::Other(format!("Migration run failed: {e}"))
        })?;

    let cors = CorsLayer::new()
        //.allow_origin(url.parse::<HeaderValue>().unwrap())
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        //.allow_credentials(true)
        .allow_headers([AUTHORIZATION, ACCEPT, CONTENT_TYPE]);

    // La instantánea de listas de IPs se carga **antes** que las reglas: las
    // condiciones `@ipMatchF` de la caché se resuelven contra ella.
    let ip_list_store = IpListStore::load(&pool).await.unwrap_or_else(|e| {
        warn!("Failed to load IP lists (starting empty): {e}");
        IpListStore::empty()
    });
    let rules = Mutex::new(
        CacheRule::read_all_active(&pool, &ip_list_store)
            .await
            .unwrap_or_default(),
    );
    let ban_manager = Mutex::new(BanManager::load_from_db(&pool).await.map_or_else(
        |e| {
            warn!("Failed to load bans from DB (starting fresh): {e}");
            BanManager::new(
                3600,  // default_ban_duration (1h)
                false, // bantime_increment (per-rule config)
                vec![1, 2, 4, 8],
                604_800, // bantime_maxtime (1w)
                30,      // ban_count_decay_days
            )
        },
        |(bm, loaded)| {
            info!("Loaded {} active bans from database", loaded.len());
            bm
        },
    ));
    // ── Cargar rate limiters persistidos desde DB ──
    info!("Loading persisted rate limiters...");
    let active_profile_ids: Vec<i32> = {
        let rules_guard = rules.lock().unwrap();
        rules_guard
            .iter()
            .filter(|r| r.rule.pipeline == "jail" && r.rule.active)
            .filter_map(|r| r.rule.rate_limit_profile_id)
            .collect()
        // rules_guard drops here, releasing the lock
    };

    let mut rate_limiter_map = HashMap::new();
    for profile_id in active_profile_ids {
        if let Ok(profile) = RateLimitProfile::read(&pool, profile_id).await {
            let rl = RateLimiter::load(
                &pool,
                profile_id,
                profile.max_retry as u32,
                profile.find_time_seconds,
            )
            .await
            .unwrap_or_else(|_| {
                warn!(
                    "Failed to load rate limiter for profile {} (starting fresh)",
                    profile_id
                );
                RateLimiter::new(profile.max_retry as u32, profile.find_time_seconds)
            });
            let ip_count = rl.len();
            rate_limiter_map.insert(profile_id, rl);
            if ip_count > 0 {
                info!(
                    "Loaded rate limiter for profile {} ({} IPs tracked)",
                    profile_id, ip_count
                );
            }
        } else {
            warn!(
                "Rate limit profile {} not found, skipping rate limiter load",
                profile_id
            );
        }
    }
    let rate_limiter: Mutex<HashMap<i32, RateLimiter>> = Mutex::new(rate_limiter_map);
    info!(
        "Loaded {} rate limiters from persistent state",
        rate_limiter.lock().unwrap().len()
    );
    let settings = Mutex::new(Settings::load(&pool).await.unwrap_or_default());
    let pending_bans: Mutex<Vec<PendingBan>> = Mutex::new(Vec::new());
    let stats = StatsCollector::load(&pool).await;

    // ── Blocklists comunitarias ──────────────────────────────────────────────
    // La instantánea se carga **antes** de construir el estado: el WAF la
    // consulta en cada petición, así que arrancar sin ella sería arrancar sin la
    // capa de reputación. Un fallo de carga deja el store vacío (fail-open
    // respecto al refresco, nunca respecto a la data ya validada).
    let blocklist_config = blocklist_fetch::BlocklistConfig::from_env();
    info!(
        "Blocklists: scheduler={}, tick={}s, timeout={}s, máx entradas/fuente={}",
        blocklist_config.refresh_enabled,
        blocklist_config.tick_secs,
        blocklist_config.http_timeout_secs,
        blocklist_config.max_entries_per_source
    );
    let blocklist_store = BlocklistStore::load(&pool).await.unwrap_or_else(|e| {
        warn!("Failed to load blocklists (starting empty): {e}");
        BlocklistStore::empty()
    });
    info!(
        "Loaded {} blocklist source(s) into the in-memory snapshot",
        blocklist_store.source_count()
    );

    // ── OIDC / SSO Configuration (REQUIRED) ──
    let oidc_issuer_url =
        var("OIDC_ISSUER_URL").expect("OIDC_ISSUER_URL environment variable is mandatory");
    let oidc_client_id =
        var("OIDC_CLIENT_ID").expect("OIDC_CLIENT_ID environment variable is mandatory");
    let _oidc_client_secret =
        var("OIDC_CLIENT_SECRET").expect("OIDC_CLIENT_SECRET environment variable is mandatory");
    let oidc_redirect_url = var("OIDC_REDIRECT_URL")
        .unwrap_or_else(|_| "http://localhost:3000/api/v1/auth/callback".to_string());

    info!("OIDC configured: issuer={oidc_issuer_url}, client_id={oidc_client_id}");

    // OIDC metadata y JWT validator se inicializan lazy en background task

    let app_state = Arc::new(AppState {
        pool,
        secret,
        geoip: GeoIpService::new(
            Reader::open_readfile(&maxmind_db_path)
                .map_err(|e| Error::Other(format!("Failed to open MaxMind DB: {e}")))?,
        ),
        tor_service: TorService::new(),
        static_dir: STATIC_DIR.to_string(),
        rules,
        stats,
        ban_manager,
        rate_limiter,
        settings,
        pending_bans,
        ip_list_store,
        blocklist: models::BlocklistRuntime {
            store: blocklist_store,
            config: blocklist_config,
            refresh_lock: tokio::sync::Mutex::new(()),
        },
        oidc_metadata: tokio::sync::RwLock::new(None),
        jwt_validator: tokio::sync::RwLock::new(None),
        oidc_states: tokio::sync::Mutex::new(HashMap::new()),
        oidc_client_id: Some(oidc_client_id.clone()),
        oidc_redirect_url: Some(oidc_redirect_url),
    });

    // Spawn OIDC lazy initialization background task
    let oidc_state = Arc::clone(&app_state);
    let oidc_issuer_url = oidc_issuer_url.clone();
    let oidc_client_id = oidc_client_id.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(30));
        loop {
            interval.tick().await;
            let discovery_url = format!("{oidc_issuer_url}/.well-known/openid-configuration");
            match reqwest::get(&discovery_url).await {
                Ok(resp) => match resp.json::<OidcMetadata>().await {
                    Ok(metadata) => {
                        let mut validator = JwtValidator::new(&metadata.issuer, &oidc_client_id);
                        match validator.fetch_jwks(&metadata.jwks_uri).await {
                            Ok(()) => {
                                info!(
                                    "OIDC initialized: issuer={}, auth_endpoint={}",
                                    metadata.issuer, metadata.authorization_endpoint
                                );
                                *oidc_state.oidc_metadata.write().await = Some(metadata);
                                *oidc_state.jwt_validator.write().await = Some(validator);
                                break; // Success — task done
                            },
                            Err(e) => {
                                warn!("Failed to fetch JWKS (will retry): {e}");
                            },
                        }
                    },
                    Err(e) => {
                        warn!("Failed to parse OIDC metadata (will retry): {e}");
                    },
                },
                Err(e) => {
                    warn!("Failed to fetch OIDC metadata (will retry): {e}");
                },
            }
        }
    });

    // Background task: cleanup expired bans every 60 seconds
    let cleanup_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            if let Ok(mut ban_manager) = cleanup_state.ban_manager.lock() {
                let before = ban_manager.active_count();
                ban_manager.cleanup_expired();
                let after = ban_manager.active_count();
                if before != after {
                    debug!("Ban cleanup: {} → {} active bans", before, after);
                }
            }
            if let Ok(mut rate_limiters) = cleanup_state.rate_limiter.lock() {
                rate_limiters.retain(|_, rl| {
                    rl.cleanup_expired();
                    !rl.is_empty()
                });
            }
            // Persist the cleanup: mark temporarily-dead rows as expired in the
            // DB. This does NOT shrink the table — nothing deletes rows from
            // `bans` — it stops those rows from being loaded and restored as if
            // they were alive, which is what would resurrect the escalation
            // level on restart. Called outside every MutexGuard scope — no guard
            // may survive an `.await`.
            if let Err(e) = BanManager::cleanup_expired_db(&cleanup_state.pool).await {
                warn!("DB ban cleanup failed: {e}");
            }
        }
    });

    // Background task: cleanup expired pending bans every 60 seconds
    let pending_cleanup_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            if let Ok(mut pending) = pending_cleanup_state.pending_bans.lock() {
                let before = pending.len();
                pending.retain(|pb| pb.created_at.elapsed() < std::time::Duration::from_secs(60));
                let after = pending.len();
                if before != after {
                    debug!("Pending ban cleanup: {} → {}", before, after);
                }
            }
        }
    });

    // Background task: persist stats every 30 minutes
    let stats_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(1800));
        loop {
            interval.tick().await;
            stats_state.stats.persist(&stats_state.pool).await;
        }
    });

    // Background task: refresh Tor exit node list (lazy — first refresh at 30s, then every 30 min)
    let tor_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        // First refresh after 30s (lazy init)
        tokio::time::sleep(tokio::time::Duration::from_secs(30)).await;
        tor_state.tor_service.refresh().await;
        // Then every 30 minutes
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(1800));
        loop {
            interval.tick().await;
            tor_state.tor_service.refresh().await;
        }
    });

    // Background task: persist rate limiters every 60 seconds
    // Minimizes state loss on server crash.
    let persist_rl_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            // Collect snapshots under lock, then persist outside lock
            let snapshots: Vec<(i32, RateLimiter)> = {
                let rate_limiters = persist_rl_state.rate_limiter.lock().unwrap();
                rate_limiters
                    .iter()
                    .map(|(id, rl)| (*id, rl.clone()))
                    .collect()
            };
            for (profile_id, rl) in snapshots {
                if let Err(e) = rl.save(&persist_rl_state.pool, profile_id).await {
                    warn!("Failed to persist rate limiter {profile_id}: {e}");
                }
            }
        }
    });

    // Background task: sincroniza los feeds de blocklist cuyo intervalo venció.
    // Fail-open: un feed caído marca su fuente como `failed` y el WAF sigue
    // operando con la última instantánea buena.
    if blocklist_config.refresh_enabled {
        let blocklist_state = Arc::clone(&app_state);
        tokio::spawn(async move {
            let tick = blocklist_state.blocklist.config.tick_secs.max(1);
            let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(tick));
            loop {
                interval.tick().await;
                let refreshed = blocklist_fetch::refresh_due_sources(&blocklist_state).await;
                if refreshed > 0 {
                    debug!("Blocklists: {refreshed} fuente(s) refrescada(s) en este tick");
                }
            }
        });
    } else {
        info!("Blocklist scheduler disabled (BLOCKLIST_REFRESH_ENABLED=false)");
    }

    // Background task: stream Traefik access logs from systemd-journal-gatewayd
    // into the Jail pipeline. Fail-open: if the gateway is unreachable the
    // reader logs a warning and retries, the WAF pipeline is unaffected.
    let journald_state = Arc::clone(&app_state);
    let (_journald_shutdown_tx, journald_shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let reader = journald_reader::JournaldReader::from_env();
        if let Err(e) = reader.run(journald_state, journald_shutdown_rx).await {
            warn!("journald reader stopped: {e}");
        }
    });

    let api_routes = Router::new()
        .nest("/shuul", shuul_router())
        .nest("/util", util_router())
        .nest("/health", health_router())
        .nest("/auth", auth_router())
        .nest("/report", report_router())
        .with_state(app_state.clone());

    let protected_routes = Router::new()
        .nest("/stats", stats_router())
        .nest("/rules", rule_router())
        .nest("/bans", ban_router())
        .nest("/templates", template_router())
        .nest("/logs", log_router())
        .nest("/settings", settings_router())
        .nest("/rate-limit-profiles", rate_limit_profile_router())
        .nest("/ip-lists", ip_list_router())
        .nest("/blocklist-sources", blocklist_source_router())
        .route_layer(axum_middleware::from_fn_with_state(
            app_state.clone(),
            require_auth,
        ))
        .with_state(app_state);

    let app = Router::new()
        .nest("/api/v1", api_routes)
        .nest("/api/v1", protected_routes)
        .fallback_service(ServeDir::new(STATIC_DIR).fallback(ServeFile::new("static/index.html")))
        .layer(TraceLayer::new_for_http())
        .layer(cors);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await?;
    tracing::info!("🚀 Server started successfully 🚀");
    axum::serve(listener, app).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{MIN_SECRET_LEN, weak_secret_warning};

    /// Ancla entre la constante y el texto del aviso. El mensaje dice «the 32
    /// characters» como literal a propósito: nombrar `MIN_SECRET_LEN` dentro de
    /// él dispararía la guarda `secret_hygiene` —la constante lleva la palabra
    /// `secret`—, así que este `assert` es lo único que impide que el número del
    /// texto y la constante se separen a escondidas.
    #[test]
    fn el_numero_del_aviso_es_la_constante() {
        assert_eq!(
            MIN_SECRET_LEN, 32,
            "el aviso dice «the 32 characters»; si cambia la constante, cambia el texto"
        );
    }

    /// Un secreto de 10 caracteres —por debajo del mínimo de 32 que exigen el
    /// README y la guía de autohospedaje— dispara el aviso, que nombra el
    /// requisito y nunca el secreto.
    #[test]
    fn un_secreto_corto_dispara_el_aviso() {
        let warning =
            weak_secret_warning("0123456789").expect("un secreto de 10 caracteres debe avisar");
        assert!(
            warning.contains("32"),
            "el aviso debe nombrar el mínimo exigido, y dice: {warning}"
        );
    }

    /// Un secreto de 64 caracteres no avisa: el control que impide que la
    /// función avise de más.
    #[test]
    fn un_secreto_largo_no_dispara_el_aviso() {
        let secret = "a".repeat(64);
        assert!(
            weak_secret_warning(&secret).is_none(),
            "un secreto de 64 caracteres no debe avisar"
        );
    }

    /// La frontera, por el lado de dentro: con un carácter menos que el mínimo
    /// el aviso tiene que salir. Sin este caso un `<` convertido en `<=`
    /// pasaría inadvertido, porque los otros dos escenarios (10 y 64) quedan
    /// lejos del borde.
    #[test]
    fn un_secreto_de_31_caracteres_dispara_el_aviso() {
        let secret = "a".repeat(MIN_SECRET_LEN - 1);
        assert!(
            weak_secret_warning(&secret).is_some(),
            "un secreto de 31 caracteres debe avisar"
        );
    }

    /// La frontera, por el lado de fuera: justo el mínimo no avisa. La
    /// constante es la fuente del número, así que el caso sigue siendo el borde
    /// aunque `MIN_SECRET_LEN` cambie.
    #[test]
    fn un_secreto_de_32_caracteres_no_dispara_el_aviso() {
        let secret = "a".repeat(MIN_SECRET_LEN);
        assert!(
            weak_secret_warning(&secret).is_none(),
            "un secreto de 32 caracteres no debe avisar"
        );
    }
}
