ALTER TABLE pane_machine_checkouts ADD COLUMN restored INTEGER NOT NULL DEFAULT 0;
CREATE TABLE writer_handoffs(
    pane TEXT PRIMARY KEY REFERENCES runtime_entities(id) ON DELETE CASCADE,
    source TEXT NOT NULL, destination TEXT NOT NULL, receipt TEXT NOT NULL, source_snapshot TEXT,
    confirmed INTEGER NOT NULL DEFAULT 0
);
