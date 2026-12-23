//! # Endpoints de fuentes de blocklist (feeds comunitarios)
//!
//! CRUD de las fuentes que alimentan la capa de reputación de IP, más el refresco
//! manual de una fuente y la inspección paginada de sus entradas. Todo el router
//! vive bajo `/api/v1/blocklist-sources` y está protegido por el middleware JWT
//! `require_auth` (montado en `main.rs` sobre el grupo protegido).
//!
//! Cualquier cambio de configuración que afecte al matcheo —`mode`, `enabled`,
//! alta o borrado— refresca la instantánea en memoria antes de responder, para que
//! el WAF vea el estado nuevo sin reiniciar. El refresco de la instantánea es
//! best-effort: si falla se registra un `warn!` y la respuesta es la del cambio ya
//! persistido, que es la fuente de verdad.

use crate::blocklist_fetch;
use crate::models::error::AppError;
use crate::models::{
    ApiResponse, AppState, BlocklistEntry, BlocklistSource, Data, NewBlocklistSource,
    UpdateBlocklistSource,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing,
};
use serde::Deserialize;
use std::sync::Arc;
use tracing::{debug, warn};

/// Límite por defecto del listado de entradas de una fuente.
const DEFAULT_ENTRIES_LIMIT: i64 = 100;
/// Límite máximo del listado de entradas de una fuente.
const MAX_ENTRIES_LIMIT: i64 = 1000;

pub fn blocklist_source_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", routing::get(list_handler))
        .route("/", routing::post(create_handler))
        .route("/{id}", routing::get(read_one_handler))
        .route("/{id}", routing::put(update_handler))
        .route("/{id}", routing::delete(delete_handler))
        .route("/{id}/refresh", routing::post(refresh_handler))
        .route("/{id}/entries", routing::get(entries_handler))
}

/// Refresca la instantánea en memoria tras un cambio de configuración.
///
/// Es best-effort: un fallo no invalida el cambio ya persistido, pero se registra
/// para que no pase desapercibido.
async fn refresh_store(app_state: &AppState) {
    if let Err(e) = app_state.blocklist.store.refresh(&app_state.pool).await {
        warn!("no se pudo refrescar la instantánea de blocklists: {e}");
    }
}

/// Crea una fuente de blocklist.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si la configuración no valida, y
/// [`AppError::Conflict`] —`409`— si el nombre ya existe.
pub async fn create_handler(
    State(app_state): State<Arc<AppState>>,
    Json(body): Json<NewBlocklistSource>,
) -> Result<impl IntoResponse, AppError> {
    debug!("BlocklistSource create: {body:?}");
    let created = BlocklistSource::create(&app_state.pool, body).await?;
    Ok(ApiResponse::new(
        StatusCode::CREATED,
        "Blocklist source created",
        Data::Some(serde_json::to_value(created)?),
    ))
}

/// Lista todas las fuentes con su estado.
///
/// # Errors
///
/// Devuelve un error de base de datos si la consulta falla.
pub async fn list_handler(
    State(app_state): State<Arc<AppState>>,
) -> Result<impl IntoResponse, AppError> {
    let sources = BlocklistSource::read_all(&app_state.pool).await?;
    debug!("Blocklist sources: {}", sources.len());
    Ok(ApiResponse::new(
        StatusCode::OK,
        "Blocklist sources",
        Data::Some(serde_json::to_value(sources)?),
    ))
}

/// Lee una fuente por su id.
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] —`404`— si la fuente no existe.
pub async fn read_one_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    let source = BlocklistSource::read(&app_state.pool, id).await?;
    Ok(ApiResponse::new(
        StatusCode::OK,
        "Blocklist source",
        Data::Some(serde_json::to_value(source)?),
    ))
}

/// El cuerpo editable de una fuente. El `id` viaja en la ruta, no aquí.
#[derive(Debug, Deserialize)]
pub struct UpdateBlocklistSourceBody {
    pub name: Option<String>,
    pub url: Option<String>,
    pub format: Option<String>,
    pub mode: Option<String>,
    pub enabled: Option<bool>,
    pub refresh_interval_secs: Option<i64>,
}

/// Edita la configuración de una fuente (nunca sus entradas).
///
/// Un cambio de `mode`/`enabled` refresca la instantánea antes de responder, de
/// modo que el WAF aplica el modo nuevo sin reiniciar.
///
/// Si la **URL cambió**, se dispara un refresco inline (como el `refresh` endpoint):
/// la respuesta es el estado posterior del refresco exitoso, o `status=failed` +
/// `last_error` si falló (degradación segura, consistente con `refresh` manual).
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] si la fuente no existe,
/// [`AppError::InvalidInput`] si algún campo presente no valida y
/// [`AppError::Conflict`] si el nombre nuevo lo tiene otra fuente.
pub async fn update_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateBlocklistSourceBody>,
) -> Result<impl IntoResponse, AppError> {
    debug!("BlocklistSource update: {id}");

    // Read current URL before update, so we can detect if it changed.
    let current_url = {
        let source = BlocklistSource::read(&app_state.pool, id).await?;
        source.url.clone()
    };

    // Detect URL change: check if URL was present in the request body before move.
    let url_was_provided = body.url.is_some();

    let updated = BlocklistSource::update(
        &app_state.pool,
        UpdateBlocklistSource {
            id,
            name: body.name,
            url: body.url,
            format: body.format,
            mode: body.mode,
            enabled: body.enabled,
            refresh_interval_secs: body.refresh_interval_secs,
        },
    )
    .await?;

    // Refine URL change detection: only if URL actually changed (not just present).
    let url_changed = url_was_provided && updated.url != current_url;

    if url_changed {
        // Trigger refresh inline. If it fails, return 200 with status failed/last_error
        // (safe degradation, consistent with refresh manual endpoint).
        let refreshed = blocklist_fetch::refresh_source(&app_state, id).await?;
        let message = if refreshed.status == crate::models::blocklist_source::STATUS_FAILED {
            "Blocklist source updated and refreshed (refresh failed); keeping the last good snapshot"
        } else {
            "Blocklist source updated and refreshed"
        };
        return Ok(ApiResponse::new(
            StatusCode::OK,
            message,
            Data::Some(serde_json::to_value(refreshed)?),
        ));
    }

    // No URL change: just refresh the store snapshot.
    refresh_store(&app_state).await;
    Ok(ApiResponse::new(
        StatusCode::OK,
        "Blocklist source updated",
        Data::Some(serde_json::to_value(updated)?),
    ))
}

/// Borra una fuente; sus entradas caen por `ON DELETE CASCADE`.
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] si la fuente no existe.
pub async fn delete_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    debug!("BlocklistSource delete: {id}");
    let deleted = BlocklistSource::delete(&app_state.pool, id).await?;
    refresh_store(&app_state).await;
    Ok(ApiResponse::new(
        StatusCode::OK,
        "Blocklist source deleted",
        Data::Some(serde_json::to_value(deleted)?),
    ))
}

/// Refresca una fuente de forma inmediata y síncrona.
///
/// Responde `200` con el estado resultante. Un feed que falla **no** es un error
/// HTTP: la fuente vuelve con `status=failed` y `last_error`, y la última data
/// buena sigue activa —el operador ve el motivo en el payload—. Sólo la ausencia
/// de la fuente (`404`) o un fallo de base de datos viajan como error.
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] si la fuente no existe y un error de base de
/// datos si el refresco no puede persistir su resultado.
pub async fn refresh_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    debug!("BlocklistSource refresh: {id}");
    let refreshed = blocklist_fetch::refresh_source(&app_state, id).await?;
    let message = if refreshed.status == crate::models::blocklist_source::STATUS_FAILED {
        "Blocklist source refresh failed; keeping the last good snapshot"
    } else {
        "Blocklist source refreshed"
    };
    Ok(ApiResponse::new(
        StatusCode::OK,
        message,
        Data::Some(serde_json::to_value(refreshed)?),
    ))
}

/// Parámetros de paginación del listado de entradas.
#[derive(Debug, Deserialize)]
pub struct EntriesParams {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Lista una página de las entradas de una fuente, para inspección.
///
/// # Errors
///
/// Devuelve [`AppError::NotFound`] si la fuente no existe.
pub async fn entries_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(params): Query<EntriesParams>,
) -> Result<impl IntoResponse, AppError> {
    // La existencia se comprueba primero: sin ella, una fuente inexistente
    // devolvería un listado vacío, que es indistinguible de una fuente sin
    // entradas.
    let source = BlocklistSource::read(&app_state.pool, id).await?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_ENTRIES_LIMIT)
        .clamp(1, MAX_ENTRIES_LIMIT);
    let offset = params.offset.unwrap_or(0).max(0);
    let entries = BlocklistEntry::read_paged(&app_state.pool, id, limit, offset).await?;
    let total = BlocklistEntry::count(&app_state.pool, id).await?;

    let payload = serde_json::json!({
        "source_id": source.id,
        "source_name": source.name,
        "total": total,
        "limit": limit,
        "offset": offset,
        "entries": entries,
    });
    Ok(ApiResponse::new(
        StatusCode::OK,
        "Blocklist entries",
        Data::Some(payload),
    ))
}
