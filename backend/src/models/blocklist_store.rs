//! # Instantánea en memoria de las blocklists
//!
//! [`BlocklistStore`] mantiene `source_id → { nombre, modo, redes compiladas }`
//! para el camino caliente del WAF: el matcheo de una IP contra los feeds no toca
//! la base de datos ni hace I/O —consulta esta instantánea—, que se carga al
//! arranque ([`BlocklistStore::load`]) y se refresca tras cada sincronización
//! ([`BlocklistStore::refresh`]).
//!
//! ## Sólo fuentes habilitadas
//!
//! La instantánea trae **exclusivamente** las fuentes con `enabled = 1`; una
//! fuente deshabilitada conserva sus entradas en la base de datos pero no
//! matchea. El join es `LEFT JOIN`: una fuente habilitada sin entradas aparece con
//! cero redes, que es el estado honesto tras un refresco que no trajo nada.
//!
//! ## Prioridad entre fuentes
//!
//! Varias fuentes pueden contener la misma IP. El matcheo devuelve **una** sola,
//! elegida así: primero `enforce` sobre `log_only` —una denegación no puede
//! degradarse a un simple registro porque otra fuente también matchee— y, a
//! igualdad de modo, la de `source_id` menor. Es un orden total, determinista y
//! estable, que no depende del orden del `HashMap`.
//!
//! ## Coste
//!
//! El escaneo es **lineal** sobre las redes compiladas: para feeds típicos
//! (miles de redes) entra de sobra en el presupuesto del `ForwardAuth`, y no hay
//! I/O por petición. Si un feed creciera hasta las decenas de miles de entradas,
//! el siguiente paso sería un trie/radix; queda anotado como extensión futura, no
//! como deuda silenciosa.
//!
//! ## Concurrencia
//!
//! `RwLock` sobre el mapa: lecturas concurrentes y refrescos exclusivos. El
//! refresco lee la base de datos **fuera** del lock y sólo lo sostiene para el
//! intercambio, que es un `Arc` nuevo por fuente —los lectores que ya tienen una
//! instantánea la conservan entera—. Ningún `MutexGuard`/`RwLockGuard` sobrevive
//! a un `.await`.

use ipnetwork::IpNetwork;
use sqlx::{Error, Row, SqlitePool, query};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use tracing::warn;

use crate::models::blocklist_source::MODE_ENFORCE;

/// La instantánea de **una** fuente: su nombre, su modo y sus redes compiladas.
#[derive(Debug)]
pub struct BlocklistSourceSnapshot {
    pub source_id: i64,
    pub source_name: String,
    pub mode: String,
    pub networks: Vec<IpNetwork>,
}

/// El resultado de un matcheo: la fuente que contiene la IP y cómo decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlocklistMatch {
    pub source_id: i64,
    pub source_name: String,
    pub mode: String,
}

/// La instantánea en memoria de las blocklists habilitadas.
pub struct BlocklistStore {
    inner: RwLock<HashMap<i64, Arc<BlocklistSourceSnapshot>>>,
}

impl BlocklistStore {
    /// Construye un store desde un mapa `source_id → instantánea`.
    ///
    /// # Panics
    ///
    /// No panics.
    #[must_use]
    fn from_snapshots(map: HashMap<i64, BlocklistSourceSnapshot>) -> Self {
        let wrapped = map.into_iter().map(|(id, s)| (id, Arc::new(s))).collect();
        Self {
            inner: RwLock::new(wrapped),
        }
    }

    /// Construye un store vacío: ninguna fuente matchea.
    #[must_use]
    pub fn empty() -> Self {
        Self::from_snapshots(HashMap::new())
    }

    /// Carga la instantánea completa desde la base de datos.
    ///
    /// Una entrada que no parsee como red se **omite** con un `warn!` que la
    /// nombra, en vez de tumbar la carga: el `CHECK` de la escritura debería
    /// hacerla imposible, y una fuente con una entrada irresoluble es preferible a
    /// un servidor que no arranca (fallo seguro, igual que en [`crate::models::IpListStore`]).
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn load(pool: &SqlitePool) -> Result<Self, Error> {
        let rows = query(
            "SELECT s.id AS source_id, s.name AS source_name, s.mode AS mode, \
                    e.network AS network \
             FROM blocklist_sources s \
             LEFT JOIN blocklist_entries e ON e.source_id = s.id \
             WHERE s.enabled = 1 \
             ORDER BY s.id ASC, e.id ASC",
        )
        .fetch_all(pool)
        .await?;

        let mut snapshots: HashMap<i64, BlocklistSourceSnapshot> = HashMap::new();
        for row in &rows {
            let source_id: i64 = row.get("source_id");
            let snapshot = snapshots
                .entry(source_id)
                .or_insert_with(|| BlocklistSourceSnapshot {
                    source_id,
                    source_name: row.get("source_name"),
                    mode: row.get("mode"),
                    networks: Vec::new(),
                });
            let Some(network) = row.try_get::<Option<String>, _>("network").ok().flatten() else {
                continue;
            };
            match network.parse::<IpNetwork>() {
                Ok(parsed) => snapshot.networks.push(parsed),
                Err(error) => {
                    warn!(
                        source_id,
                        network = %network,
                        "entrada de blocklist omitida en la carga: no es una red: {error}"
                    );
                },
            }
        }
        Ok(Self::from_snapshots(snapshots))
    }

    /// Refresca la instantánea desde la base de datos, intercambiándola de golpe.
    ///
    /// Si la carga falla, el store **conserva** la instantánea anterior: la
    /// degradación segura del diseño. Se invoca tras cada sincronización y tras
    /// cualquier cambio de configuración que afecte al matcheo (`mode`,
    /// `enabled`, alta o borrado).
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la carga falla —en cuyo caso el store
    /// no se toca—.
    pub async fn refresh(&self, pool: &SqlitePool) -> Result<(), Error> {
        // La lectura ocurre **fuera** del lock: ningún guard sobrevive a un `.await`.
        let fresh = Self::load(pool).await?;
        let loaded = fresh
            .inner
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut guard = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = loaded;
        drop(guard);
        Ok(())
    }

    /// Devuelve la instantánea de una fuente, o `None` si no está habilitada.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`, porque el dato
    /// que guarda no puede quedar a medias.
    #[must_use]
    #[allow(dead_code)] // usado por los tests del store; el camino caliente usa `is_blocked`
    pub fn get(&self, source_id: i64) -> Option<Arc<BlocklistSourceSnapshot>> {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(&source_id).map(Arc::clone)
    }

    /// Nombre de una fuente **habilitada**, si está en la instantánea.
    ///
    /// Lo usa el dashboard para poner nombre a los contadores, que guardan ids.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`.
    #[must_use]
    pub fn source_name(&self, source_id: i64) -> Option<String> {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(&source_id).map(|s| s.source_name.clone())
    }

    /// Cuenta las fuentes habilitadas de la instantánea.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`.
    #[must_use]
    pub fn source_count(&self) -> usize {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.len()
    }

    /// Busca `ip` en la instantánea y devuelve la fuente ganadora.
    ///
    /// La prioridad es `enforce` sobre `log_only` y, a igualdad de modo, el
    /// `source_id` menor —ver la documentación del módulo—. Sin match, `None`.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`.
    #[must_use]
    pub fn is_blocked(&self, ip: IpAddr) -> Option<BlocklistMatch> {
        // Snapshot the Arcs under a short-lived read lock, then scan outside the
        // lock. This matches the doc contract (no lock held during the scan).
        let snapshots: Vec<Arc<BlocklistSourceSnapshot>> = {
            let guard = self
                .inner
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let result = guard.values().map(Arc::clone).collect::<Vec<_>>();
            drop(guard);
            result
        };

        let mut winner: Option<Arc<BlocklistSourceSnapshot>> = None;
        for snapshot in snapshots {
            if !snapshot.networks.iter().any(|network| network.contains(ip)) {
                continue;
            }
            let wins = winner
                .as_ref()
                .is_none_or(|current| candidate_wings(&snapshot, current));
            if wins {
                winner = Some(snapshot);
            }
        }

        winner.map(|snapshot| BlocklistMatch {
            source_id: snapshot.source_id,
            source_name: snapshot.source_name.clone(),
            mode: snapshot.mode.clone(),
        })
    }
}

/// Indica si la instantánea `candidate` gana sobre `current`: `enforce` manda
/// sobre `log_only`, y a igualdad de modo la de `source_id` menor.
fn candidate_wings(candidate: &BlocklistSourceSnapshot, current: &BlocklistSourceSnapshot) -> bool {
    let candidate_enforces = candidate.mode == MODE_ENFORCE;
    let current_enforces = current.mode == MODE_ENFORCE;
    match (candidate_enforces, current_enforces) {
        (true, false) => true,
        (false, true) => false,
        _ => candidate.source_id < current.source_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::blocklist_entry::bulk_replace;
    use crate::models::blocklist_source::{
        BlocklistSource, MODE_LOG_ONLY, NewBlocklistSource, UpdateBlocklistSource,
    };
    use std::str::FromStr;

    fn source(name: &str, mode: &str) -> NewBlocklistSource {
        NewBlocklistSource {
            name: name.to_string(),
            url: format!("https://x.test/{name}.txt"),
            format: None,
            mode: Some(mode.to_string()),
            enabled: None,
            refresh_interval_secs: None,
        }
    }

    /// Crea una fuente con sus entradas y devuelve su id.
    async fn seed(pool: &SqlitePool, name: &str, mode: &str, networks: &[&str]) -> i64 {
        let created = BlocklistSource::create(pool, source(name, mode))
            .await
            .expect("crear la fuente");
        bulk_replace(
            pool,
            created.id,
            &networks
                .iter()
                .map(|n| (*n).to_string())
                .collect::<Vec<_>>(),
        )
        .await
        .expect("cargar entradas");
        created.id
    }

    fn ip(text: &str) -> IpAddr {
        IpAddr::from_str(text).expect("ip válida")
    }

    /// La carga agrupa las entradas por fuente y trae sólo las habilitadas.
    #[tokio::test]
    async fn load_groups_enabled_sources_only() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let enabled = seed(&pool, "firehol", MODE_ENFORCE, &["1.2.3.0/24", "5.6.7.8"]).await;
        let disabled = seed(&pool, "spamhaus", MODE_LOG_ONLY, &["9.9.9.9"]).await;
        BlocklistSource::update(
            &pool,
            UpdateBlocklistSource {
                id: disabled,
                name: None,
                url: None,
                format: None,
                mode: None,
                enabled: Some(false),
                refresh_interval_secs: None,
            },
        )
        .await
        .expect("deshabilitar la fuente");

        let store = BlocklistStore::load(&pool).await.expect("cargar el store");
        assert_eq!(store.source_count(), 1, "sólo la fuente habilitada entra");
        let snapshot = store.get(enabled).expect("la fuente habilitada está");
        assert_eq!(snapshot.source_name, "firehol");
        assert_eq!(snapshot.mode, MODE_ENFORCE);
        assert_eq!(snapshot.networks.len(), 2);
        assert!(store.get(disabled).is_none(), "la deshabilitada no matchea");
    }

    /// Una entrada irresoluble se omite en la carga y el resto se conserva.
    #[tokio::test]
    async fn load_skips_unparseable_entries() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(&pool, "firehol", MODE_ENFORCE, &["1.2.3.0/24"]).await;
        // Se cuela una fila imposible para la escritura de la API: simula datos de
        // una versión anterior o de una consola.
        sqlx::query("INSERT INTO blocklist_entries (source_id, network) VALUES (?, ?)")
            .bind(id)
            .bind("no-es-una-red")
            .execute(&pool)
            .await
            .expect("sembrar la fila inválida");

        let store = BlocklistStore::load(&pool).await.expect("cargar el store");
        assert_eq!(
            store.get(id).expect("la fuente está").networks.len(),
            1,
            "la entrada inválida se omite, el resto se conserva"
        );
        assert_eq!(
            store.is_blocked(ip("1.2.3.9")).map(|m| m.source_id),
            Some(id)
        );
    }

    /// El matcheo encuentra IPs IPv4 e IPv6 dentro de su red.
    #[tokio::test]
    async fn is_blocked_matches_ipv4_and_ipv6() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(
            &pool,
            "firehol",
            MODE_ENFORCE,
            &["1.2.3.0/24", "2001:db8::/32"],
        )
        .await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");

        assert_eq!(
            store.is_blocked(ip("1.2.3.45")).map(|m| m.source_id),
            Some(id)
        );
        assert_eq!(
            store.is_blocked(ip("2001:db8::dead")).map(|m| m.source_id),
            Some(id)
        );
        assert!(
            store.is_blocked(ip("8.8.8.8")).is_none(),
            "una IP fuera de toda red no matchea"
        );
    }

    /// El matcheo devuelve el **modo** de la fuente, que es lo que decide el WAF.
    #[tokio::test]
    async fn is_blocked_reports_the_source_mode() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(&pool, "spamhaus", MODE_LOG_ONLY, &["1.2.3.45"]).await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");

        let matched = store.is_blocked(ip("1.2.3.45")).expect("debe matchear");
        assert_eq!(matched.source_id, id);
        assert_eq!(matched.source_name, "spamhaus");
        assert_eq!(matched.mode, MODE_LOG_ONLY);
    }

    /// Con varias fuentes matcheando la misma IP, gana `enforce` —una denegación
    /// no se degrada a registro porque otra fuente también contenga la IP— y, a
    /// igualdad de modo, el `source_id` menor.
    #[tokio::test]
    async fn enforce_wins_and_ties_break_by_source_id() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let log_only_first = seed(&pool, "aaa-log", MODE_LOG_ONLY, &["1.2.3.0/24"]).await;
        let log_only_second = seed(&pool, "bbb-log", MODE_LOG_ONLY, &["1.2.3.0/24"]).await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");
        assert_eq!(
            store.is_blocked(ip("1.2.3.45")).map(|m| m.source_id),
            Some(log_only_first.min(log_only_second)),
            "a igualdad de modo gana el id menor"
        );

        let enforce_last = seed(&pool, "zzz-enforce", MODE_ENFORCE, &["1.2.3.0/24"]).await;
        store.refresh(&pool).await.expect("refrescar el store");
        assert_eq!(
            store.is_blocked(ip("1.2.3.45")).map(|m| m.source_id),
            Some(enforce_last),
            "`enforce` gana sobre `log_only`, aunque tenga un id mayor"
        );
    }

    /// El refresco ve las entradas nuevas y deshabilita las fuentes apagadas.
    #[tokio::test]
    async fn refresh_reflects_db_changes() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(&pool, "firehol", MODE_ENFORCE, &["1.2.3.0/24"]).await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");

        bulk_replace(&pool, id, &["203.0.113.0/24".to_string()])
            .await
            .expect("reemplazar las entradas");
        store.refresh(&pool).await.expect("refrescar el store");
        assert!(
            store.is_blocked(ip("1.2.3.45")).is_none(),
            "la red retirada ya no matchea"
        );
        assert_eq!(
            store.is_blocked(ip("203.0.113.9")).map(|m| m.source_id),
            Some(id)
        );

        BlocklistSource::update(
            &pool,
            UpdateBlocklistSource {
                id,
                name: None,
                url: None,
                format: None,
                mode: None,
                enabled: Some(false),
                refresh_interval_secs: None,
            },
        )
        .await
        .expect("deshabilitar");
        store.refresh(&pool).await.expect("refrescar el store");
        assert!(
            store.is_blocked(ip("203.0.113.9")).is_none(),
            "una fuente deshabilitada deja de matchear"
        );
    }

    /// El refresco intercambia la instantánea de golpe: los `Arc` ya repartidos
    /// conservan el estado anterior.
    #[tokio::test]
    async fn refresh_swaps_snapshot_atomically() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(&pool, "firehol", MODE_ENFORCE, &["1.2.3.0/24"]).await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");
        let before = store.get(id).expect("instantánea anterior");

        bulk_replace(
            &pool,
            id,
            &["1.2.3.0/24".to_string(), "1.2.3.0/16".to_string()],
        )
        .await
        .expect("reemplazar las entradas");
        store.refresh(&pool).await.expect("refrescar el store");
        let after = store.get(id).expect("instantánea nueva");

        assert_eq!(
            after.networks.len(),
            2,
            "la nueva trae el conjunto completo"
        );
        assert_eq!(before.networks.len(), 1, "la anterior no se muta in situ");
        assert!(
            !Arc::ptr_eq(&before, &after),
            "el refresco intercambia el `Arc`, no lo muta"
        );
    }

    /// Si la lectura de la base de datos falla, el store conserva la instantánea
    /// anterior en vez de vaciarse (degradación segura).
    #[tokio::test]
    async fn refresh_keeps_previous_snapshot_on_db_error() {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let id = seed(&pool, "firehol", MODE_ENFORCE, &["1.2.3.0/24"]).await;
        let store = BlocklistStore::load(&pool).await.expect("cargar el store");
        let before = store.get(id).expect("instantánea anterior");

        sqlx::query("DROP TABLE blocklist_entries")
            .execute(&pool)
            .await
            .expect("romper el esquema");

        assert!(
            store.refresh(&pool).await.is_err(),
            "un refresco contra un esquema roto debe fallar"
        );
        assert_eq!(
            store.is_blocked(ip("1.2.3.45")).map(|m| m.source_id),
            Some(id),
            "la última instantánea buena sigue operando"
        );
        assert!(
            Arc::ptr_eq(&before, &store.get(id).expect("instantánea tras el fallo")),
            "la instantánea anterior queda intacta"
        );
    }
}
