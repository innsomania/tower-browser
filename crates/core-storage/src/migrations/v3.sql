CREATE TABLE downloads (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL,
    file_name TEXT NOT NULL,
    final_path TEXT,
    part_path TEXT,
    mime TEXT,
    total_bytes INTEGER,
    received_bytes INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL,
    error TEXT,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER
);
CREATE INDEX downloads_started_ms ON downloads(started_ms);
