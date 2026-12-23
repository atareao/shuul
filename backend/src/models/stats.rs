//! # `StatsCollector` — Contadores de estadísticas en memoria
//!
//! Almacena estadísticas agregadas de requests bloqueadas/permitidas
//! para alimentar el dashboard sin depender de la tabla `requests`.
//!
//! ## Persistencia
//!
//! Cada 30 minutos se persiste un snapshot JSON a la tabla `stats_cache`.
//! Al arrancar, se carga el último snapshot disponible.
//!
//! ## Buckets temporales
//!
//! - `minute_series`: 60 buckets (última hora)
//! - `hour_series`: 24 buckets (último día)
//! - `day_series`: 31 buckets (último mes)

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use tracing::{debug, error, info, warn};

use crate::models::blocklist_source::MODE_ENFORCE;

/// Un bucket temporal con conteos agregados.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bucket {
    pub timestamp: i64,
    pub blocked: u64,
    pub allowed: u64,
}

impl Bucket {
    pub const fn new(ts: i64) -> Self {
        Self {
            timestamp: ts,
            blocked: 0,
            allowed: 0,
        }
    }
}

/// Un bucket temporal con conteo de requests para un método HTTP.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MethodBucket {
    pub timestamp: i64,
    pub count: u64,
}

/// Snapshot completo para persistir/recuperar.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatsSnapshot {
    total_allowed: u64,
    total_blocked: u64,
    top_rules: HashMap<i32, u64>,
    top_countries: HashMap<String, u64>,
    top_methods: HashMap<String, u64>,
    top_paths: HashMap<String, u64>,
    top_fqdns: HashMap<String, u64>,
    day_series: Vec<Bucket>,
    #[serde(default)]
    hour_series: Vec<Bucket>,
    #[serde(default)]
    minute_series: Vec<Bucket>,
    #[serde(default)]
    method_series: HashMap<String, Vec<MethodBucket>>,
    /// Hits de blocklist en modo `enforce` (respuesta `403`).
    #[serde(default)]
    blocklist_hits_enforce: u64,
    /// Hits de blocklist en modo `log_only` (se registra, se deja pasar).
    #[serde(default)]
    blocklist_hits_log_only: u64,
    /// Hits de blocklist por `source_id`, para el top de fuentes del dashboard.
    #[serde(default)]
    blocklist_top_sources: HashMap<i64, u64>,
}

/// Colector de estadísticas en memoria.
pub struct StatsCollector {
    total_allowed: AtomicU64,
    total_blocked: AtomicU64,
    top_rules: Mutex<HashMap<i32, u64>>,
    top_countries: Mutex<HashMap<String, u64>>,
    top_methods: Mutex<HashMap<String, u64>>,
    top_paths: Mutex<HashMap<String, u64>>,
    top_fqdns: Mutex<HashMap<String, u64>>,
    minute_series: Mutex<Vec<Bucket>>,
    hour_series: Mutex<Vec<Bucket>>,
    day_series: Mutex<Vec<Bucket>>,
    method_series: Mutex<HashMap<String, Vec<MethodBucket>>>,
    blocklist_hits_enforce: AtomicU64,
    blocklist_hits_log_only: AtomicU64,
    blocklist_top_sources: Mutex<HashMap<i64, u64>>,
    last_persist: AtomicI64,
}

impl StatsCollector {
    /// Crea un nuevo `StatsCollector` con valores iniciales vacíos.
    #[must_use]
    pub fn new() -> Self {
        Self {
            total_allowed: AtomicU64::new(0),
            total_blocked: AtomicU64::new(0),
            top_rules: Mutex::new(HashMap::new()),
            top_countries: Mutex::new(HashMap::new()),
            top_methods: Mutex::new(HashMap::new()),
            top_paths: Mutex::new(HashMap::new()),
            top_fqdns: Mutex::new(HashMap::new()),
            minute_series: Mutex::new(Vec::with_capacity(60)),
            hour_series: Mutex::new(Vec::with_capacity(24)),
            day_series: Mutex::new(Vec::with_capacity(31)),
            method_series: Mutex::new(HashMap::new()),
            blocklist_hits_enforce: AtomicU64::new(0),
            blocklist_hits_log_only: AtomicU64::new(0),
            blocklist_top_sources: Mutex::new(HashMap::new()),
            last_persist: AtomicI64::new(Utc::now().timestamp()),
        }
    }

    /// Carga un snapshot desde la BD (si existe).
    pub async fn load(pool: &SqlitePool) -> Self {
        let stats = Self::new();
        match sqlx::query("SELECT snapshot FROM stats_cache WHERE id = 1")
            .fetch_optional(pool)
            .await
        {
            Ok(Some(row)) => {
                let snapshot_str: String = row.get("snapshot");
                match serde_json::from_str::<StatsSnapshot>(&snapshot_str) {
                    Ok(snapshot) => {
                        stats
                            .total_allowed
                            .store(snapshot.total_allowed, Ordering::Relaxed);
                        stats
                            .total_blocked
                            .store(snapshot.total_blocked, Ordering::Relaxed);
                        if let Ok(mut map) = stats.top_rules.lock() {
                            *map = snapshot.top_rules;
                        }
                        if let Ok(mut map) = stats.top_countries.lock() {
                            *map = snapshot.top_countries;
                        }
                        if let Ok(mut map) = stats.top_methods.lock() {
                            *map = snapshot.top_methods;
                        }
                        if let Ok(mut map) = stats.top_paths.lock() {
                            *map = snapshot.top_paths;
                        }
                        if let Ok(mut map) = stats.top_fqdns.lock() {
                            *map = snapshot.top_fqdns;
                        }
                        if let Ok(mut series) = stats.day_series.lock() {
                            *series = snapshot.day_series;
                        }
                        if let Ok(mut series) = stats.hour_series.lock() {
                            *series = snapshot.hour_series;
                        }
                        if let Ok(mut series) = stats.minute_series.lock() {
                            *series = snapshot.minute_series;
                        }
                        if let Ok(mut map) = stats.method_series.lock() {
                            *map = snapshot.method_series;
                        }
                        stats
                            .blocklist_hits_enforce
                            .store(snapshot.blocklist_hits_enforce, Ordering::Relaxed);
                        stats
                            .blocklist_hits_log_only
                            .store(snapshot.blocklist_hits_log_only, Ordering::Relaxed);
                        if let Ok(mut map) = stats.blocklist_top_sources.lock() {
                            *map = snapshot.blocklist_top_sources;
                        }
                        info!(
                            "StatsCollector: loaded snapshot (blocked={}, allowed={})",
                            snapshot.total_blocked, snapshot.total_allowed
                        );
                    },
                    Err(e) => {
                        warn!("StatsCollector: failed to parse snapshot JSON: {e}, starting fresh");
                    },
                }
            },
            Ok(None) => {
                debug!("StatsCollector: no snapshot found, starting fresh");
            },
            Err(e) => {
                warn!("StatsCollector: failed to load snapshot: {e}, starting fresh");
            },
        }
        stats
    }

    /// Persiste el snapshot actual a la BD.
    pub async fn persist(&self, pool: &SqlitePool) {
        let now = Utc::now().timestamp();
        self.last_persist.store(now, Ordering::Relaxed);

        let snapshot = StatsSnapshot {
            total_allowed: self.total_allowed.load(Ordering::Relaxed),
            total_blocked: self.total_blocked.load(Ordering::Relaxed),
            top_rules: self
                .top_rules
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            top_countries: self
                .top_countries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            top_methods: self
                .top_methods
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            top_paths: self
                .top_paths
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            top_fqdns: self
                .top_fqdns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            day_series: self
                .day_series
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            hour_series: self
                .hour_series
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            minute_series: self
                .minute_series
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            method_series: self
                .method_series
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            blocklist_hits_enforce: self.blocklist_hits_enforce.load(Ordering::Relaxed),
            blocklist_hits_log_only: self.blocklist_hits_log_only.load(Ordering::Relaxed),
            blocklist_top_sources: self
                .blocklist_top_sources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };

        let json_str = match serde_json::to_string(&snapshot) {
            Ok(s) => s,
            Err(e) => {
                error!("StatsCollector: failed to serialize snapshot: {e}");
                return;
            },
        };

        let result = sqlx::query(
            "INSERT INTO stats_cache (id, snapshot, updated_at) VALUES (1, ?, ?)
             ON CONFLICT (id) DO UPDATE SET snapshot = excluded.snapshot, updated_at = excluded.updated_at",
        )
        .bind(&json_str)
        .bind(Utc::now())
        .execute(pool)
        .await;

        match result {
            Ok(_) => debug!("StatsCollector: snapshot persisted"),
            Err(e) => warn!("StatsCollector: failed to persist snapshot: {e}"),
        }
    }

    /// Registra un bloqueo (WAF deny o Jail match).
    pub fn record_blocked(
        &self,
        rule_id: Option<i32>,
        country_code: Option<&str>,
        method: Option<&str>,
        path: Option<&str>,
        fqdn: Option<&str>,
    ) {
        let now = Utc::now().timestamp();
        self.total_blocked.fetch_add(1, Ordering::Relaxed);

        if let Some(rid) = rule_id
            && let Ok(mut map) = self.top_rules.lock()
        {
            *map.entry(rid).or_insert(0) += 1;
        }

        if let Some(cc) = country_code
            && !cc.is_empty()
            && let Ok(mut map) = self.top_countries.lock()
        {
            *map.entry(cc.to_string()).or_insert(0) += 1;
        }

        if let Some(m) = method
            && !m.is_empty()
            && let Ok(mut map) = self.top_methods.lock()
        {
            *map.entry(m.to_string()).or_insert(0) += 1;
        }
        if let Some(p) = path
            && !p.is_empty()
            && let Ok(mut map) = self.top_paths.lock()
        {
            *map.entry(p.to_string()).or_insert(0) += 1;
        }

        if let Some(f) = fqdn
            && !f.is_empty()
            && let Ok(mut map) = self.top_fqdns.lock()
        {
            *map.entry(f.to_string()).or_insert(0) += 1;
        }

        self.add_to_bucket(false, now);
        self.add_method_to_bucket(method, now);
    }

    /// Registra una request permitida (no match o allow=true).
    pub fn record_allowed(&self, method: Option<&str>, path: Option<&str>, fqdn: Option<&str>) {
        let now = Utc::now().timestamp();
        self.total_allowed.fetch_add(1, Ordering::Relaxed);

        if let Some(m) = method
            && !m.is_empty()
            && let Ok(mut map) = self.top_methods.lock()
        {
            *map.entry(m.to_string()).or_insert(0) += 1;
        }
        if let Some(p) = path
            && !p.is_empty()
            && let Ok(mut map) = self.top_paths.lock()
        {
            *map.entry(p.to_string()).or_insert(0) += 1;
        }

        if let Some(f) = fqdn
            && !f.is_empty()
            && let Ok(mut map) = self.top_fqdns.lock()
        {
            *map.entry(f.to_string()).or_insert(0) += 1;
        }

        self.add_to_bucket(true, now);
        self.add_method_to_bucket(method, now);
    }

    /// Registra un hit de blocklist contra una fuente.
    ///
    /// El total se lleva por modo —`enforce` es una denegación, `log_only` un
    /// registro— y el desglose por fuente alimenta el *top* del dashboard. El
    /// nombre de la fuente se resuelve al leer, no al escribir: una fuente
    /// renombrada aparece con su nombre nuevo sin perder su histórico.
    pub fn record_blocklist_hit(&self, source_id: i64, mode: &str) {
        if mode == MODE_ENFORCE {
            self.blocklist_hits_enforce.fetch_add(1, Ordering::Relaxed);
        } else {
            self.blocklist_hits_log_only.fetch_add(1, Ordering::Relaxed);
        }
        if let Ok(mut map) = self.blocklist_top_sources.lock() {
            *map.entry(source_id).or_insert(0) += 1;
        }
    }

    /// Añade un evento al bucket temporal correspondiente.
    fn add_to_bucket(&self, allowed: bool, now: i64) {
        let minute_ts = now - (now % 60);

        // Minute series
        if let Ok(mut series) = self.minute_series.lock() {
            Self::bump_bucket(&mut series, minute_ts, 60, allowed);
        }

        // Hour series (lazy rollup from minutes)
        let hour_ts = now - (now % 3600);
        if let Ok(mut series) = self.hour_series.lock() {
            Self::bump_bucket(&mut series, hour_ts, 24, allowed);
        }

        // Day series
        let day_ts = now - (now % 86400);
        if let Ok(mut series) = self.day_series.lock() {
            Self::bump_bucket(&mut series, day_ts, 31, allowed);
        }
    }

    /// Incrementa un bucket existente o crea uno nuevo, manteniendo el tamaño máximo.
    fn bump_bucket(series: &mut Vec<Bucket>, ts: i64, max_size: usize, allowed: bool) {
        if let Some(bucket) = series.iter_mut().rev().find(|b| b.timestamp == ts) {
            if allowed {
                bucket.allowed += 1;
            } else {
                bucket.blocked += 1;
            }
        } else {
            let mut bucket = Bucket::new(ts);
            if allowed {
                bucket.allowed = 1;
            } else {
                bucket.blocked = 1;
            }
            series.push(bucket);
            // Keep only the last `max_size` buckets
            if series.len() > max_size {
                series.remove(0);
            }
        }
    }

    /// Añade un evento al bucket temporal correspondiente del método HTTP.
    fn add_method_to_bucket(&self, method: Option<&str>, now: i64) {
        let Some(m) = method else { return };
        if m.is_empty() {
            return;
        }
        let m = m.to_string();
        let minute_ts = now - (now % 60);
        let hour_ts = now - (now % 3600);
        let day_ts = now - (now % 86400);
        if let Ok(mut map) = self.method_series.lock() {
            let series = map.entry(m.clone()).or_default();
            Self::bump_method_bucket(series, minute_ts, 60);
            let series = map.entry(m.clone()).or_default();
            Self::bump_method_bucket(series, hour_ts, 24);
            let series = map.entry(m).or_default();
            Self::bump_method_bucket(series, day_ts, 31);
        }
    }

    /// Incrementa un bucket existente o crea uno nuevo, manteniendo el tamaño máximo.
    fn bump_method_bucket(series: &mut Vec<MethodBucket>, ts: i64, max_size: usize) {
        if let Some(bucket) = series.iter_mut().rev().find(|b| b.timestamp == ts) {
            bucket.count += 1;
        } else {
            series.push(MethodBucket {
                timestamp: ts,
                count: 1,
            });
            if series.len() > max_size {
                series.remove(0);
            }
        }
    }

    // ── Getters para los endpoints del dashboard ──

    pub fn get_total_allowed(&self) -> u64 {
        self.total_allowed.load(Ordering::Relaxed)
    }

    pub fn get_total_blocked(&self) -> u64 {
        self.total_blocked.load(Ordering::Relaxed)
    }

    pub fn get_top_rules(&self) -> Vec<(i32, u64)> {
        let mut vec: Vec<(i32, u64)> = self
            .top_rules
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    pub fn get_top_countries(&self) -> Vec<(String, u64)> {
        let mut vec: Vec<(String, u64)> = self
            .top_countries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    pub fn get_top_methods(&self) -> Vec<(String, u64)> {
        let mut vec: Vec<(String, u64)> = self
            .top_methods
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    pub fn get_top_paths(&self) -> Vec<(String, u64)> {
        let mut vec: Vec<(String, u64)> = self
            .top_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    pub fn get_top_fqdns(&self) -> Vec<(String, u64)> {
        let mut vec: Vec<(String, u64)> = self
            .top_fqdns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    /// Total de hits de blocklist en modo `enforce` (denegaciones `403`).
    pub fn get_blocklist_hits_enforce(&self) -> u64 {
        self.blocklist_hits_enforce.load(Ordering::Relaxed)
    }

    /// Total de hits de blocklist en modo `log_only` (registrados, no bloqueados).
    pub fn get_blocklist_hits_log_only(&self) -> u64 {
        self.blocklist_hits_log_only.load(Ordering::Relaxed)
    }

    /// Top de fuentes de blocklist por hits, de mayor a menor, acotado a 10.
    pub fn get_blocklist_top_sources(&self) -> Vec<(i64, u64)> {
        let mut vec: Vec<(i64, u64)> = self
            .blocklist_top_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        vec.truncate(10);
        vec
    }

    /// Devuelve la serie temporal según la unidad solicitada.
    pub fn get_evolution(&self, unit: &str) -> Vec<Bucket> {
        let series = match unit {
            "minute" => &self.minute_series,
            "hour" => &self.hour_series,
            _ => &self.day_series,
        };
        series
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Devuelve la evolución desglosada por método HTTP para la unidad solicitada.
    pub fn get_method_evolution(&self, unit: &str) -> Vec<(String, Vec<MethodBucket>)> {
        let max_size = match unit {
            "minute" => 60,
            "hour" => 24,
            _ => 31,
        };
        let mut result: Vec<(String, Vec<MethodBucket>)> = self
            .method_series
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(method, series)| {
                let mut s = series.clone();
                if s.len() > max_size {
                    s.drain(..s.len() - max_size);
                }
                (method.clone(), s)
            })
            .collect();
        result.sort_by(|a, b| {
            let a_total: u64 = a.1.iter().map(|b| b.count).sum();
            let b_total: u64 = b.1.iter().map(|b| b.count).sum();
            b_total.cmp(&a_total)
        });
        result
    }
}

impl Default for StatsCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::blocklist_source::MODE_LOG_ONLY;

    /// Los hits de blocklist se acumulan por modo, independientes de los totales
    /// generales de peticiones, y el top de fuentes los desglosa por `source_id`.
    #[test]
    fn blocklist_hits_are_counted_by_mode_and_source() {
        let stats = StatsCollector::new();
        stats.record_blocklist_hit(1, MODE_ENFORCE);
        stats.record_blocklist_hit(1, MODE_ENFORCE);
        stats.record_blocklist_hit(2, MODE_LOG_ONLY);

        assert_eq!(stats.get_blocklist_hits_enforce(), 2);
        assert_eq!(stats.get_blocklist_hits_log_only(), 1);
        assert_eq!(
            stats.get_total_blocked(),
            0,
            "un hit de blocklist no es un bloqueo general hasta que el WAF lo registre"
        );

        let top = stats.get_blocklist_top_sources();
        assert_eq!(top, vec![(1, 2), (2, 1)], "el top va de mayor a menor");
    }
}
