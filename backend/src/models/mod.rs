//! # Modelos de datos
//!
//! Define las estructuras principales del dominio: `User`, `Rule`, `NewRequest`,
//! y los tipos de respuesta de la API (`ApiResponse`, `PagedResponse`, etc.).
//!
//! También contiene el tipo de error central [`AppError`] y el estado
//! compartido de la aplicación ([`AppState`]).

mod ban_manager;
pub mod blocklist_entry;
pub mod blocklist_source;
pub mod blocklist_store;
pub mod condition;
mod data;
pub mod error;
pub mod ip_list;
mod ipdata;
pub mod log_collector;
mod new_request;
mod oidc;
mod pending_ban;
mod rate_limit_profile;
mod rate_limiter;
mod report;
mod response;
mod rule;
mod settings;
mod stats;
mod tor_service;
pub mod transformation;
mod user;

pub use ban_manager::BanManager;
pub use blocklist_entry::BlocklistEntry;
pub use blocklist_source::{BlocklistSource, NewBlocklistSource, UpdateBlocklistSource};
pub use blocklist_store::BlocklistStore;
pub use data::Data;
pub use error::AppError as Error;
pub use ip_list::{IpList, IpListStore, NewIpList, UpdateIpList};
pub use ipdata::GeoIpService;
pub use new_request::NewRequest;
pub use oidc::{JwtValidator, OidcMetadata};
pub use pending_ban::PendingBan;
pub use rate_limit_profile::{
    NewRateLimitProfile, RateLimitProfile, ReadRateLimitProfileParams, UpdateRateLimitProfile,
};
#[allow(unused_imports)]
pub use rate_limiter::CircularTimestamps;
pub use rate_limiter::RateLimiter;
pub use report::ReportPayload;
pub use response::{ApiResponse, EmptyResponse, PagedResponse, Pagination};
#[allow(unused_imports)]
pub use rule::{
    CacheRule, ConditionInput, JAIL_PIPELINE, MatchOutcome, NewRule, ReadRuleParams, Rule,
    UpdateRule, WAF_PIPELINE, compile_conditions, normalized_transformations, normalized_weight,
    validate_pipeline,
};
pub use settings::Settings;
pub use stats::StatsCollector;
pub use tor_service::TorService;
pub use user::TokenClaims;

use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

/// El subsistema de blocklists comunitarias dentro del estado de la aplicación.
///
/// Agrupa las tres piezas que comparten ciclo de vida —la instantánea en memoria
/// que consulta el WAF, su configuración de entorno y el lock que serializa los
/// refrescos— para que [`AppState`] gane un campo, no tres.
pub struct BlocklistRuntime {
    /// La instantánea `source_id → redes` que resuelve el matcheo del WAF.
    pub store: BlocklistStore,
    /// Configuración de entorno del subsistema (tick, timeout, límites).
    pub config: crate::blocklist_fetch::BlocklistConfig,
    /// Serializa los refrescos: el scheduler y un refresco manual sobre la misma
    /// fuente no se pisan. Es un `tokio::sync::Mutex` porque su guard **sí** cruza
    /// `.await` —dentro de la propia tarea de refresco—, a diferencia de los
    /// `std::sync::Mutex` del resto del estado, cuyos guards se sueltan antes de
    /// cualquier suspensión.
    pub refresh_lock: tokio::sync::Mutex<()>,
}

impl Default for BlocklistRuntime {
    fn default() -> Self {
        Self {
            store: BlocklistStore::empty(),
            config: crate::blocklist_fetch::BlocklistConfig::default(),
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }
}

pub struct AppState {
    pub pool: SqlitePool,
    pub secret: String,
    pub geoip: GeoIpService,
    pub tor_service: TorService,
    pub rules: Mutex<Vec<CacheRule>>,
    pub stats: StatsCollector,
    #[allow(dead_code)]
    pub static_dir: String,
    pub ban_manager: Mutex<BanManager>,
    pub rate_limiter: Mutex<HashMap<i32, RateLimiter>>, // profile_id → RateLimiter
    pub settings: Mutex<Settings>,
    pub pending_bans: Mutex<Vec<PendingBan>>,
    /// La instantánea en memoria `nombre → redes` de las listas de IPs que
    /// resuelve el operador `@ipMatchF` al compilar una condición. Se carga al
    /// arranque y se refresca tras cada mutación de listas, seguida de
    /// [`AppState::reload_rules`].
    pub ip_list_store: IpListStore,
    /// El subsistema de blocklists comunitarias: instantánea en memoria,
    /// configuración y serialización de refrescos.
    pub blocklist: BlocklistRuntime,
    // SSO / OIDC fields
    pub oidc_metadata: tokio::sync::RwLock<Option<OidcMetadata>>,
    pub jwt_validator: tokio::sync::RwLock<Option<JwtValidator>>,
    pub oidc_states: tokio::sync::Mutex<HashMap<String, (String, Instant)>>,
    pub oidc_client_id: Option<String>,
    pub oidc_redirect_url: Option<String>,
}

impl AppState {
    /// Reloads the in-memory rules cache from the database.
    ///
    /// # Errors
    ///
    /// Returns an error if the database query fails.
    pub async fn reload_rules(&self) -> Result<(), Error> {
        let rules = CacheRule::read_all_active(&self.pool, &self.ip_list_store)
            .await
            .map_err(|e| {
                tracing::error!("Failed to reload rules: {e}");
                Error::Other(format!("Failed to reload rules: {e}"))
            })?;
        if let Ok(mut guard) = self.rules.lock() {
            *guard = rules;
        }
        Ok(())
    }

    /// Refresca la instantánea de listas de IPs y recarga la caché de reglas.
    ///
    /// Es la secuencia que exige todo cambio de lista (alta, edición, borrado o
    /// renombrado): primero la instantánea —para que las condiciones `@ipMatchF`
    /// se resuelvan contra las redes nuevas— y después la caché de reglas, cuyas
    /// condiciones `@ipMatchF` se recompilan tomando esa instantánea.
    ///
    /// # Errors
    ///
    /// Devuelve un error si la carga de la instantánea o la recarga de reglas
    /// fallan.
    pub async fn reload_ip_lists(&self) -> Result<(), Error> {
        self.ip_list_store.refresh(&self.pool).await.map_err(|e| {
            tracing::error!("Failed to reload IP lists: {e}");
            Error::Other(format!("Failed to reload IP lists: {e}"))
        })?;
        self.reload_rules().await
    }
}
