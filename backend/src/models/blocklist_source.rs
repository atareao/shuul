//! # Fuentes de blocklist (feeds comunitarios de reputación de IP)
//!
//! Configuración y estado de los feeds de IPs maliciosas: [`BlocklistSource`] y
//! su CRUD sobre la tabla `blocklist_sources` (alta, listado, lectura, edición y
//! borrado), más las marcas de sincronización que escribe cada refresco.
//!
//! A diferencia de las listas de IPs curadas por el usuario ([`crate::models::IpList`]),
//! una fuente es **auto-sincronizada**: guarda la URL de la que se descarga el
//! feed, su cadencia, su modo de decisión (`enforce` bloquea, `log_only` sólo
//! registra) y el resultado de la última sincronización.
//!
//! ## Estado derivado
//!
//! El `status` que expone la API **no** se persiste: se deriva de `last_error` y
//! `last_success_at`. Persistirlo sería un segundo origen de verdad que podría
//! desincronizarse de esas columnas; derivarlo lo hace imposible.
//!
//! | `last_error` | `last_success_at` | `status` |
//! |---|---|---|
//! | `NULL` | `NULL` | `unknown` (nunca sincronizada) |
//! | `NULL` | marca | `healthy` (última sincronización correcta) |
//! | mensaje | se conserva la marca anterior | `failed` |
//!
//! ## Validación
//!
//! El nombre es un *slug* único (`[A-Za-z0-9._-]`, no vacío, acotado), la URL
//! tiene que ser `http`/`https` con autoridad, el modo ha de ser `enforce` o
//! `log_only`, el formato —`plain_cidr` en la v1— y la cadencia no puede bajar de
//! [`MIN_REFRESH_INTERVAL_SECS`]. La validación ocurre **antes** de tocar la base
//! de datos, de modo que una entrada inválida no persiste nada.

use crate::models::error::AppError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Error, Row, SqlitePool, query, sqlite::SqliteRow};

/// Modo que bloquea: la IP de la fuente responde `403`.
pub const MODE_ENFORCE: &str = "enforce";
/// Modo que sólo registra: la IP de la fuente se audita y se deja pasar (`200`).
pub const MODE_LOG_ONLY: &str = "log_only";

/// Único formato soportado en la v1: texto plano, una red por línea.
pub const FORMAT_PLAIN_CIDR: &str = "plain_cidr";

/// Cadencia por defecto de un feed: media hora.
pub const DEFAULT_REFRESH_INTERVAL_SECS: i64 = 1800;

/// Cadencia mínima aceptada, para que un intervalo absurdo —0 o negativo— no
/// convierta el scheduler en un bucle de descargas.
pub const MIN_REFRESH_INTERVAL_SECS: i64 = 10;

/// Longitud máxima del nombre de una fuente.
pub const MAX_NAME_LEN: usize = 64;

/// Nunca se ha sincronizado.
pub const STATUS_UNKNOWN: &str = "unknown";
/// La última sincronización fue correcta.
pub const STATUS_HEALTHY: &str = "healthy";
/// Hay un error de sincronización vigente.
pub const STATUS_FAILED: &str = "failed";

/// Una fuente de blocklist persistida, con su estado derivado.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BlocklistSource {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub format: String,
    pub mode: String,
    pub enabled: bool,
    pub refresh_interval_secs: i64,
    pub last_refresh_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub entry_count: i64,
    pub etag: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// `unknown` / `healthy` / `failed`, derivado en [`BlocklistSource::from_row`].
    pub status: String,
}

/// Datos necesarios para crear una fuente. Los campos opcionales toman su
/// valor por defecto (`format` → `plain_cidr`, `mode` → `enforce`, `enabled` →
/// `true`, `refresh_interval_secs` → 1800).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NewBlocklistSource {
    pub name: String,
    pub url: String,
    pub format: Option<String>,
    pub mode: Option<String>,
    pub enabled: Option<bool>,
    pub refresh_interval_secs: Option<i64>,
}

/// Edición parcial de una fuente: `None` significa «no tocar».
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdateBlocklistSource {
    pub id: i64,
    pub name: Option<String>,
    pub url: Option<String>,
    pub format: Option<String>,
    pub mode: Option<String>,
    pub enabled: Option<bool>,
    pub refresh_interval_secs: Option<i64>,
}

/// Deriva el `status` a partir de las marcas de sincronización.
#[must_use]
pub fn derived_status(
    last_error: Option<&String>,
    last_success_at: Option<&DateTime<Utc>>,
) -> String {
    if last_error.is_some() {
        STATUS_FAILED.to_string()
    } else if last_success_at.is_some() {
        STATUS_HEALTHY.to_string()
    } else {
        STATUS_UNKNOWN.to_string()
    }
}

/// Valida el nombre de una fuente: *slug* no vacío.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] —`400`— si el nombre está vacío, excede
/// [`MAX_NAME_LEN`] o contiene algo distinto de `[A-Za-z0-9._-]`.
fn validate_name(name: &str) -> Result<String, AppError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(
            "el nombre de la fuente no puede estar vacío".to_string(),
        ));
    }
    if trimmed.chars().count() > MAX_NAME_LEN {
        return Err(AppError::InvalidInput(format!(
            "el nombre de la fuente no puede superar los {MAX_NAME_LEN} caracteres"
        )));
    }
    let valid = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        return Err(AppError::InvalidInput(format!(
            "el nombre «{trimmed}» sólo admite letras, dígitos, punto, guión y guión bajo"
        )));
    }
    Ok(trimmed.to_string())
}

/// Valida la URL de una fuente: `http`/`https` y con autoridad.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si la URL no parsea, no usa `http`/`https`
/// o no tiene host. Sin host no hay a qué conectarse, y con otro esquema el
/// parser de `reqwest` fallaría más tarde con un mensaje peor.
fn validate_url(url: &str) -> Result<String, AppError> {
    let trimmed = url.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| AppError::InvalidInput(format!("la URL «{trimmed}» no es válida: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidInput(format!(
            "la URL «{trimmed}» debe usar el esquema http o https"
        )));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(AppError::InvalidInput(format!(
            "la URL «{trimmed}» no tiene host"
        )));
    }
    Ok(trimmed.to_string())
}

/// Valida el modo de decisión.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si el modo no es `enforce` ni `log_only`.
fn validate_mode(mode: &str) -> Result<String, AppError> {
    match mode {
        MODE_ENFORCE | MODE_LOG_ONLY => Ok(mode.to_string()),
        other => Err(AppError::InvalidInput(format!(
            "modo «{other}» no válido: se espera '{MODE_ENFORCE}' o '{MODE_LOG_ONLY}'"
        ))),
    }
}

/// Valida el formato del feed (sólo `plain_cidr` en la v1).
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si el formato no está soportado.
fn validate_format(format: &str) -> Result<String, AppError> {
    if format == FORMAT_PLAIN_CIDR {
        Ok(format.to_string())
    } else {
        Err(AppError::InvalidInput(format!(
            "formato «{format}» no soportado: se espera '{FORMAT_PLAIN_CIDR}'"
        )))
    }
}

/// Valida la cadencia de refresco.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si la cadencia es menor que
/// [`MIN_REFRESH_INTERVAL_SECS`].
fn validate_interval(secs: i64) -> Result<i64, AppError> {
    if secs < MIN_REFRESH_INTERVAL_SECS {
        return Err(AppError::InvalidInput(format!(
            "el intervalo de refresco no puede ser menor que {MIN_REFRESH_INTERVAL_SECS} segundos"
        )));
    }
    Ok(secs)
}

impl BlocklistSource {
    /// Construye una fuente desde su fila, derivando el `status`.
    fn from_row(row: &SqliteRow) -> Self {
        let last_refresh_at = row.get("last_refresh_at");
        let last_success_at: Option<DateTime<Utc>> = row.get("last_success_at");
        let last_error: Option<String> = row.get("last_error");
        let status = derived_status(last_error.as_ref(), last_success_at.as_ref());
        Self {
            id: row.get("id"),
            name: row.get("name"),
            url: row.get("url"),
            format: row.get("format"),
            mode: row.get("mode"),
            enabled: row.get("enabled"),
            refresh_interval_secs: row.get("refresh_interval_secs"),
            last_refresh_at,
            last_success_at,
            last_error,
            entry_count: row.get("entry_count"),
            etag: row.get("etag"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
            status,
        }
    }

    /// Lista todas las fuentes, ordenadas por nombre.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn read_all(pool: &SqlitePool) -> Result<Vec<Self>, Error> {
        let rows = query("SELECT * FROM blocklist_sources ORDER BY name ASC")
            .fetch_all(pool)
            .await?;
        Ok(rows.iter().map(Self::from_row).collect())
    }

    /// Lista las fuentes habilitadas: las que el scheduler debe considerar.
    ///
    /// # Errors
    ///
    /// Devuelve un error de base de datos si la consulta falla.
    pub async fn read_all_enabled(pool: &SqlitePool) -> Result<Vec<Self>, Error> {
        let rows = query("SELECT * FROM blocklist_sources WHERE enabled = 1 ORDER BY id ASC")
            .fetch_all(pool)
            .await?;
        Ok(rows.iter().map(Self::from_row).collect())
    }

    /// Lee una fuente por su id.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::NotFound`] —`404`— si la fuente no existe, y un error
    /// de base de datos si la consulta falla.
    pub async fn read(pool: &SqlitePool, id: i64) -> Result<Self, AppError> {
        let row = query("SELECT * FROM blocklist_sources WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("no existe la fuente de blocklist #{id}")))?;
        Ok(Self::from_row(&row))
    }

    /// Crea una fuente tras validar su configuración.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::InvalidInput`] si algún campo no valida y
    /// [`AppError::Conflict`] —`409`— si ya existe una fuente con ese nombre, y un
    /// error de base de datos si la escritura falla.
    pub async fn create(pool: &SqlitePool, source: NewBlocklistSource) -> Result<Self, AppError> {
        let name = validate_name(&source.name)?;
        let url = validate_url(&source.url)?;
        let format = validate_format(source.format.as_deref().unwrap_or(FORMAT_PLAIN_CIDR))?;
        let mode = validate_mode(source.mode.as_deref().unwrap_or(MODE_ENFORCE))?;
        let enabled = source.enabled.unwrap_or(true);
        let interval = validate_interval(
            source
                .refresh_interval_secs
                .unwrap_or(DEFAULT_REFRESH_INTERVAL_SECS),
        )?;

        let clash: Option<(i64,)> = query("SELECT id FROM blocklist_sources WHERE name = ?")
            .bind(&name)
            .map(|row: SqliteRow| (row.get("id"),))
            .fetch_optional(pool)
            .await?;
        if clash.is_some() {
            return Err(AppError::Conflict(format!(
                "ya existe una fuente de blocklist llamada «{name}»"
            )));
        }

        let now = Utc::now();
        let row = query(
            "INSERT INTO blocklist_sources \
             (name, url, format, mode, enabled, refresh_interval_secs, entry_count, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?) RETURNING *",
        )
        .bind(&name)
        .bind(&url)
        .bind(&format)
        .bind(&mode)
        .bind(enabled)
        .bind(interval)
        .bind(now)
        .bind(now)
        .fetch_one(pool)
        .await?;
        Ok(Self::from_row(&row))
    }

    /// Edita la configuración de una fuente (nunca sus entradas).
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::NotFound`] si la fuente no existe,
    /// [`AppError::InvalidInput`] si algún campo presente no valida y
    /// [`AppError::Conflict`] si el nombre nuevo lo tiene otra fuente.
    pub async fn update(
        pool: &SqlitePool,
        source: UpdateBlocklistSource,
    ) -> Result<Self, AppError> {
        let current = Self::read(pool, source.id).await?;
        let current_name = current.name.clone();
        let current_url = current.url.clone();
        let current_format = current.format.clone();
        let current_mode = current.mode.clone();
        let current_enabled = current.enabled;
        let current_interval = current.refresh_interval_secs;

        let name = source
            .name
            .as_deref()
            .map(validate_name)
            .transpose()?
            .unwrap_or_else(|| current_name.clone());
        let url = source
            .url
            .as_deref()
            .map(validate_url)
            .transpose()?
            .unwrap_or(current_url);
        let format = source
            .format
            .as_deref()
            .map(validate_format)
            .transpose()?
            .unwrap_or(current_format);
        let mode = source
            .mode
            .as_deref()
            .map(validate_mode)
            .transpose()?
            .unwrap_or(current_mode);
        let interval = source
            .refresh_interval_secs
            .map(validate_interval)
            .transpose()?
            .unwrap_or(current_interval);

        if name != current_name {
            let clash: Option<(i64,)> =
                query("SELECT id FROM blocklist_sources WHERE name = ? AND id <> ?")
                    .bind(&name)
                    .bind(source.id)
                    .map(|row: SqliteRow| (row.get("id"),))
                    .fetch_optional(pool)
                    .await?;
            if clash.is_some() {
                return Err(AppError::Conflict(format!(
                    "ya existe una fuente de blocklist llamada «{name}»"
                )));
            }
        }

        let row = query(
            "UPDATE blocklist_sources SET name = ?, url = ?, format = ?, mode = ?, enabled = ?, \
             refresh_interval_secs = ?, updated_at = ? WHERE id = ? RETURNING *",
        )
        .bind(&name)
        .bind(&url)
        .bind(&format)
        .bind(&mode)
        .bind(source.enabled.unwrap_or(current_enabled))
        .bind(interval)
        .bind(Utc::now())
        .bind(source.id)
        .fetch_one(pool)
        .await?;
        Ok(Self::from_row(&row))
    }

    /// Borra una fuente; sus entradas caen por `ON DELETE CASCADE`.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::NotFound`] si la fuente no existe y un error de base
    /// de datos si el borrado falla.
    pub async fn delete(pool: &SqlitePool, id: i64) -> Result<Self, AppError> {
        let row = query("DELETE FROM blocklist_sources WHERE id = ? RETURNING *")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("no existe la fuente de blocklist #{id}")))?;
        Ok(Self::from_row(&row))
    }

    /// Marca una sincronización correcta: entradas nuevas, sin error vigente.
    ///
    /// `last_success_at` se actualiza y `last_error` se limpia; `entry_count` pasa
    /// a ser el total recién cargado.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::NotFound`] si la fuente desapareció durante el
    /// refresco y un error de base de datos si la escritura falla.
    pub async fn mark_refresh_success(
        pool: &SqlitePool,
        id: i64,
        entry_count: i64,
    ) -> Result<Self, AppError> {
        let now = Utc::now();
        let row = query(
            "UPDATE blocklist_sources SET entry_count = ?, last_refresh_at = ?, \
             last_success_at = ?, last_error = NULL, updated_at = ? WHERE id = ? RETURNING *",
        )
        .bind(entry_count)
        .bind(now)
        .bind(now)
        .bind(now)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("no existe la fuente de blocklist #{id}")))?;
        Ok(Self::from_row(&row))
    }

    /// Marca un fallo de sincronización conservando la instantánea anterior.
    ///
    /// `last_success_at` **no** se toca: es la marca de la última sincronización
    /// buena, y el `status` derivado —`failed`, porque `last_error` queda puesto—
    /// convive con ella.
    ///
    /// # Errors
    ///
    /// Devuelve [`AppError::NotFound`] si la fuente desapareció durante el
    /// refresco y un error de base de datos si la escritura falla.
    pub async fn mark_refresh_failure(
        pool: &SqlitePool,
        id: i64,
        error: &str,
    ) -> Result<Self, AppError> {
        let now = Utc::now();
        let row = query(
            "UPDATE blocklist_sources SET last_refresh_at = ?, last_error = ?, updated_at = ? \
             WHERE id = ? RETURNING *",
        )
        .bind(now)
        .bind(error)
        .bind(now)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("no existe la fuente de blocklist #{id}")))?;
        Ok(Self::from_row(&row))
    }

    /// Indica si la fuente toca refrescarse a la hora `now`.
    ///
    /// Nunca sincronizada → sí. En otro caso, cuando `now` alcanza
    /// `last_refresh_at + refresh_interval_secs`. La comparación se hace en Rust,
    /// no en SQL: la marca de tiempo se persiste en el formato de `chrono` y
    /// confiar en `datetime()` de `SQLite` para reinterpretarla sería frágil.
    #[must_use]
    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        self.last_refresh_at
            .is_none_or(|last| now >= last + chrono::Duration::seconds(self.refresh_interval_secs))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sqlx::migrate::Migrator;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::path::Path;
    use std::str::FromStr;

    /// Pool `SQLite` en memoria con el esquema de producción aplicado.
    pub(crate) async fn migrated_pool() -> SqlitePool {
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

    fn new_source(name: &str, url: &str) -> NewBlocklistSource {
        NewBlocklistSource {
            name: name.to_string(),
            url: url.to_string(),
            format: None,
            mode: None,
            enabled: None,
            refresh_interval_secs: None,
        }
    }

    /// Los valores por defecto del esquema y del modelo coinciden: `plain_cidr`,
    /// `enforce`, habilitada, 1800 s, cero entradas y `status=unknown`.
    #[tokio::test]
    async fn create_applies_defaults() {
        let pool = migrated_pool().await;
        let created = BlocklistSource::create(&pool, new_source("firehol", "https://x.test/f.txt"))
            .await
            .expect("crear la fuente");
        assert_eq!(created.format, FORMAT_PLAIN_CIDR);
        assert_eq!(created.mode, MODE_ENFORCE);
        assert!(created.enabled);
        assert_eq!(created.refresh_interval_secs, DEFAULT_REFRESH_INTERVAL_SECS);
        assert_eq!(created.entry_count, 0);
        assert_eq!(created.status, STATUS_UNKNOWN);
        assert!(created.last_refresh_at.is_none());
        assert!(created.last_success_at.is_none());
    }

    /// Un nombre duplicado se rechaza con `409` (`Conflict`).
    #[tokio::test]
    async fn duplicate_name_is_a_conflict() {
        let pool = migrated_pool().await;
        BlocklistSource::create(&pool, new_source("firehol", "https://x.test/a.txt"))
            .await
            .expect("primera alta");
        let error = BlocklistSource::create(&pool, new_source("firehol", "https://x.test/b.txt"))
            .await
            .err();
        assert!(
            matches!(error, Some(AppError::Conflict(_))),
            "un nombre duplicado debe dar conflicto; error: {error:?}"
        );
    }

    /// Nombre, URL, modo y cadencia inválidos se rechazan con `400`.
    #[tokio::test]
    async fn invalid_fields_are_rejected() {
        let pool = migrated_pool().await;
        let cases: Vec<(&str, &str)> = vec![
            ("", "https://x.test/f.txt"),
            ("con espacios", "https://x.test/f.txt"),
            ("ok", "ftp://x.test/f.txt"),
            ("ok", "no-es-una-url"),
        ];
        for (name, url) in cases {
            let error = BlocklistSource::create(&pool, new_source(name, url))
                .await
                .err();
            assert!(
                matches!(error, Some(AppError::InvalidInput(_))),
                "«{name}»/«{url}» debe rechazarse; error: {error:?}"
            );
        }

        let bad_mode = BlocklistSource::create(
            &pool,
            NewBlocklistSource {
                mode: Some("bloquear".to_string()),
                ..new_source("ok", "https://x.test/f.txt")
            },
        )
        .await
        .err();
        assert!(matches!(bad_mode, Some(AppError::InvalidInput(_))));

        let bad_interval = BlocklistSource::create(
            &pool,
            NewBlocklistSource {
                refresh_interval_secs: Some(0),
                ..new_source("ok", "https://x.test/f.txt")
            },
        )
        .await
        .err();
        assert!(matches!(bad_interval, Some(AppError::InvalidInput(_))));
    }

    /// Una fuente inexistente da `404` al leer y al borrar.
    #[tokio::test]
    async fn missing_source_is_not_found() {
        let pool = migrated_pool().await;
        assert!(matches!(
            BlocklistSource::read(&pool, 42).await.err(),
            Some(AppError::NotFound(_))
        ));
        assert!(matches!(
            BlocklistSource::delete(&pool, 42).await.err(),
            Some(AppError::NotFound(_))
        ));
    }

    /// Un refresco correcto actualiza `entry_count` y el `status` derivado; uno
    /// fallido deja `failed` **conservando** `last_success_at`.
    #[tokio::test]
    async fn refresh_marks_drive_the_derived_status() {
        let pool = migrated_pool().await;
        let created = BlocklistSource::create(&pool, new_source("firehol", "https://x.test/f.txt"))
            .await
            .expect("crear la fuente");

        let ok = BlocklistSource::mark_refresh_success(&pool, created.id, 3)
            .await
            .expect("marcar éxito");
        assert_eq!(ok.status, STATUS_HEALTHY);
        assert_eq!(ok.entry_count, 3);
        let success_at = ok.last_success_at.expect("marca de éxito");

        let failed = BlocklistSource::mark_refresh_failure(&pool, created.id, "timeout de 15 s")
            .await
            .expect("marcar fallo");
        assert_eq!(failed.status, STATUS_FAILED);
        assert_eq!(failed.last_error.as_deref(), Some("timeout de 15 s"));
        assert_eq!(
            failed.last_success_at,
            Some(success_at),
            "el fallo no puede borrar la marca de la última sincronización buena"
        );
        assert_eq!(
            failed.entry_count, 3,
            "un fallo conserva las entradas anteriores"
        );
    }

    /// El modo y el `enabled` se editan; el nombre sigue siendo único.
    #[tokio::test]
    async fn update_changes_configuration() {
        let pool = migrated_pool().await;
        let created = BlocklistSource::create(&pool, new_source("firehol", "https://x.test/f.txt"))
            .await
            .expect("crear la fuente");
        BlocklistSource::create(&pool, new_source("spamhaus", "https://x.test/s.txt"))
            .await
            .expect("segunda fuente");

        let updated = BlocklistSource::update(
            &pool,
            UpdateBlocklistSource {
                id: created.id,
                name: None,
                url: None,
                format: None,
                mode: Some(MODE_LOG_ONLY.to_string()),
                enabled: Some(false),
                refresh_interval_secs: Some(60),
            },
        )
        .await
        .expect("editar");
        assert_eq!(updated.mode, MODE_LOG_ONLY);
        assert!(!updated.enabled);
        assert_eq!(updated.refresh_interval_secs, 60);

        let clash = BlocklistSource::update(
            &pool,
            UpdateBlocklistSource {
                id: created.id,
                name: Some("spamhaus".to_string()),
                url: None,
                format: None,
                mode: None,
                enabled: None,
                refresh_interval_secs: None,
            },
        )
        .await
        .err();
        assert!(matches!(clash, Some(AppError::Conflict(_))));
    }

    /// Una fuente nunca sincronizada está *due*; una recién sincronizada, no,
    /// hasta que pasa su intervalo.
    #[tokio::test]
    async fn due_follows_the_refresh_interval() {
        let pool = migrated_pool().await;
        let created = BlocklistSource::create(
            &pool,
            NewBlocklistSource {
                refresh_interval_secs: Some(60),
                ..new_source("firehol", "https://x.test/f.txt")
            },
        )
        .await
        .expect("crear la fuente");
        let now = Utc::now();
        assert!(created.is_due(now), "nunca sincronizada debe estar due");

        let synced = BlocklistSource::mark_refresh_success(&pool, created.id, 1)
            .await
            .expect("marcar éxito");
        assert!(!synced.is_due(now), "recién sincronizada no debe estar due");
        assert!(
            synced.is_due(now + chrono::Duration::seconds(61)),
            "pasado el intervalo debe estar due"
        );
    }

    /// El borrado se lleva las entradas por `ON DELETE CASCADE`.
    #[tokio::test]
    async fn delete_cascades_entries() {
        let pool = migrated_pool().await;
        let created = BlocklistSource::create(&pool, new_source("firehol", "https://x.test/f.txt"))
            .await
            .expect("crear la fuente");
        crate::models::blocklist_entry::bulk_replace(
            &pool,
            created.id,
            &["10.0.0.0/8".to_string()],
        )
        .await
        .expect("cargar entradas");

        BlocklistSource::delete(&pool, created.id)
            .await
            .expect("borrar");

        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM blocklist_entries")
            .fetch_one(&pool)
            .await
            .expect("contar entradas");
        assert_eq!(count, 0, "el borrado de la fuente borra sus entradas");
    }
}
