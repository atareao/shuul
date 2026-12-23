//! # Entradas de blocklist (redes CIDR sincronizadas)
//!
//! Persistencia de las redes que trae un feed: [`BlocklistEntry`], la escritura
//! *bulk* que sustituye el conjunto entero de una fuente
//! ([`bulk_replace`]) y las lecturas paginadas que sirven el endpoint de
//! inspección.
//!
//! Cada entrada es una red **canonizada** (`192.168.1.100` → `192.168.1.100/32`),
//! igual que en las listas curadas. Lo que no parsea como red se rechaza —la
//! escritura bulk no persiste la cadena original ni acepta basura—, y la
//! deduplicación es doble: en memoria aquí y como `UNIQUE(source_id, network)` en
//! el esquema.

use crate::models::error::AppError;
use ipnetwork::IpNetwork;
use serde::{Deserialize, Serialize};
use sqlx::{Error, Row, SqlitePool, query, sqlite::SqliteRow};
use std::collections::HashSet;

/// Una red perteneciente a una fuente de blocklist.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BlocklistEntry {
    pub id: i64,
    pub source_id: i64,
    /// La red en notación CIDR canonizada.
    pub network: String,
}

impl BlocklistEntry {
    fn from_row(row: &SqliteRow) -> Self {
        Self {
            id: row.get("id"),
            source_id: row.get("source_id"),
            network: row.get("network"),
        }
    }

    /// Lee una página de entradas de una fuente, en orden de alta.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn read_paged(
        pool: &SqlitePool,
        source_id: i64,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Self>, Error> {
        let rows = query(
            "SELECT * FROM blocklist_entries WHERE source_id = ? ORDER BY id ASC LIMIT ? OFFSET ?",
        )
        .bind(source_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await?;
        Ok(rows.iter().map(Self::from_row).collect())
    }

    /// Cuenta las entradas de una fuente.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn count(pool: &SqlitePool, source_id: i64) -> Result<i64, Error> {
        let (total,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM blocklist_entries WHERE source_id = ?")
                .bind(source_id)
                .fetch_one(pool)
                .await?;
        Ok(total)
    }
}

/// Canoniza y deduplica una lista de redes.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si algún elemento —ya recortado— no es una
/// dirección ni un rango CIDR.
fn canonicalize(networks: &[String]) -> Result<Vec<String>, AppError> {
    let mut seen = HashSet::with_capacity(networks.len());
    let mut canonical = Vec::with_capacity(networks.len());
    for network in networks {
        let trimmed = network.trim();
        let parsed = trimmed.parse::<IpNetwork>().map_err(|error| {
            AppError::InvalidInput(format!(
                "la entrada «{trimmed}» no es una dirección ni un rango CIDR: {error}"
            ))
        })?;
        let rendered = parsed.to_string();
        if seen.insert(rendered.clone()) {
            canonical.push(rendered);
        }
    }
    Ok(canonical)
}

/// Sustituye el conjunto entero de entradas de una fuente en **una sola
/// transacción**: borra las antiguas, inserta las nuevas y devuelve cuántas
/// quedaron.
///
/// El `DELETE` va dentro de la misma transacción que los `INSERT`: nadie observa
/// a la fuente sin entradas, ni siquiera un lector que llegue a mitad de camino.
/// La deduplicación ya la hizo [`canonicalize`], pero `INSERT OR IGNORE` la
/// defiende también contra el `UNIQUE(source_id, network)` del esquema.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si alguna entrada no es una red, y un error
/// de base de datos si la transacción falla.
pub async fn bulk_replace(
    pool: &SqlitePool,
    source_id: i64,
    networks: &[String],
) -> Result<i64, AppError> {
    let canonical = canonicalize(networks)?;

    let mut tx = pool.begin().await?;
    query("DELETE FROM blocklist_entries WHERE source_id = ?")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;

    let mut inserted: i64 = 0;
    for network in &canonical {
        let result =
            query("INSERT OR IGNORE INTO blocklist_entries (source_id, network) VALUES (?, ?)")
                .bind(source_id)
                .bind(network)
                .execute(&mut *tx)
                .await?;
        inserted =
            inserted.saturating_add(i64::try_from(result.rows_affected()).unwrap_or(i64::MAX));
    }
    tx.commit().await?;
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::blocklist_source::{BlocklistSource, NewBlocklistSource};

    async fn pool_with_source() -> (SqlitePool, i64) {
        let pool = crate::models::blocklist_source::tests::migrated_pool().await;
        let created = BlocklistSource::create(
            &pool,
            NewBlocklistSource {
                name: "firehol".to_string(),
                url: "https://x.test/f.txt".to_string(),
                format: None,
                mode: None,
                enabled: None,
                refresh_interval_secs: None,
            },
        )
        .await
        .expect("crear la fuente");
        (pool, created.id)
    }

    /// La escritura bulk canoniza (`/32` para una IP suelta) y deduplica.
    #[tokio::test]
    async fn bulk_replace_canonicalizes_and_dedupes() {
        let (pool, source_id) = pool_with_source().await;
        let inserted = bulk_replace(
            &pool,
            source_id,
            &[
                "10.0.0.0/8".to_string(),
                "192.168.1.100".to_string(),
                "192.168.1.100/32".to_string(),
                "2001:db8::1".to_string(),
            ],
        )
        .await
        .expect("escribir las entradas");

        assert_eq!(inserted, 3, "la IP suelta y su /32 son la misma entrada");
        let entries = BlocklistEntry::read_paged(&pool, source_id, 100, 0)
            .await
            .expect("leer las entradas");
        let networks: Vec<&str> = entries.iter().map(|e| e.network.as_str()).collect();
        assert_eq!(
            networks,
            vec!["10.0.0.0/8", "192.168.1.100/32", "2001:db8::1/128"]
        );
        assert_eq!(
            BlocklistEntry::count(&pool, source_id)
                .await
                .expect("contar"),
            3
        );
    }

    /// Una entrada que no es una red se rechaza y no se persiste nada.
    #[tokio::test]
    async fn bulk_replace_rejects_garbage_without_persisting() {
        let (pool, source_id) = pool_with_source().await;
        bulk_replace(&pool, source_id, &["10.0.0.0/8".to_string()])
            .await
            .expect("primera carga");

        let error = bulk_replace(
            &pool,
            source_id,
            &["10.0.0.0/8".to_string(), "no-es-una-red".to_string()],
        )
        .await
        .err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "una entrada que no es red debe rechazarse; error: {error:?}"
        );
        assert_eq!(
            BlocklistEntry::count(&pool, source_id)
                .await
                .expect("contar"),
            1,
            "un rechazo no puede tocar las entradas anteriores"
        );
    }

    /// La escritura bulk reemplaza el conjunto: lo que estaba y no vuelve,
    /// desaparece.
    #[tokio::test]
    async fn bulk_replace_swaps_the_whole_set() {
        let (pool, source_id) = pool_with_source().await;
        bulk_replace(&pool, source_id, &["10.0.0.0/8".to_string()])
            .await
            .expect("primera carga");
        let inserted = bulk_replace(&pool, source_id, &["203.0.113.0/24".to_string()])
            .await
            .expect("segunda carga");

        assert_eq!(inserted, 1);
        let entries = BlocklistEntry::read_paged(&pool, source_id, 100, 0)
            .await
            .expect("leer las entradas");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].network, "203.0.113.0/24");
    }
}
