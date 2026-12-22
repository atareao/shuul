//! # Endpoints de listas de IPs
//!
//! CRUD de las listas reutilizables que alimentan el operador `@ipMatchF`:
//! alta, listado, lectura por id, edición (descripción, entradas y renombrado) y
//! borrado.
//!
//! Toda mutación refresca la instantánea en memoria ([`AppState::reload_ip_lists`])
//! y recarga la caché de reglas, para que las condiciones `@ipMatchF` tomen las
//! redes nuevas sin reiniciar. El borrado de una lista **referenciada** por alguna
//! condición `@ipMatchF` responde `409 Conflict`.

use crate::models::error::AppError;
use crate::models::{ApiResponse, AppState, Data, IpList, NewIpList, UpdateIpList};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing,
};
use serde::Deserialize;
use std::sync::Arc;
use tracing::debug;

pub fn ip_list_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", routing::get(read_handler))
        .route("/", routing::post(create_handler))
        .route("/{id}", routing::get(read_one_handler))
        .route("/{id}", routing::patch(update_handler))
        .route("/{id}", routing::delete(delete_handler))
}

/// Crea una lista de IPs y refresca la instantánea y la caché de reglas.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si el nombre está vacío, si ya existe o si
/// alguna entrada no es una red.
pub async fn create_handler(
    State(app_state): State<Arc<AppState>>,
    Json(list): Json<NewIpList>,
) -> Result<impl IntoResponse, AppError> {
    debug!("IpList: {:?}", list);
    let created = IpList::create(&app_state.pool, list).await?;
    app_state.reload_ip_lists().await?;
    debug!("IpList created: {:?}", created.id);
    Ok(ApiResponse::new(
        StatusCode::CREATED,
        "IP list created",
        Data::Some(serde_json::to_value(created)?),
    ))
}

/// Lista todas las listas de IPs con sus entradas.
///
/// # Errors
///
/// Devuelve un error de base de datos si la consulta falla.
pub async fn read_handler(
    State(app_state): State<Arc<AppState>>,
) -> Result<impl IntoResponse, AppError> {
    let lists = IpList::read_all(&app_state.pool).await?;
    debug!("IP lists: {}", lists.len());
    Ok(ApiResponse::new(
        StatusCode::OK,
        "IP lists",
        Data::Some(serde_json::to_value(lists)?),
    ))
}

/// Lee una lista por su id.
///
/// # Errors
///
/// Devuelve un error de base de datos si la lista no existe o la consulta falla.
pub async fn read_one_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    let list = IpList::read(&app_state.pool, id).await?;
    Ok(ApiResponse::new(
        StatusCode::OK,
        "IP list",
        Data::Some(serde_json::to_value(list)?),
    ))
}

/// El cuerpo editable de una lista. El `id` viaja en la ruta, no aquí.
#[derive(Debug, Deserialize)]
pub struct UpdateIpListBody {
    pub name: Option<String>,
    pub description: Option<String>,
    pub entries: Option<Vec<String>>,
}

/// Edita una lista y refresca la instantánea y la caché de reglas.
///
/// Un `name` presente renombra la lista y cascada sobre las condiciones
/// `@ipMatchF` que la referencian; unas `entries` presentes reemplazan el conjunto
/// entero.
///
/// # Errors
///
/// Devuelve [`AppError::InvalidInput`] si el nombre nuevo está vacío, si ya existe
/// otra lista con ese nombre o si alguna entrada no es una red.
pub async fn update_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateIpListBody>,
) -> Result<impl IntoResponse, AppError> {
    debug!("IpList update: {id}");
    let updated = IpList::update(
        &app_state.pool,
        UpdateIpList {
            id,
            name: body.name,
            description: body.description,
            entries: body.entries,
        },
    )
    .await?;
    app_state.reload_ip_lists().await?;
    debug!("IpList updated: {}", updated.id);
    Ok(ApiResponse::new(
        StatusCode::OK,
        "IP list updated",
        Data::Some(serde_json::to_value(updated)?),
    ))
}

/// Borra una lista y refresca la instantánea y la caché de reglas.
///
/// # Errors
///
/// Devuelve [`AppError::Conflict`] si alguna condición `@ipMatchF` referencia la
/// lista, y un error de base de datos si el borrado falla.
pub async fn delete_handler(
    State(app_state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AppError> {
    debug!("IpList delete: {id}");
    let deleted = IpList::delete(&app_state.pool, id).await?;
    app_state.reload_ip_lists().await?;
    debug!("IpList deleted: {}", deleted.id);
    Ok(ApiResponse::new(
        StatusCode::OK,
        "IP list deleted",
        Data::Some(serde_json::to_value(deleted)?),
    ))
}
