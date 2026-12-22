use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{info, Level};

use stellar_cartography::app::{build_router, ApiDoc, AppState};
use stellar_cartography::auth::init_sso_client;
use stellar_cartography::database::{default_database_url, Database};
use stellar_cartography::live::{build_solved_index, LiveIndexes, SolveWorker};
use stellar_cartography::spatial::SpatialIndex;
use utoipa::OpenApi;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(Level::INFO)
        .init();

    info!("Starting stellar cartography API server");

    let openapi_json = serde_json::to_string_pretty(&ApiDoc::openapi()).unwrap();
    std::fs::write("openapi.json", &openapi_json)?;
    info!("OpenAPI specification written to openapi.json");

    let database_url = default_database_url();
    info!("Connecting to database at: {}", database_url);
    let db = Database::new(&database_url).await?;

    info!("Loading spatial index with cache support...");
    let data_dir = std::env::var("EVE_FRONTIER_DATA_DIR")
        .unwrap_or_else(|_| "../eve-frontier-tools/data/extracted".to_string());
    let cache_path = std::env::var("SPATIAL_CACHE_PATH")
        .unwrap_or_else(|_| "data/cache/spatial_index.bin".to_string());
    let seed_index = SpatialIndex::load_with_cache(&db, &data_dir, &cache_path).await?;
    info!("Loaded {} systems into seed spatial index", seed_index.system_count());

    let solved_index = build_solved_index(&db).await.unwrap_or_else(|_| SpatialIndex::empty());
    info!(
        "Loaded {} solved positions into live spatial index",
        solved_index.positioned_count()
    );

    let ident_api_url =
        std::env::var("IDENT_API_URL").unwrap_or_else(|_| "http://localhost:3002".to_string());
    info!("Connecting to VULTUR SSO at: {}", ident_api_url);
    let sso_client = init_sso_client(ident_api_url)?;

    let solve_worker = SolveWorker::new();
    let app_state = AppState {
        database: db,
        indexes: Arc::new(LiveIndexes::new(seed_index, solved_index)),
        sso_client,
        solve_worker: solve_worker.clone(),
    };
    solve_worker.spawn(app_state.clone());

    let path_prefix = std::env::var("PATH_PREFIX").unwrap_or_default();
    info!("Using path prefix: '{}'", path_prefix);

    let app = build_router(app_state, &path_prefix);

    let addr = SocketAddr::from(([0, 0, 0, 0], 3000));
    info!("API server listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("Shutdown complete");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Received shutdown signal");
}
