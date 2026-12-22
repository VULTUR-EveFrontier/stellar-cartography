use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use arc_swap::ArcSwap;
use rustc_hash::FxHashMap;
use tokio::sync::Notify;
use tracing::{error, info};

use crate::coordinates::Distance;
use crate::database::Database;
use crate::spatial::{Point3D, SpatialIndex};
use crate::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionSource {
    Seed,
    Solved,
}

pub struct LiveIndexes {
    pub seed: ArcSwap<SpatialIndex>,
    pub solved: ArcSwap<SpatialIndex>,
}

impl LiveIndexes {
    pub fn new(seed: SpatialIndex, solved: SpatialIndex) -> Self {
        Self {
            seed: ArcSwap::from_pointee(seed),
            solved: ArcSwap::from_pointee(solved),
        }
    }

    pub fn pick(&self, requested: Option<PositionSource>) -> Arc<SpatialIndex> {
        match requested {
            Some(PositionSource::Seed) => self.seed.load_full(),
            Some(PositionSource::Solved) => self.solved.load_full(),
            None => {
                let solved = self.solved.load_full();
                if solved.positioned_count() > 0 {
                    solved
                } else {
                    self.seed.load_full()
                }
            }
        }
    }
}

pub async fn build_solved_index(database: &Database) -> Result<SpatialIndex> {
    let systems = database.load_all_systems().await?;
    let regions = database.load_all_regions().await?;
    let constellations = database.load_all_constellations().await?;
    let placed = database.load_placed_coordinates_ly().await?;
    let mut overlay: FxHashMap<u32, Point3D> = FxHashMap::default();
    for (id, ly, _) in placed {
        overlay.insert(
            id,
            [
                Distance::from_light_years(ly[0]).to_meters(),
                Distance::from_light_years(ly[1]).to_meters(),
                Distance::from_light_years(ly[2]).to_meters(),
            ],
        );
    }
    Ok(SpatialIndex::from_metadata_with_positions(
        systems,
        regions,
        constellations,
        Some(&overlay),
        true,
    ))
}

pub async fn reload_solved_index(state: &AppState) -> Result<()> {
    let solved = build_solved_index(&state.database).await?;
    info!(
        "Live spatial index reloaded with {} solved positions",
        solved.positioned_count()
    );
    state.indexes.solved.store(Arc::new(solved));
    Ok(())
}

#[derive(Clone)]
pub struct SolveWorker {
    notify: Arc<Notify>,
    immediate: Arc<Notify>,
}

impl SolveWorker {
    pub fn new() -> Self {
        Self {
            notify: Arc::new(Notify::new()),
            immediate: Arc::new(Notify::new()),
        }
    }

    pub fn notify(&self) {
        self.notify.notify_one();
    }

    pub fn trigger_now(&self) {
        self.immediate.notify_one();
    }

    pub fn spawn(self, state: AppState) {
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = self.immediate.notified() => {}
                    _ = self.notify.notified() => {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                }
                let db = state.database.clone();
                let loaded = async {
                    let cycle = db.active_cycle_id().await?;
                    let observations = db.load_distance_observations(cycle).await?;
                    let trusted = db.trusted_scout_subjects().await?;
                    let consensus = crate::solver::build_consensus_with_trusted(&observations, &trusted);
                    db.replace_consensus(cycle, &consensus).await?;
                    let (mirror_flipped, orient_json) = db.cycle_orientation(cycle).await?;
                    let known = db.known_system_ids().await.unwrap_or_default();
                    Ok::<_, anyhow::Error>((cycle, consensus, mirror_flipped, orient_json, known))
                }
                .await;

                match loaded {
                    Ok((cycle, consensus, mirror_flipped, orient_json, known)) => {
                        let solved = tokio::task::spawn_blocking(move || {
                            crate::solver::solve_from_consensus(
                                &consensus,
                                &crate::solver::SolveOptions {
                                    mirror_flipped,
                                    orient_json,
                                    known_system_ids: known,
                                },
                            )
                        })
                        .await;
                        match solved {
                            Ok(result) => {
                                if let Err(e) = db.persist_solve_result(cycle, &result).await {
                                    error!("Failed to persist solve result: {e}");
                                } else {
                                    info!(
                                        "Solve completed: {} placed, {} candidate, {} unplaced, {} frames",
                                        result.placed, result.candidates, result.unplaced, result.frames
                                    );
                                    if let Err(e) = reload_solved_index(&state).await {
                                        error!("Failed to reload spatial index after solve: {e}");
                                    }
                                }
                            }
                            Err(e) => error!("Solve task join failed: {e}"),
                        }
                    }
                    Err(e) => error!("Solve failed: {e}"),
                }
            }
        });
    }
}
