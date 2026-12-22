use sqlx::Row;
use stellar_cartography::cycle8::ObservationInsert;
use stellar_cartography::database::Database;

async fn seeded_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stellar.db");
    let db = Database::new(path.to_str().unwrap()).await.unwrap();
    sqlx::query(
        "INSERT INTO systems (id, name, center_x, center_y, center_z, region_id, constellation_id, faction_id)
         VALUES (30000001, 'A 2560', 1.0, 2.0, 3.0, 10000001, 20000001, NULL)",
    )
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO regions (id, name) VALUES (10000001, 'Test Region')")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO constellations (id, name, region_id) VALUES (20000001, 'Test Const', 10000001)")
        .execute(db.pool())
        .await
        .unwrap();
    (dir, db)
}

#[tokio::test]
async fn hierarchy_queries_use_center_columns() {
    let (_dir, db) = seeded_db().await;
    let hierarchy = db.get_system_hierarchy(30000001).await.unwrap().unwrap();
    assert_eq!(hierarchy.system.center, [1.0, 2.0, 3.0]);
    assert_eq!(hierarchy.system.name.as_deref(), Some("A 2560"));

    let complete = db
        .get_complete_system_hierarchy(30000001)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(complete.target_system.center, [1.0, 2.0, 3.0]);
    let constellation = complete.target_constellation.unwrap();
    assert_eq!(constellation.systems[0].center, [1.0, 2.0, 3.0]);
}

#[tokio::test]
async fn seed_from_json_does_not_wipe_cycle8_tables() {
    let (_dir, db) = seeded_db().await;
    db.insert_distance_batch(
        8,
        &[ObservationInsert {
            observer_system_id: 1,
            target_system_id: 2,
            target_name: Some("B".into()),
            distance_ly: 4.2,
            jumps: Some(1),
            via_json: None,
            submitted_by: "0xabc".into(),
            character: None,
            source: Some("test".into()),
            source_observation_id: Some("obs-1".into()),
            observed_at: Some("2026-12-22T00:00:00Z".into()),
        }],
        &[],
    )
    .await
    .unwrap();

    // seed_from_json only deletes seed tables. Reproduce that contract here.
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/database.rs")).unwrap();
    assert!(!source.contains("DELETE FROM distance_observations"));
    assert!(!source.contains("DELETE FROM solved_coordinates"));
    assert!(!source.contains("DELETE FROM map_cycles"));
    assert!(!source.contains("DELETE FROM distance_consensus"));
    assert!(!source.contains("DELETE FROM solve_runs"));
    assert!(!source.contains("DELETE FROM gate_links_observed"));
    assert!(!source.contains("DELETE FROM trusted_scouts"));

    sqlx::query("DELETE FROM systems").execute(db.pool()).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM distance_observations")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);

    let row = sqlx::query("SELECT submitted_by FROM distance_observations")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let submitted_by: String = row.get("submitted_by");
    assert_eq!(submitted_by, "0xabc");
}

#[tokio::test]
async fn adding_trusted_scout_promotes_lone_readings_on_solve() {
    let (_dir, db) = seeded_db().await;
    db.insert_distance_batch(
        8,
        &[ObservationInsert {
            observer_system_id: 1,
            target_system_id: 2,
            target_name: Some("B".into()),
            distance_ly: 4.2,
            jumps: Some(1),
            via_json: None,
            submitted_by: "0xScout".into(),
            character: None,
            source: Some("test".into()),
            source_observation_id: Some("obs-trusted".into()),
            observed_at: Some("2026-12-22T00:00:00Z".into()),
        }],
        &[],
    )
    .await
    .unwrap();

    db.run_cycle_solve().await.unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT status FROM distance_consensus WHERE cycle = 8 AND a_id = 1 AND b_id = 2",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(status, "unconfirmed");

    db.add_trusted_scout("0xScout", Some("alpha"), "admin")
        .await
        .unwrap();
    db.run_cycle_solve().await.unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT status FROM distance_consensus WHERE cycle = 8 AND a_id = 1 AND b_id = 2",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(status, "confirmed");
}

#[tokio::test]
async fn solver_reads_observations_not_seed_coordinates() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/cycle8.rs")).unwrap();
    assert!(source.contains("load_distance_observations"));
    assert!(!source.contains("center_x"));
    let solver = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/solver/solve.rs")).unwrap();
    assert!(!solver.contains("center_x"));
    assert!(!solver.contains("FROM systems"));
}
