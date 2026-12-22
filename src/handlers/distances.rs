use axum::{
    extract::{Path, State},
    http::header::AUTHORIZATION,
    http::HeaderMap,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    auth::{require_admin, RequireAuth},
    cycle8::{GateLinkInsert, ObservationInsert, TRUSTED_SCOUT_PERMISSION},
    error::{ApiError, ApiResult},
    live::reload_solved_index,
    solver::normalize_subject,
    AppState,
};

#[derive(Debug, Deserialize)]
pub struct DistanceObservationInput {
    pub observer_system_id: u32,
    pub target_system_id: u32,
    pub target_name: Option<String>,
    pub distance_ly: f64,
    pub jumps: Option<i32>,
    pub via: Option<Value>,
    pub character: Option<String>,
    pub source: Option<String>,
    pub source_observation_id: Option<String>,
    pub observed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GateLinkInput {
    pub from_system_id: u32,
    pub to_system_id: u32,
    pub character: Option<String>,
    pub source: Option<String>,
    pub source_observation_id: Option<String>,
    pub observed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct IngestDistancesRequest {
    pub observations: Vec<DistanceObservationInput>,
    #[serde(default)]
    pub gate_links: Vec<GateLinkInput>,
}

#[derive(Debug, Deserialize)]
pub struct OrientationRequest {
    pub mirror_flipped: Option<bool>,
    pub orient_json: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct TrustedScoutRequest {
    pub subject: String,
    pub label: Option<String>,
}

pub async fn ingest_observations(
    RequireAuth(user): RequireAuth,
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(payload): Json<IngestDistancesRequest>,
) -> ApiResult<Json<Value>> {
    if payload.observations.is_empty() && payload.gate_links.is_empty() {
        return Err(ApiError::InvalidInput(
            "observations or gate_links must be a non-empty array".to_string(),
        ));
    }
    if payload.observations.len() > 5000 {
        return Err(ApiError::InvalidInput(
            "observation batch exceeds maximum of 5000 items".to_string(),
        ));
    }

    let submitted_by = user.eth_address.clone();
    let mut observations = Vec::new();
    for (index, obs) in payload.observations.iter().enumerate() {
        if obs.observer_system_id == obs.target_system_id {
            return Err(ApiError::InvalidInput(format!(
                "observations[{index}] observer and target must differ"
            )));
        }
        if !obs.distance_ly.is_finite() || obs.distance_ly < 0.0 {
            return Err(ApiError::InvalidInput(format!(
                "observations[{index}].distance_ly must be a non-negative number"
            )));
        }
        observations.push(ObservationInsert {
            observer_system_id: obs.observer_system_id,
            target_system_id: obs.target_system_id,
            target_name: obs.target_name.clone(),
            distance_ly: obs.distance_ly,
            jumps: obs.jumps,
            via_json: obs.via.as_ref().map(|v| v.to_string()),
            submitted_by: submitted_by.clone(),
            character: obs.character.clone(),
            source: obs.source.clone(),
            source_observation_id: obs.source_observation_id.clone(),
            observed_at: obs.observed_at.clone(),
        });
    }

    let gate_links = payload
        .gate_links
        .iter()
        .map(|link| GateLinkInsert {
            from_system_id: link.from_system_id,
            to_system_id: link.to_system_id,
            submitted_by: submitted_by.clone(),
            character: link.character.clone(),
            source: link.source.clone(),
            source_observation_id: link.source_observation_id.clone(),
            observed_at: link.observed_at.clone(),
        })
        .collect::<Vec<_>>();

    let token = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if !token.is_empty()
        && state
            .sso_client
            .check_user_permission(&user.eth_address, TRUSTED_SCOUT_PERMISSION, token)
            .await
            .unwrap_or(false)
    {
        let _ = state
            .database
            .add_trusted_scout(&user.eth_address, Some("sso-trusted"), "sso")
            .await;
    }

    let cycle = state
        .database
        .active_cycle_id()
        .await
        .map_err(ApiError::InternalError)?;
    let (accepted, gates) = state
        .database
        .insert_distance_batch(cycle, &observations, &gate_links)
        .await
        .map_err(ApiError::InternalError)?;

    state.solve_worker.notify();

    Ok(Json(json!({
        "accepted": accepted,
        "gate_links": gates,
        "submitted_by": submitted_by,
        "cycle": cycle
    })))
}

pub async fn trigger_solve(
    RequireAuth(_user): RequireAuth,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    state.solve_worker.trigger_now();
    Ok(Json(json!({ "status": "queued" })))
}

pub async fn distances_status(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let status = state
        .database
        .latest_solve_status()
        .await
        .map_err(ApiError::InternalError)?;
    Ok(Json(status))
}

pub async fn system_position(
    Path(id): Path<u32>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    match state
        .database
        .solved_position(id)
        .await
        .map_err(ApiError::InternalError)?
    {
        Some(value) => Ok(Json(value)),
        None => Err(ApiError::SystemNotFound(id.to_string())),
    }
}

pub async fn unplaced_systems(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let systems = state
        .database
        .list_unplaced_systems()
        .await
        .map_err(ApiError::InternalError)?;
    Ok(Json(json!({ "systems": systems, "total": systems.len() })))
}

pub async fn distance_conflicts(
    RequireAuth(_user): RequireAuth,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let conflicts = state
        .database
        .list_conflicts()
        .await
        .map_err(ApiError::InternalError)?;
    Ok(Json(json!({ "conflicts": conflicts, "total": conflicts.len() })))
}

pub async fn set_orientation(
    RequireAuth(_user): RequireAuth,
    Path(id): Path<i64>,
    State(state): State<AppState>,
    Json(payload): Json<OrientationRequest>,
) -> ApiResult<Json<Value>> {
    let orient = payload.orient_json.map(|v| v.to_string());
    state
        .database
        .set_cycle_orientation(id, payload.mirror_flipped, orient)
        .await
        .map_err(ApiError::InternalError)?;
    state.solve_worker.trigger_now();
    let _ = reload_solved_index(&state).await;
    Ok(Json(json!({ "cycle": id, "updated": true })))
}

pub async fn list_trusted_scouts(
    RequireAuth(user): RequireAuth,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let scouts = state
        .database
        .list_trusted_scouts()
        .await
        .map_err(ApiError::InternalError)?;
    Ok(Json(json!({ "trusted_scouts": scouts, "total": scouts.len() })))
}

pub async fn add_trusted_scout(
    RequireAuth(user): RequireAuth,
    State(state): State<AppState>,
    Json(payload): Json<TrustedScoutRequest>,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let subject = normalize_subject(&payload.subject);
    if subject.is_empty() {
        return Err(ApiError::InvalidInput(
            "subject must be a non-empty eth address or JWT subject".to_string(),
        ));
    }
    state
        .database
        .add_trusted_scout(&subject, payload.label.as_deref(), &user.eth_address)
        .await
        .map_err(ApiError::InternalError)?;
    state.solve_worker.trigger_now();
    Ok(Json(json!({ "subject": subject, "added": true })))
}

pub async fn remove_trusted_scout(
    RequireAuth(user): RequireAuth,
    Path(subject): Path<String>,
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    require_admin(&user)?;
    let removed = state
        .database
        .remove_trusted_scout(&subject)
        .await
        .map_err(ApiError::InternalError)?;
    if !removed {
        return Err(ApiError::InvalidInput(format!(
            "trusted scout '{}' was not found in the database",
            normalize_subject(&subject)
        )));
    }
    state.solve_worker.trigger_now();
    Ok(Json(json!({ "subject": normalize_subject(&subject), "removed": true })))
}
