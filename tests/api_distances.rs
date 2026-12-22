use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use chrono::Utc;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;
use stellar_cartography::app::{build_router, AppState};
use stellar_cartography::database::Database;
use stellar_cartography::live::{LiveIndexes, SolveWorker};
use stellar_cartography::spatial::SpatialIndex;
use tower::ServiceExt;
use vultur_sso_api_client::{Config, VulturSSOClient};

const TEST_WALLET: &str = "0xabc1230000000000000000000000000000000001";

#[derive(Serialize)]
struct TestClaims {
    sub: String,
    iat: i64,
    exp: i64,
    character_name: String,
    roles: Vec<String>,
    is_admin: bool,
    tribe_id: Option<i32>,
}

struct TestApp {
    router: axum::Router,
    _dir: tempfile::TempDir,
}

async fn setup_app() -> TestApp {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("stellar.db");
    let database = Database::new(db_path.to_str().unwrap())
        .await
        .expect("database should initialize");

    let config = Config::builder()
        .ident_api_url("http://127.0.0.1:9")
        .application_name("stellar-cartography")
        .verify_jwt_signature(false)
        .build()
        .expect("sso config");

    let worker = SolveWorker::new();
    let state = AppState {
        database,
        indexes: Arc::new(LiveIndexes::new(SpatialIndex::empty(), SpatialIndex::empty())),
        sso_client: Arc::new(VulturSSOClient::new(config)),
        solve_worker: worker,
    };

    TestApp {
        router: build_router(state, ""),
        _dir: dir,
    }
}

fn mint_token() -> String {
    let now = Utc::now().timestamp();
    let claims = TestClaims {
        sub: TEST_WALLET.to_string(),
        iat: now - 10,
        exp: now + 3600,
        character_name: "Test Pilot".to_string(),
        roles: vec!["user".to_string()],
        is_admin: false,
        tribe_id: None,
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(b"development-key"),
    )
    .expect("token")
}

async fn send(
    app: &TestApp,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let request = if let Some(body) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

#[tokio::test]
async fn public_reads_do_not_require_auth() {
    let app = setup_app().await;
    let (status, _) = send(&app, "GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, "GET", "/distances/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(&app, "GET", "/systems/unplaced", None, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn write_endpoints_require_jwt() {
    let app = setup_app().await;
    let (status, _) = send(
        &app,
        "POST",
        "/distances/observations",
        None,
        Some(json!({"observations":[{"observer_system_id":1,"target_system_id":2,"distance_ly":4.2}]})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = send(&app, "GET", "/distances/conflicts", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ingest_derives_submitted_by_from_token() {
    let app = setup_app().await;
    let token = mint_token();
    let (status, body) = send(
        &app,
        "POST",
        "/distances/observations",
        Some(&token),
        Some(json!({
            "observations": [{
                "observer_system_id": 1,
                "target_system_id": 2,
                "distance_ly": 4.2,
                "observed_at": "2026-12-22T00:00:00Z"
            }],
            "gate_links": [{
                "from_system_id": 1,
                "to_system_id": 2
            }]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["submitted_by"], TEST_WALLET);
    assert_eq!(body["accepted"], 1);
}
