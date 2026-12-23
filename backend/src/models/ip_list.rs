//! # Listas de IPs gestionadas por la app.
//!
//! El módulo tiene dos piezas:
//!
//! - [`IpList`] y sus hermanos de entrada ([`NewIpList`], [`UpdateIpList`]) más el
//!   CRUD sobre las tablas `ip_lists` / `ip_list_entries`: alta, listado, lectura,
//!   edición (incluidas sus entradas), borrado y renombrado con **cascada** sobre
//!   `rule_conditions.pattern` de las condiciones `@ipMatchF`.
//! - [`IpListStore`], la **instantánea en memoria** `nombre → conjunto de redes`
//!   que el matcheo `@ipMatchF` consulta al compilar una condición. Se carga al
//!   arranque ([`IpListStore::load`]) y se refresca tras cada mutación
//!   ([`IpListStore::refresh`]).
//!
//! Cada entrada de una lista es una dirección o un rango CIDR; se **canoniza** al
//! escribirla (`192.168.1.100` → `192.168.1.100/32`), igual que hace `@ipMatch`.
//! El nombre de la lista es único y no vacío, y es la referencia que persisten las
//! condiciones (`rule_conditions.pattern`).

use crate::models::error::AppError;
use chrono::{DateTime, Utc};
use ipnetwork::IpNetwork;
use serde::{Deserialize, Serialize};
use sqlx::{Error, Row, SqlitePool, query, sqlite::SqliteRow};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tracing::warn;

/// Una lista de IPs persistida, con sus entradas ya canonizadas.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct IpList {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// Las redes de la lista en notación CIDR canonizada, en el orden de alta.
    pub entries: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Datos necesarios para crear una lista de IPs.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NewIpList {
    pub name: String,
    pub description: Option<String>,
    pub entries: Vec<String>,
}

/// Datos para editar una lista de IPs existente.
///
/// Todos los campos salvo `id` son opcionales para permitir la edición parcial:
/// ausente significa «no tocar». Un `name` presente renombra la lista y **cascada**
/// sobre las condiciones `@ipMatchF` que la referencian; unas `entries` presentes
/// **reemplazan** el conjunto entero.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdateIpList {
    pub id: i64,
    pub name: Option<String>,
    pub description: Option<String>,
    pub entries: Option<Vec<String>>,
}

/// Valida el nombre de una lista: no vacío tras recortar.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] —que la API traduce a `400`— si el nombre
/// está vacío o es solo espacios.
fn validate_name(name: &str) -> Result<String, AppError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(
            "el nombre de la lista no puede estar vacío".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Canoniza las entradas de una lista: cada elemento, recortado, debe parsear
/// como dirección o rango CIDR.
///
/// `ipnetwork` añade la máscara completa cuando el elemento no la trae, así que
/// `192.168.1.100` se almacena como `192.168.1.100/32` y `10.0.0.0/8` tal cual.
/// Se **rechaza** la lista entera si algún elemento no parsea: no se persiste a
/// medias.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si algún elemento, ya recortado, no es una
/// dirección ni un rango CIDR —incluido el elemento vacío—.
fn canonicalize_entries(entries: &[String]) -> Result<Vec<String>, AppError> {
    let mut canonical = Vec::with_capacity(entries.len());
    for entry in entries {
        let trimmed = entry.trim();
        let network = trimmed.parse::<IpNetwork>().map_err(|error| {
            AppError::InvalidInput(format!(
                "la entrada «{trimmed}» no es una dirección ni un rango CIDR: {error}"
            ))
        })?;
        canonical.push(network.to_string());
    }
    Ok(canonical)
}

impl IpList {
    /// Construye una lista desde su fila de `ip_lists` y sus entradas.
    fn from_row(row: &SqliteRow, entries: Vec<String>) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            description: row.get("description"),
            entries,
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
        }
    }

    /// Lee las entradas persistidas de una lista, en el orden de alta.
    async fn read_entries(
        conn: &mut sqlx::SqliteConnection,
        ip_list_id: i64,
    ) -> Result<Vec<String>, Error> {
        query("SELECT network FROM ip_list_entries WHERE ip_list_id = ? ORDER BY id ASC")
            .bind(ip_list_id)
            .map(|row: SqliteRow| row.get::<String, _>("network"))
            .fetch_all(&mut *conn)
            .await
    }

    /// Lista todas las listas con sus entradas, ordenadas por nombre.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn read_all(pool: &SqlitePool) -> Result<Vec<Self>, Error> {
        let rows = query("SELECT * FROM ip_lists ORDER BY name ASC")
            .fetch_all(pool)
            .await?;
        let mut lists = Vec::with_capacity(rows.len());
        let mut conn = pool.acquire().await?;
        for row in &rows {
            let id: i64 = row.get("id");
            let entries = Self::read_entries(&mut conn, id).await?;
            lists.push(Self::from_row(row, entries));
        }
        Ok(lists)
    }

    /// Lee una lista por su id.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla o si la lista no
    /// existe.
    pub async fn read(pool: &SqlitePool, id: i64) -> Result<Self, Error> {
        let row = query("SELECT * FROM ip_lists WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await?;
        let mut conn = pool.acquire().await?;
        let entries = Self::read_entries(&mut conn, id).await?;
        Ok(Self::from_row(&row, entries))
    }

    /// Crea una lista y sus entradas en una **misma transacción**.
    ///
    /// Valida el nombre y canoniza las entradas **antes** de tocar la base de
    /// datos, de modo que una entrada inválida no persiste nada. El nombre debe
    /// ser único: un duplicado se rechaza con `400`.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] si el nombre está vacío, si alguna
    /// entrada no es una red o si el nombre ya existe, y un error de base de datos
    /// si la escritura falla.
    pub async fn create(pool: &SqlitePool, list: NewIpList) -> Result<Self, AppError> {
        let name = validate_name(&list.name)?;
        let entries = canonicalize_entries(&list.entries)?;
        let description = list.description.unwrap_or_default();

        let mut tx = pool.begin().await?;
        // El `UNIQUE` del esquema es la garantía de unicidad; la comprobación
        // previa existe para dar un `400` con un mensaje que nombra el nombre, en
        // vez de un error de base de datos genérico.
        let existing: Option<(i64,)> = query("SELECT id FROM ip_lists WHERE name = ?")
            .bind(&name)
            .map(|row: SqliteRow| (row.get("id"),))
            .fetch_optional(&mut *tx)
            .await?;
        if existing.is_some() {
            return Err(AppError::InvalidInput(format!(
                "ya existe una lista de IPs llamada «{name}»"
            )));
        }

        let now = Utc::now();
        let created = query(
            "INSERT INTO ip_lists (name, description, created_at, updated_at) \
             VALUES (?, ?, ?, ?) RETURNING *",
        )
        .bind(&name)
        .bind(&description)
        .bind(now)
        .bind(now)
        .map(|row| Self::from_row(&row, entries.clone()))
        .fetch_one(&mut *tx)
        .await?;

        Self::insert_entries(&mut tx, created.id, &entries).await?;
        tx.commit().await?;
        Ok(created)
    }

    /// Inserta las entradas de una lista sobre una conexión o transacción.
    async fn insert_entries(
        conn: &mut sqlx::SqliteConnection,
        ip_list_id: i64,
        entries: &[String],
    ) -> Result<(), Error> {
        for entry in entries {
            query("INSERT INTO ip_list_entries (ip_list_id, network) VALUES (?, ?)")
                .bind(ip_list_id)
                .bind(entry)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    /// Edita una lista: descripción, entradas y/o **renombrado con cascada**.
    ///
    /// Todo ocurre en una **misma transacción**: si cambia el nombre, se actualiza
    /// `ip_lists.name` y, acto seguido, el `pattern` de las condiciones
    /// `@ipMatchF` que referenciaban el nombre viejo, de modo que ninguna regla
    /// queda apuntando a un nombre inexistente. Unas `entries` presentes
    /// **reemplazan** el conjunto entero; ausentes, no se tocan.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] si el nombre nuevo está vacío, si ya
    /// existe otra lista con ese nombre o si alguna entrada no es una red, y un
    /// error de base de datos si la escritura falla.
    pub async fn update(pool: &SqlitePool, list: UpdateIpList) -> Result<Self, AppError> {
        let new_name = list.name.as_deref().map(validate_name).transpose()?;
        let new_entries = list
            .entries
            .as_ref()
            .map(|entries| canonicalize_entries(entries))
            .transpose()?;

        let mut tx = pool.begin().await?;
        let current = query("SELECT * FROM ip_lists WHERE id = ?")
            .bind(list.id)
            .fetch_one(&mut *tx)
            .await?;
        let current_name: String = current.get("name");

        if let Some(name) = &new_name {
            let clash: Option<(i64,)> = query("SELECT id FROM ip_lists WHERE name = ? AND id <> ?")
                .bind(name)
                .bind(list.id)
                .map(|row: SqliteRow| (row.get("id"),))
                .fetch_optional(&mut *tx)
                .await?;
            if clash.is_some() {
                return Err(AppError::InvalidInput(format!(
                    "ya existe una lista de IPs llamada «{name}»"
                )));
            }
        }

        let now = Utc::now();
        let updated = query(
            "UPDATE ip_lists SET name = ?, description = ?, updated_at = ? \
             WHERE id = ? RETURNING *",
        )
        .bind(new_name.as_deref().unwrap_or(&current_name))
        .bind(
            list.description
                .as_deref()
                .unwrap_or_else(|| current.get::<&str, _>("description")),
        )
        .bind(now)
        .bind(list.id)
        .fetch_one(&mut *tx)
        .await?;

        // D-D: la cascada del renombrado. Solo las condiciones `@ipMatchF` cuyo
        // patrón es el nombre viejo —un `@rx` con el mismo texto no se toca—.
        if let Some(name) = &new_name
            && name != &current_name
        {
            query(
                "UPDATE rule_conditions SET pattern = ? \
                 WHERE operator = '@ipMatchF' AND pattern = ?",
            )
            .bind(name)
            .bind(&current_name)
            .execute(&mut *tx)
            .await?;
        }

        let entries = if let Some(entries) = &new_entries {
            query("DELETE FROM ip_list_entries WHERE ip_list_id = ?")
                .bind(list.id)
                .execute(&mut *tx)
                .await?;
            Self::insert_entries(&mut tx, list.id, entries).await?;
            entries.clone()
        } else {
            Self::read_entries(&mut tx, list.id).await?
        };

        tx.commit().await?;
        Ok(Self::from_row(&updated, entries))
    }

    /// Borra una lista y, en cascada, sus entradas.
    ///
    /// Se **niega** el borrado —`409 Conflict`— si alguna condición `@ipMatchF`
    /// referencia la lista por su nombre: borrarla dejaría esas reglas apuntando a
    /// un nombre inexistente. La comprobación y el `DELETE` van en la **misma
    /// transacción**.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::Conflict`] si la lista está referenciada y un error de
    /// base de datos si el borrado falla.
    pub async fn delete(pool: &SqlitePool, id: i64) -> Result<Self, AppError> {
        let mut tx = pool.begin().await?;
        let row = query("SELECT * FROM ip_lists WHERE id = ?")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let name: String = row.get("name");

        let references: (i64,) = query(
            "SELECT COUNT(*) AS total FROM rule_conditions \
             WHERE operator = '@ipMatchF' AND pattern = ?",
        )
        .bind(&name)
        .map(|row: SqliteRow| (row.get("total"),))
        .fetch_one(&mut *tx)
        .await?;
        if references.0 > 0 {
            return Err(AppError::Conflict(format!(
                "la lista «{name}» está referenciada por {} condición(es) `@ipMatchF` y no se puede borrar",
                references.0
            )));
        }

        let entries = Self::read_entries(&mut tx, id).await?;
        query("DELETE FROM ip_lists WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Self::from_row(&row, entries))
    }
}

/// El store de listas de IPs: la instantánea `nombre → redes` que consulta
/// `@ipMatchF` al compilar una condición.
///
/// Cada lista asocia un **nombre** (texto único, canónico) con un conjunto de
/// redes ya parseadas. El matcheo `@ipMatchF` resuelve su patrón —el nombre—
/// contra las redes de la instantánea.
///
/// El store es `Send + Sync` y se comparte por `&` entre las tareas del
/// servidor: un `RwLock` permite lecturas concurrentes y refrescos exclusivos.
/// El lock **nunca** se sostiene a través de un `.await`: se lee de la base de
/// datos primero y el guard se toma solo para el intercambio.
pub struct IpListStore {
    inner: RwLock<HashMap<String, Arc<Vec<IpNetwork>>>>,
}

impl IpListStore {
    /// Construye un store desde un mapa `nombre → redes`.
    ///
    /// Cada mapa de redes se envuelve en un `Arc` para que el lector pueda
    /// compartirlo sin bloquear el store entero.
    #[must_use]
    pub fn from_networks(map: HashMap<String, Vec<IpNetwork>>) -> Self {
        let wrapped: HashMap<String, Arc<Vec<IpNetwork>>> =
            map.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        Self {
            inner: RwLock::new(wrapped),
        }
    }

    /// Construye un store vacío.
    #[must_use]
    pub fn empty() -> Self {
        Self::from_networks(HashMap::new())
    }

    /// Carga la instantánea completa desde la base de datos.
    ///
    /// Lee `ip_lists` junto con sus entradas en **una sola consulta** y construye
    /// el mapa `nombre → redes`. Una entrada que no parsee como red se **omite**
    /// con un `warn!` que la nombra, en vez de tumbar la carga: el `CHECK` de la
    /// escritura debería hacerla imposible, y una lista con una entrada
    /// irresoluble es preferible a un servidor que no arranca.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn load(pool: &SqlitePool) -> Result<Self, Error> {
        let rows = query(
            "SELECT l.name AS name, e.network AS network \
             FROM ip_lists l \
             LEFT JOIN ip_list_entries e ON e.ip_list_id = l.id \
             ORDER BY l.name ASC, e.id ASC",
        )
        .fetch_all(pool)
        .await?;

        let mut networks: HashMap<String, Vec<IpNetwork>> = HashMap::new();
        for row in &rows {
            let name: String = row.get("name");
            let bucket = networks.entry(name.clone()).or_default();
            let Some(network) = row.try_get::<Option<String>, _>("network").ok().flatten() else {
                continue;
            };
            match network.parse::<IpNetwork>() {
                Ok(parsed) => bucket.push(parsed),
                Err(error) => {
                    warn!(
                        list_name = %name,
                        network = %network,
                        "entrada de lista omitida en la carga: no es una red: {error}"
                    );
                },
            }
        }
        Ok(Self::from_networks(networks))
    }

    /// Refresca la instantánea desde la base de datos.
    ///
    /// Reemplaza el mapa entero de una vez, de modo que ningún lector ve un estado
    /// intermedio. Se invoca tras cada mutación de listas.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la carga falla.
    pub async fn refresh(&self, pool: &SqlitePool) -> Result<(), Error> {
        // La lectura de la base de datos ocurre **fuera** del lock: ningún guard
        // sobrevive a un `.await`.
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

    /// Devuelve las redes de la lista `name`, o `None` si la lista no existe en
    /// la instantánea.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`, porque el dato
    /// que guarda —un mapa de redes— no puede quedar a medias.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<Vec<IpNetwork>>> {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(name).map(Arc::clone)
    }

    /// Indica si la lista `name` existe en la instantánea.
    ///
    /// # Panics
    ///
    /// No panics: un lock envenenado se recupera con `into_inner`, porque el dato
    /// que guarda —un mapa de redes— no puede quedar a medias.
    #[must_use]
    #[allow(dead_code)]
    pub fn contains(&self, name: &str) -> bool {
        let guard = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.contains_key(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::migrate::Migrator;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::path::Path;
    use std::str::FromStr;

    /// Pool `SQLite` en memoria con el esquema de producción aplicado.
    async fn migrated_pool() -> SqlitePool {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .expect("url sqlite válida")
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .expect("pool en memoria");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        Migrator::new(path)
            .await
            .expect("cargar migraciones")
            .run(&pool)
            .await
            .expect("aplicar migraciones");
        pool
    }

    fn new_list(name: &str, entries: &[&str]) -> NewIpList {
        NewIpList {
            name: name.to_string(),
            description: None,
            entries: entries.iter().map(|e| (*e).to_string()).collect(),
        }
    }

    /// Renderiza las redes que el store guarda para `name` en notación
    /// canonizada (`dirección/máscara`), que es lo que verá `@ipMatchF`.
    fn networks_of(store: &IpListStore, name: &str) -> Vec<String> {
        store
            .get(name)
            .expect("la lista debe existir en la instantánea")
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Canoniza la máscara completa y rechaza lo que no es una red.
    #[test]
    fn canonicalize_entries_adds_full_mask_and_rejects_garbage() {
        let canonical =
            canonicalize_entries(&["10.0.0.0/8".to_string(), "192.168.1.100".to_string()])
                .expect("entradas válidas");
        assert_eq!(canonical, vec!["10.0.0.0/8", "192.168.1.100/32"]);

        let error = canonicalize_entries(&["192.168.999.999".to_string()]).err();
        assert!(
            matches!(error, Some(AppError::InvalidInput(_))),
            "una entrada que no es red debe rechazarse; error: {error:?}"
        );
    }

    /// El nombre vacío se rechaza.
    #[test]
    fn validate_name_rejects_blank() {
        assert!(validate_name("   ").is_err());
        assert_eq!(validate_name(" blocklist ").expect("válido"), "blocklist");
    }

    /// El CRUD persiste, canoniza, reemplaza entradas y borra en cascada.
    #[tokio::test]
    async fn crud_round_trip() {
        let pool = migrated_pool().await;

        let created = IpList::create(
            &pool,
            new_list("blocklist", &["10.0.0.0/8", "192.168.1.100"]),
        )
        .await
        .expect("crear la lista");
        assert_eq!(created.entries, vec!["10.0.0.0/8", "192.168.1.100/32"]);

        let read = IpList::read(&pool, created.id)
            .await
            .expect("leer la lista");
        assert_eq!(read.name, "blocklist");
        assert_eq!(read.entries.len(), 2);

        let updated = IpList::update(
            &pool,
            UpdateIpList {
                id: created.id,
                name: None,
                description: None,
                entries: Some(vec!["203.0.113.0/24".to_string()]),
            },
        )
        .await
        .expect("editar las entradas");
        assert_eq!(updated.entries, vec!["203.0.113.0/24"]);

        IpList::delete(&pool, created.id).await.expect("borrar");
        assert!(IpList::read_all(&pool).await.expect("listar").is_empty());
    }

    /// Un nombre duplicado se rechaza con `InvalidInput`.
    #[tokio::test]
    async fn duplicate_name_is_rejected() {
        let pool = migrated_pool().await;
        IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("primera alta");
        let error = IpList::create(&pool, new_list("blocklist", &["192.168.0.0/16"]))
            .await
            .err();
        assert!(matches!(error, Some(AppError::InvalidInput(_))));
    }

    /// Una lista referenciada por una condición `@ipMatchF` no se puede borrar.
    #[tokio::test]
    async fn referenced_list_cannot_be_deleted() {
        let pool = migrated_pool().await;
        let created = IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");
        let rule_id: i64 = sqlx::query_scalar(
            "INSERT INTO rules (name, mode, pipeline, created_at, updated_at) \
             VALUES ('r', 'enforce', 'waf', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z') \
             RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .expect("crear la regla");
        sqlx::query(
            "INSERT INTO rule_conditions (rule_id, position, collection, transformations, operator, pattern) \
             VALUES (?1, 0, 'ip_address', '', '@ipMatchF', 'blocklist')",
        )
        .bind(rule_id)
        .execute(&pool)
        .await
        .expect("sembrar la condición");

        let error = IpList::delete(&pool, created.id).await.err();
        assert!(
            matches!(error, Some(AppError::Conflict(_))),
            "una lista referenciada debe dar conflicto; error: {error:?}"
        );
        assert_eq!(IpList::read_all(&pool).await.expect("listar").len(), 1);
    }

    /// El renombrado cascada sobre `rule_conditions.pattern` de las `@ipMatchF`
    /// y solo de ellas.
    #[tokio::test]
    async fn rename_cascades_only_to_ipmatchf() {
        let pool = migrated_pool().await;
        let created = IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");
        let rule_id: i64 = sqlx::query_scalar(
            "INSERT INTO rules (name, mode, pipeline, created_at, updated_at) \
             VALUES ('r', 'enforce', 'waf', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z') \
             RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .expect("crear la regla");
        sqlx::query(
            "INSERT INTO rule_conditions (rule_id, position, collection, transformations, operator, pattern) \
             VALUES (?1, 0, 'ip_address', '', '@ipMatchF', 'blocklist'), \
                    (?1, 1, 'path',       '', '@rx',       'blocklist')",
        )
        .bind(rule_id)
        .execute(&pool)
        .await
        .expect("sembrar las condiciones");

        IpList::update(
            &pool,
            UpdateIpList {
                id: created.id,
                name: Some("tor_blocklist".to_string()),
                description: None,
                entries: None,
            },
        )
        .await
        .expect("renombrar");

        let ipmatchf: String = sqlx::query_scalar(
            "SELECT pattern FROM rule_conditions WHERE rule_id = ? AND operator = '@ipMatchF'",
        )
        .bind(rule_id)
        .fetch_one(&pool)
        .await
        .expect("patrón @ipMatchF");
        assert_eq!(ipmatchf, "tor_blocklist");

        let rx: String = sqlx::query_scalar(
            "SELECT pattern FROM rule_conditions WHERE rule_id = ? AND operator = '@rx'",
        )
        .bind(rule_id)
        .fetch_one(&pool)
        .await
        .expect("patrón @rx");
        assert_eq!(rx, "blocklist", "solo las `@ipMatchF` se reescriben");
    }

    /// La instantánea se carga desde la base de datos y se refresca tras un
    /// cambio de lista.
    #[tokio::test]
    async fn store_loads_and_refreshes_from_db() {
        let pool = migrated_pool().await;
        let created = IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");

        let store = IpListStore::load(&pool).await.expect("cargar el store");
        assert!(store.contains("blocklist"));
        assert_eq!(
            store.get("blocklist").expect("redes").len(),
            1,
            "la instantánea debe traer las redes de la lista"
        );

        IpList::update(
            &pool,
            UpdateIpList {
                id: created.id,
                name: None,
                description: None,
                entries: Some(vec![
                    "203.0.113.0/24".to_string(),
                    "198.51.100.7".to_string(),
                ]),
            },
        )
        .await
        .expect("editar las entradas");
        store.refresh(&pool).await.expect("refrescar el store");
        assert_eq!(
            store.get("blocklist").expect("redes").len(),
            2,
            "el refresco debe ver las entradas nuevas"
        );

        IpList::delete(&pool, created.id).await.expect("borrar");
        store.refresh(&pool).await.expect("refrescar el store");
        assert!(
            !store.contains("blocklist"),
            "el refresco debe ver la lista borrada"
        );
    }

    /// La carga sobre una base de datos sin listas produce un store vacío.
    #[tokio::test]
    async fn store_load_from_empty_db_is_empty() {
        let pool = migrated_pool().await;
        let store = IpListStore::load(&pool).await.expect("cargar el store");
        assert!(
            !store.contains("blocklist"),
            "una base sin listas no debe exponer ninguna"
        );
        assert!(
            store.get("blocklist").is_none(),
            "una lista inexistente no debe tener redes"
        );
    }

    /// La carga canonicaliza las entradas: IPv4 sin máscara queda en `/32` e
    /// IPv6 en `/128`, mientras que un rango CIDR se conserva tal cual.
    #[tokio::test]
    async fn store_load_canonicalizes_ipv4_and_ipv6_entries() {
        let pool = migrated_pool().await;
        IpList::create(
            &pool,
            new_list(
                "blocklist",
                &[
                    "192.168.1.100",
                    "10.0.0.0/8",
                    "2001:db8::1",
                    "2001:db8::/32",
                ],
            ),
        )
        .await
        .expect("crear la lista");

        let store = IpListStore::load(&pool).await.expect("cargar el store");
        assert_eq!(
            networks_of(&store, "blocklist"),
            vec![
                "192.168.1.100/32",
                "10.0.0.0/8",
                "2001:db8::1/128",
                "2001:db8::/32",
            ],
            "la instantánea debe traer las redes canonizadas"
        );
    }

    /// El refresco intercambia la instantánea de golpe: los `Arc` ya repartidos
    /// conservan el estado anterior y el nuevo se ve completo.
    #[tokio::test]
    async fn refresh_swaps_snapshot_atomically() {
        let pool = migrated_pool().await;
        let created = IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");

        let store = IpListStore::load(&pool).await.expect("cargar el store");
        let before = store.get("blocklist").expect("redes antes");

        IpList::update(
            &pool,
            UpdateIpList {
                id: created.id,
                name: None,
                description: None,
                entries: Some(vec![
                    "203.0.113.0/24".to_string(),
                    "198.51.100.7".to_string(),
                ]),
            },
        )
        .await
        .expect("editar las entradas");

        store.refresh(&pool).await.expect("refrescar el store");
        let after = store.get("blocklist").expect("redes después");

        assert_eq!(
            after.len(),
            2,
            "el refresco debe ver el conjunto nuevo completo, nunca a medias"
        );
        assert_eq!(
            before.len(),
            1,
            "la instantánea anterior no debe mutarse in situ"
        );
        assert!(
            !Arc::ptr_eq(&before, &after),
            "el refresco debe intercambiar el `Arc`, no mutarlo"
        );
    }

    /// El refresco ve las listas borradas en base de datos.
    #[tokio::test]
    async fn refresh_reflects_db_deletion() {
        let pool = migrated_pool().await;
        let created = IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");
        let store = IpListStore::load(&pool).await.expect("cargar el store");
        assert!(store.contains("blocklist"), "la lista debe estar cargada");

        IpList::delete(&pool, created.id)
            .await
            .expect("borrar la lista");
        store.refresh(&pool).await.expect("refrescar el store");

        assert!(
            !store.contains("blocklist"),
            "el refresco debe reflejar el borrado en base de datos"
        );
        assert!(
            store.get("blocklist").is_none(),
            "no deben quedar redes de una lista borrada"
        );
    }

    /// Refrescos concurrentes no corrompen el estado: al final la instantánea
    /// refleja exactamente lo que hay en la base de datos.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_refreshes_keep_state_consistent() {
        let pool = migrated_pool().await;
        IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");
        let store = Arc::new(IpListStore::load(&pool).await.expect("cargar el store"));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let store = Arc::clone(&store);
            let pool = pool.clone();
            handles.push(tokio::spawn(async move { store.refresh(&pool).await }));
        }
        for handle in handles {
            handle
                .await
                .expect("unir la tarea de refresco")
                .expect("refrescar el store");
        }

        assert_eq!(
            networks_of(&store, "blocklist"),
            vec!["10.0.0.0/8"],
            "tras refrescos concurrentes la instantánea debe ser consistente"
        );
    }

    /// Si la lectura de base de datos falla en un refresco, el store conserva la
    /// instantánea anterior en vez de vaciarse (fail-safe).
    #[tokio::test]
    async fn refresh_keeps_previous_snapshot_on_db_error() {
        let pool = migrated_pool().await;
        IpList::create(&pool, new_list("blocklist", &["10.0.0.0/8"]))
            .await
            .expect("crear la lista");
        let store = IpListStore::load(&pool).await.expect("cargar el store");
        let before = store.get("blocklist").expect("redes antes");

        sqlx::query("DROP TABLE ip_list_entries")
            .execute(&pool)
            .await
            .expect("romper el esquema para forzar el error de carga");

        let error = store.refresh(&pool).await.err();
        assert!(
            error.is_some(),
            "un refresco contra un esquema roto debe fallar"
        );
        assert!(
            store.contains("blocklist"),
            "el store debe conservar la instantánea anterior ante un fallo"
        );
        assert!(
            Arc::ptr_eq(
                &before,
                &store.get("blocklist").expect("redes tras el fallo")
            ),
            "la instantánea anterior debe quedar intacta"
        );
    }
}
