-- Trusted single-scout confirmations. Preserved across seed_from_json.
CREATE TABLE IF NOT EXISTS trusted_scouts (
    subject TEXT PRIMARY KEY,
    label TEXT,
    added_by TEXT,
    created_at TEXT NOT NULL
);
