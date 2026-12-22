use axum::{
    extract::DefaultBodyLimit,
    middleware as axum_middleware,
    routing::{delete, get, post, put},
    Router,
};
use std::sync::Arc;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;
use vultur_sso_api_client::{auth_middleware_generic, VulturSSOClient};

use crate::database::Database;
use crate::handlers::{distances, health, systems, type_names};
use crate::live::{LiveIndexes, SolveWorker};
use crate::middleware;
use crate::models;

#[derive(Clone)]
pub struct AppState {
    pub database: Database,
    pub indexes: Arc<LiveIndexes>,
    pub sso_client: Arc<VulturSSOClient>,
    pub solve_worker: SolveWorker,
}

impl axum::extract::FromRef<AppState> for Arc<VulturSSOClient> {
    fn from_ref(app_state: &AppState) -> Arc<VulturSSOClient> {
        app_state.sso_client.clone()
    }
}

#[derive(OpenApi)]
#[openapi(
    paths(
        systems::systems_near,
        systems::systems_nearest,
        systems::systems_autocomplete,
        systems::systems_lookup,
        systems::systems_bulk,
        systems::system_hierarchy,
        systems::complete_system_hierarchy,
        systems::systems_connections_bulk,
        type_names::search_type_names,
        type_names::get_type_name,
        health::health_check,
    ),
    components(
        schemas(
            models::NearbySystemsResponse,
            models::NearestSystemsResponse,
            models::AutocompleteResponse,
            models::BulkSystemsResponse,
            models::SystemInfo,
            models::SystemSuggestion,
            models::SystemMapData,
            models::SystemHierarchy,
            models::RegionInfo,
            models::ConstellationInfo,
            models::CompleteSystemHierarchy,
            models::ConstellationWithSystems,
            models::RegionWithConstellations,
            models::GateConnection,
            models::SystemConnections,
            models::BulkConnectionsResponse,
            models::TypeName,
            models::TypeNameResponse,
            models::NearbyQuery,
            models::NearestQuery,
            models::AutocompleteQuery,
            models::SystemLookupQuery,
            models::BulkSystemsQuery,
            models::SystemHierarchyQuery,
            models::BulkConnectionsQuery,
            models::TypeNameQuery,
            health::HealthResponse,
        )
    ),
    tags(
        (name = "systems", description = "Solar system spatial queries and search"),
        (name = "type-names", description = "EVE type ID to name lookup functionality"),
        (name = "health", description = "Service health monitoring")
    ),
    info(
        title = "Stellar Cartography API",
        version = "0.1.0",
        description = "A high-performance spatial search engine for EVE Frontier solar systems, providing nearest neighbor queries, radius-based searches, and autocomplete functionality.",
        contact(
            name = "VULTUR Project",
            url = "https://github.com/VULTUR-EveFrontier/stellar-cartography"
        )
    )
)]
pub struct ApiDoc;

pub fn build_router(app_state: AppState, path_prefix: &str) -> Router {
    let public = Router::new()
        .route(&format!("{}/health", path_prefix), get(health::health_check))
        .route(&format!("{}/systems/near", path_prefix), get(systems::systems_near))
        .route(&format!("{}/systems/nearest", path_prefix), get(systems::systems_nearest))
        .route(&format!("{}/systems/autocomplete", path_prefix), get(systems::systems_autocomplete))
        .route(&format!("{}/systems/lookup", path_prefix), get(systems::systems_lookup))
        .route(&format!("{}/systems/bulk", path_prefix), get(systems::systems_bulk))
        .route(&format!("{}/systems/hierarchy", path_prefix), get(systems::system_hierarchy))
        .route(&format!("{}/systems/hierarchy/complete", path_prefix), get(systems::complete_system_hierarchy))
        .route(&format!("{}/systems/connections/bulk", path_prefix), get(systems::systems_connections_bulk))
        .route(&format!("{}/systems/unplaced", path_prefix), get(distances::unplaced_systems))
        .route(&format!("{}/systems/:id/position", path_prefix), get(distances::system_position))
        .route(&format!("{}/type-names/search", path_prefix), get(type_names::search_type_names))
        .route(&format!("{}/type-names/:type_id", path_prefix), get(type_names::get_type_name))
        .route(&format!("{}/distances/status", path_prefix), get(distances::distances_status));

    let protected = Router::new()
        .route(&format!("{}/distances/observations", path_prefix), post(distances::ingest_observations))
        .route(&format!("{}/distances/solve", path_prefix), post(distances::trigger_solve))
        .route(&format!("{}/distances/conflicts", path_prefix), get(distances::distance_conflicts))
        .route(&format!("{}/cycles/:id/orientation", path_prefix), put(distances::set_orientation))
        .route(&format!("{}/distances/trusted-scouts", path_prefix), get(distances::list_trusted_scouts).post(distances::add_trusted_scout))
        .route(&format!("{}/distances/trusted-scouts/:subject", path_prefix), delete(distances::remove_trusted_scout))
        .layer(DefaultBodyLimit::max(4_194_304))
        .layer(axum_middleware::from_fn_with_state(
            app_state.clone(),
            auth_middleware_generic::<AppState>,
        ));

    let mut app = public.merge(protected).with_state(app_state);

    app = app.layer(axum_middleware::from_fn(middleware::request_id::request_id_middleware));
    for header_layer in middleware::security::security_headers() {
        app = app.layer(header_layer);
    }
    app = app.layer(middleware::security::timeout_layer());
    app = app.layer(middleware::security::body_limit_layer());
    app = app.layer(middleware::security::cors_layer());
    app.merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
}
