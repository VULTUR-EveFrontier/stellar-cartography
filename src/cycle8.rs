//! Persistence helpers for Cycle 8 distance observations and solved coordinates.

use anyhow::Result;
use chrono::Utc;
use sqlx::Row;
use std::collections::HashSet;

use crate::database::Database;
use crate::solver::consensus::{
    build_consensus_with_trusted, normalize_subject, ConsensusEdge, DistanceObservation,
};
use crate::solver::solve::{solve_from_consensus, PlacementStatus, SolveOptions, SolveResult};

pub const TRUSTED_SCOUT_PERMISSION: &str = "stellar-cartography:distances:trusted";

pub fn env_trusted_scouts() -> HashSet<String> {
    std::env::var("TRUSTED_SCOUTS")
        .unwrap_or_default()
        .split(',')
        .map(normalize_subject)
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Debug, Clone)]
pub struct ObservationInsert {
    pub observer_system_id: u32,
    pub target_system_id: u32,
    pub target_name: Option<String>,
    pub distance_ly: f64,
    pub jumps: Option<i32>,
    pub via_json: Option<String>,
    pub submitted_by: String,
    pub character: Option<String>,
    pub source: Option<String>,
    pub source_observation_id: Option<String>,
    pub observed_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GateLinkInsert {
    pub from_system_id: u32,
    pub to_system_id: u32,
    pub submitted_by: String,
    pub character: Option<String>,
    pub source: Option<String>,
    pub source_observation_id: Option<String>,
    pub observed_at: Option<String>,
}

impl Database {
    pub async fn active_cycle_id(&self) -> Result<i64> {
        let id: Option<i64> = sqlx::query_scalar("SELECT id FROM map_cycles WHERE active = 1 LIMIT 1")
            .fetch_optional(self.pool())
            .await?;
        Ok(id.unwrap_or(8))
    }

    pub async fn cycle_orientation(&self, cycle: i64) -> Result<(bool, Option<String>)> {
        let row = sqlx::query("SELECT mirror_flipped, orient_json FROM map_cycles WHERE id = ?")
            .bind(cycle)
            .fetch_optional(self.pool())
            .await?;
        if let Some(row) = row {
            let flipped: i64 = row.get("mirror_flipped");
            Ok((flipped != 0, row.get("orient_json")))
        } else {
            Ok((false, None))
        }
    }

    pub async fn set_cycle_orientation(
        &self,
        cycle: i64,
        mirror_flipped: Option<bool>,
        orient_json: Option<String>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO map_cycles (id, started_at, mirror_flipped, orient_json, active)
             VALUES (?, ?, 0, NULL, 0)
             ON CONFLICT(id) DO NOTHING",
        )
        .bind(cycle)
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;

        if let Some(flipped) = mirror_flipped {
            sqlx::query("UPDATE map_cycles SET mirror_flipped = ? WHERE id = ?")
                .bind(if flipped { 1 } else { 0 })
                .bind(cycle)
                .execute(self.pool())
                .await?;
        }
        if let Some(orient) = orient_json {
            sqlx::query("UPDATE map_cycles SET orient_json = ? WHERE id = ?")
                .bind(orient)
                .bind(cycle)
                .execute(self.pool())
                .await?;
        }
        Ok(())
    }

    pub async fn insert_distance_batch(
        &self,
        cycle: i64,
        observations: &[ObservationInsert],
        gate_links: &[GateLinkInsert],
    ) -> Result<(usize, usize)> {
        let ingested_at = Utc::now().to_rfc3339();
        let mut tx = self.pool().begin().await?;
        let mut obs_count = 0usize;
        for obs in observations {
            let result = sqlx::query(
                "INSERT OR IGNORE INTO distance_observations
                 (cycle, observer_system_id, target_system_id, target_name, distance_ly, jumps, via_json,
                  submitted_by, character, source, source_observation_id, observed_at, ingested_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(cycle)
            .bind(obs.observer_system_id as i64)
            .bind(obs.target_system_id as i64)
            .bind(&obs.target_name)
            .bind(obs.distance_ly)
            .bind(obs.jumps)
            .bind(&obs.via_json)
            .bind(&obs.submitted_by)
            .bind(&obs.character)
            .bind(&obs.source)
            .bind(&obs.source_observation_id)
            .bind(&obs.observed_at)
            .bind(&ingested_at)
            .execute(&mut *tx)
            .await?;
            obs_count += result.rows_affected() as usize;
        }
        let mut gate_count = 0usize;
        for link in gate_links {
            let result = sqlx::query(
                "INSERT OR IGNORE INTO gate_links_observed
                 (cycle, from_system_id, to_system_id, submitted_by, character, source, source_observation_id, observed_at, ingested_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(cycle)
            .bind(link.from_system_id as i64)
            .bind(link.to_system_id as i64)
            .bind(&link.submitted_by)
            .bind(&link.character)
            .bind(&link.source)
            .bind(&link.source_observation_id)
            .bind(&link.observed_at)
            .bind(&ingested_at)
            .execute(&mut *tx)
            .await?;
            gate_count += result.rows_affected() as usize;
        }
        tx.commit().await?;
        Ok((obs_count, gate_count))
    }

    pub async fn load_distance_observations(&self, cycle: i64) -> Result<Vec<DistanceObservation>> {
        let rows = sqlx::query(
            "SELECT observer_system_id, target_system_id, distance_ly, submitted_by
             FROM distance_observations WHERE cycle = ?",
        )
        .bind(cycle)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| DistanceObservation {
                observer_system_id: row.get::<i64, _>("observer_system_id") as u32,
                target_system_id: row.get::<i64, _>("target_system_id") as u32,
                distance_ly: row.get("distance_ly"),
                submitted_by: row.get("submitted_by"),
            })
            .collect())
    }

    pub async fn replace_consensus(&self, cycle: i64, edges: &[ConsensusEdge]) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM distance_consensus WHERE cycle = ?")
            .bind(cycle)
            .execute(&mut *tx)
            .await?;
        for edge in edges {
            sqlx::query(
                "INSERT INTO distance_consensus (cycle, a_id, b_id, distance_ly, agreeing_accounts, status)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(cycle)
            .bind(edge.a_id as i64)
            .bind(edge.b_id as i64)
            .bind(edge.distance_ly)
            .bind(edge.agreeing_accounts as i64)
            .bind(edge.status.as_str())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn known_system_ids(&self) -> Result<Vec<u32>> {
        let rows = sqlx::query_scalar::<_, i64>("SELECT id FROM systems")
            .fetch_all(self.pool())
            .await?;
        Ok(rows.into_iter().map(|id| id as u32).collect())
    }

    pub async fn persist_solve_result(&self, cycle: i64, result: &SolveResult) -> Result<i64> {
        let started = Utc::now().to_rfc3339();
        let conflict_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM distance_consensus WHERE cycle = ? AND status = 'conflict'",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await?;

        let run_id = sqlx::query(
            "INSERT INTO solve_runs
             (cycle, started_at, finished_at, status, placed_count, candidate_count, unplaced_count, frame_count, conflict_count)
             VALUES (?, ?, ?, 'completed', ?, ?, ?, ?, ?)",
        )
        .bind(cycle)
        .bind(&started)
        .bind(Utc::now().to_rfc3339())
        .bind(result.placed as i64)
        .bind(result.candidates as i64)
        .bind(result.unplaced as i64)
        .bind(result.frames as i64)
        .bind(conflict_count)
        .execute(self.pool())
        .await?
        .last_insert_rowid();

        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM solved_coordinates WHERE cycle = ?")
            .bind(cycle)
            .execute(&mut *tx)
            .await?;
        let solved_at = Utc::now().to_rfc3339();
        for system in &result.systems {
            let (x, y, z) = match system.position_ly {
                Some(p) => (Some(p[0]), Some(p[1]), Some(p[2])),
                None => (None, None, None),
            };
            sqlx::query(
                "INSERT INTO solved_coordinates
                 (cycle, system_id, frame_id, x_ly, y_ly, z_ly, status, readings, residual_ly,
                  uncertainty_ly, propagated_error_ly, mirror_margin, solve_run_id, solved_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(cycle)
            .bind(system.system_id as i64)
            .bind(system.frame_id.map(|v| v as i64))
            .bind(x)
            .bind(y)
            .bind(z)
            .bind(system.status.as_str())
            .bind(system.readings as i64)
            .bind(system.residual_ly)
            .bind(system.uncertainty_ly)
            .bind(system.propagated_error_ly)
            .bind(system.mirror_margin)
            .bind(run_id)
            .bind(&solved_at)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(run_id)
    }

    /// Run consensus + trilateration using only observed distances, never seed coordinates.
    pub async fn run_cycle_solve(&self) -> Result<SolveResult> {
        let cycle = self.active_cycle_id().await?;
        let observations = self.load_distance_observations(cycle).await?;
        let trusted = self.trusted_scout_subjects().await?;
        let consensus = build_consensus_with_trusted(&observations, &trusted);
        self.replace_consensus(cycle, &consensus).await?;
        let (mirror_flipped, orient_json) = self.cycle_orientation(cycle).await?;
        let known = self.known_system_ids().await.unwrap_or_default();
        let result = solve_from_consensus(
            &consensus,
            &SolveOptions {
                mirror_flipped,
                orient_json,
                known_system_ids: known,
            },
        );
        self.persist_solve_result(cycle, &result).await?;
        Ok(result)
    }

    pub async fn latest_solve_status(&self) -> Result<serde_json::Value> {
        let cycle = self.active_cycle_id().await?;
        let run = sqlx::query(
            "SELECT id, started_at, finished_at, status, placed_count, candidate_count, unplaced_count, frame_count, conflict_count
             FROM solve_runs WHERE cycle = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(cycle)
        .fetch_optional(self.pool())
        .await?;

        let placed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM solved_coordinates WHERE cycle = ? AND status = 'placed'",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await
        .unwrap_or(0);
        let candidate: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM solved_coordinates WHERE cycle = ? AND status = 'candidate'",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await
        .unwrap_or(0);
        let unplaced: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM solved_coordinates WHERE cycle = ? AND status = 'unplaced'",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await
        .unwrap_or(0);
        let conflicts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM distance_consensus WHERE cycle = ? AND status = 'conflict'",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await
        .unwrap_or(0);
        let frames: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT frame_id) FROM solved_coordinates WHERE cycle = ? AND frame_id IS NOT NULL",
        )
        .bind(cycle)
        .fetch_one(self.pool())
        .await
        .unwrap_or(0);

        Ok(serde_json::json!({
            "cycle": cycle,
            "latest_run": run.map(|row| serde_json::json!({
                "id": row.get::<i64, _>("id"),
                "started_at": row.get::<String, _>("started_at"),
                "finished_at": row.get::<Option<String>, _>("finished_at"),
                "status": row.get::<String, _>("status"),
                "placed_count": row.get::<i64, _>("placed_count"),
                "candidate_count": row.get::<i64, _>("candidate_count"),
                "unplaced_count": row.get::<i64, _>("unplaced_count"),
                "frame_count": row.get::<i64, _>("frame_count"),
                "conflict_count": row.get::<i64, _>("conflict_count"),
            })),
            "placed": placed,
            "candidate": candidate,
            "unplaced": unplaced,
            "frames": frames,
            "conflicts": conflicts,
        }))
    }

    pub async fn solved_position(&self, system_id: u32) -> Result<Option<serde_json::Value>> {
        let cycle = self.active_cycle_id().await?;
        let row = sqlx::query(
            "SELECT system_id, frame_id, x_ly, y_ly, z_ly, status, readings, residual_ly,
                    uncertainty_ly, propagated_error_ly, mirror_margin, solved_at
             FROM solved_coordinates WHERE cycle = ? AND system_id = ?",
        )
        .bind(cycle)
        .bind(system_id as i64)
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| {
            serde_json::json!({
                "system_id": row.get::<i64, _>("system_id"),
                "frame_id": row.get::<Option<i64>, _>("frame_id"),
                "x_ly": row.get::<Option<f64>, _>("x_ly"),
                "y_ly": row.get::<Option<f64>, _>("y_ly"),
                "z_ly": row.get::<Option<f64>, _>("z_ly"),
                "status": row.get::<String, _>("status"),
                "readings": row.get::<i64, _>("readings"),
                "residual_ly": row.get::<Option<f64>, _>("residual_ly"),
                "uncertainty_ly": row.get::<Option<f64>, _>("uncertainty_ly"),
                "propagated_error_ly": row.get::<Option<f64>, _>("propagated_error_ly"),
                "mirror_margin": row.get::<Option<f64>, _>("mirror_margin"),
                "solved_at": row.get::<Option<String>, _>("solved_at"),
            })
        }))
    }

    pub async fn list_unplaced_systems(&self) -> Result<Vec<serde_json::Value>> {
        let cycle = self.active_cycle_id().await?;
        let rows = sqlx::query(
            "SELECT s.id, s.name,
                    COALESCE(sc.readings, 0) as readings,
                    COALESCE(sc.status, 'unplaced') as status
             FROM systems s
             LEFT JOIN solved_coordinates sc ON sc.system_id = s.id AND sc.cycle = ?
             WHERE COALESCE(sc.status, 'unplaced') != 'placed'
             ORDER BY readings DESC, s.name ASC
             LIMIT 500",
        )
        .bind(cycle)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.get::<i64, _>("id"),
                    "name": row.get::<String, _>("name"),
                    "readings": row.get::<i64, _>("readings"),
                    "status": row.get::<String, _>("status"),
                })
            })
            .collect())
    }

    pub async fn list_conflicts(&self) -> Result<Vec<serde_json::Value>> {
        let cycle = self.active_cycle_id().await?;
        let rows = sqlx::query(
            "SELECT a_id, b_id, distance_ly, agreeing_accounts, status
             FROM distance_consensus WHERE cycle = ? AND status = 'conflict'
             ORDER BY a_id, b_id",
        )
        .bind(cycle)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                serde_json::json!({
                    "a_id": row.get::<i64, _>("a_id"),
                    "b_id": row.get::<i64, _>("b_id"),
                    "distance_ly": row.get::<f64, _>("distance_ly"),
                    "agreeing_accounts": row.get::<i64, _>("agreeing_accounts"),
                    "status": row.get::<String, _>("status"),
                })
            })
            .collect())
    }

    pub async fn load_placed_coordinates_ly(&self) -> Result<Vec<(u32, [f64; 3], Option<f64>)>> {
        let cycle = self.active_cycle_id().await?;
        let rows = sqlx::query(
            "SELECT system_id, x_ly, y_ly, z_ly, uncertainty_ly
             FROM solved_coordinates
             WHERE cycle = ? AND status = 'placed' AND x_ly IS NOT NULL",
        )
        .bind(cycle)
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                (
                    row.get::<i64, _>("system_id") as u32,
                    [
                        row.get::<f64, _>("x_ly"),
                        row.get::<f64, _>("y_ly"),
                        row.get::<f64, _>("z_ly"),
                    ],
                    row.get::<Option<f64>, _>("uncertainty_ly"),
                )
            })
            .collect())
    }
}

impl Database {
    pub async fn trusted_scout_subjects(&self) -> Result<HashSet<String>> {
        let mut subjects = env_trusted_scouts();
        let rows = sqlx::query_scalar::<_, String>("SELECT subject FROM trusted_scouts")
            .fetch_all(self.pool())
            .await?;
        for subject in rows {
            subjects.insert(normalize_subject(&subject));
        }
        Ok(subjects)
    }

    pub async fn list_trusted_scouts(&self) -> Result<Vec<serde_json::Value>> {
        let env = env_trusted_scouts();
        let rows = sqlx::query(
            "SELECT subject, label, added_by, created_at FROM trusted_scouts ORDER BY subject",
        )
        .fetch_all(self.pool())
        .await?;
        let mut listed = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let subject = normalize_subject(&row.get::<String, _>("subject"));
            listed.insert(subject.clone());
            out.push(serde_json::json!({
                "subject": subject,
                "label": row.get::<Option<String>, _>("label"),
                "added_by": row.get::<Option<String>, _>("added_by"),
                "created_at": row.get::<String, _>("created_at"),
                "source": "database",
                "env_configured": env.contains(&subject),
            }));
        }
        for subject in env {
            if listed.insert(subject.clone()) {
                out.push(serde_json::json!({
                    "subject": subject,
                    "label": serde_json::Value::Null,
                    "added_by": "TRUSTED_SCOUTS",
                    "created_at": serde_json::Value::Null,
                    "source": "env",
                    "env_configured": true,
                }));
            }
        }
        out.sort_by(|a, b| {
            a["subject"]
                .as_str()
                .unwrap_or("")
                .cmp(b["subject"].as_str().unwrap_or(""))
        });
        Ok(out)
    }

    pub async fn add_trusted_scout(
        &self,
        subject: &str,
        label: Option<&str>,
        added_by: &str,
    ) -> Result<()> {
        let subject = normalize_subject(subject);
        if subject.is_empty() {
            anyhow::bail!("subject must be a non-empty eth address or JWT subject");
        }
        sqlx::query(
            "INSERT INTO trusted_scouts (subject, label, added_by, created_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT(subject) DO UPDATE SET
                label = COALESCE(excluded.label, trusted_scouts.label),
                added_by = excluded.added_by",
        )
        .bind(&subject)
        .bind(label)
        .bind(added_by)
        .bind(Utc::now().to_rfc3339())
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub async fn remove_trusted_scout(&self, subject: &str) -> Result<bool> {
        let result = sqlx::query("DELETE FROM trusted_scouts WHERE subject = ?")
            .bind(normalize_subject(subject))
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected() > 0)
    }
}

#[allow(dead_code)]
fn _status_used() {
    let _ = PlacementStatus::Placed;
}
