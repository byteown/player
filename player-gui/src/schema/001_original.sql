CREATE TABLE IF NOT EXISTS guest_settings (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    active INTEGER NOT NULL DEFAULT 0,
    acknowledged INTEGER NOT NULL DEFAULT 0,
    revision INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO guest_settings (id) VALUES (1);
CREATE TABLE IF NOT EXISTS guest_tracks (
    service TEXT NOT NULL,
    track_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    PRIMARY KEY (service, track_id)
);
