-- Cycle 8: reconstruct solar-system coordinates from player-observed distances.
-- These tables are independent of seed `systems` coordinates and must survive
-- `seed_from_json` refreshes.

CREATE TABLE IF NOT EXISTS map_cycles (
    id INTEGER PRIMARY KEY,
    started_at TEXT NOT NULL,
    mirror_flipped INTEGER NOT NULL DEFAULT 0,
    orient_json TEXT,
    active INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS distance_observations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cycle INTEGER NOT NULL,
    observer_system_id INTEGER NOT NULL,
    target_system_id INTEGER NOT NULL,
    target_name TEXT,
    distance_ly REAL NOT NULL,
    jumps INTEGER,
    via_json TEXT,
    submitted_by TEXT NOT NULL,
    character TEXT,
    source TEXT,
    source_observation_id TEXT,
    observed_at TEXT,
    ingested_at TEXT NOT NULL,
    FOREIGN KEY (cycle) REFERENCES map_cycles(id)
);

-- Deduplicate repeated submissions of the same reading.
CREATE UNIQUE INDEX IF NOT EXISTS idx_distance_observations_dedupe
    ON distance_observations (
        cycle,
        observer_system_id,
        target_system_id,
        submitted_by,
        COALESCE(source_observation_id, ''),
        COALESCE(observed_at, ''),
        distance_ly
    );

CREATE INDEX IF NOT EXISTS idx_distance_observations_cycle
    ON distance_observations (cycle);
CREATE INDEX IF NOT EXISTS idx_distance_observations_pair
    ON distance_observations (cycle, observer_system_id, target_system_id);
CREATE INDEX IF NOT EXISTS idx_distance_observations_submitter
    ON distance_observations (submitted_by);

CREATE TABLE IF NOT EXISTS distance_consensus (
    cycle INTEGER NOT NULL,
    a_id INTEGER NOT NULL,
    b_id INTEGER NOT NULL,
    distance_ly REAL NOT NULL,
    agreeing_accounts INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('confirmed', 'unconfirmed', 'conflict')),
    PRIMARY KEY (cycle, a_id, b_id),
    CHECK (a_id < b_id),
    FOREIGN KEY (cycle) REFERENCES map_cycles(id)
);

CREATE INDEX IF NOT EXISTS idx_distance_consensus_status
    ON distance_consensus (cycle, status);

CREATE TABLE IF NOT EXISTS solve_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cycle INTEGER NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL,
    placed_count INTEGER NOT NULL DEFAULT 0,
    candidate_count INTEGER NOT NULL DEFAULT 0,
    unplaced_count INTEGER NOT NULL DEFAULT 0,
    frame_count INTEGER NOT NULL DEFAULT 0,
    conflict_count INTEGER NOT NULL DEFAULT 0,
    notes TEXT,
    FOREIGN KEY (cycle) REFERENCES map_cycles(id)
);

CREATE TABLE IF NOT EXISTS solved_coordinates (
    cycle INTEGER NOT NULL,
    system_id INTEGER NOT NULL,
    frame_id INTEGER,
    x_ly REAL,
    y_ly REAL,
    z_ly REAL,
    status TEXT NOT NULL CHECK (status IN ('placed', 'candidate', 'unplaced')),
    readings INTEGER NOT NULL DEFAULT 0,
    residual_ly REAL,
    uncertainty_ly REAL,
    propagated_error_ly REAL,
    mirror_margin REAL,
    solve_run_id INTEGER,
    solved_at TEXT,
    PRIMARY KEY (cycle, system_id),
    FOREIGN KEY (cycle) REFERENCES map_cycles(id),
    FOREIGN KEY (solve_run_id) REFERENCES solve_runs(id)
);

CREATE INDEX IF NOT EXISTS idx_solved_coordinates_status
    ON solved_coordinates (cycle, status);

CREATE TABLE IF NOT EXISTS gate_links_observed (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cycle INTEGER NOT NULL,
    from_system_id INTEGER NOT NULL,
    to_system_id INTEGER NOT NULL,
    submitted_by TEXT NOT NULL,
    character TEXT,
    source TEXT,
    source_observation_id TEXT,
    observed_at TEXT,
    ingested_at TEXT NOT NULL,
    FOREIGN KEY (cycle) REFERENCES map_cycles(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_gate_links_observed_dedupe
    ON gate_links_observed (
        cycle,
        from_system_id,
        to_system_id,
        submitted_by,
        COALESCE(source_observation_id, ''),
        COALESCE(observed_at, '')
    );

INSERT OR IGNORE INTO map_cycles (id, started_at, mirror_flipped, orient_json, active)
VALUES (8, '2026-12-15T00:00:00Z', 0, NULL, 1);
