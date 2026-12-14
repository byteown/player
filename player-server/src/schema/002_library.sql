ALTER TABLE likes ADD COLUMN metadata TEXT CHECK(metadata IS NULL OR json_valid(metadata));
ALTER TABLE likes ADD COLUMN own INTEGER NOT NULL DEFAULT 1 CHECK(own IN (0, 1));
ALTER TABLE likes ADD COLUMN imported INTEGER NOT NULL DEFAULT 0
    CHECK(imported IN (0, 1) AND (own = 1 OR imported = 1) AND (service <> 'local' OR imported = 0));

CREATE TABLE library_settings (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    value TEXT NOT NULL CHECK(json_valid(value))
);

CREATE TABLE library_connections (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    service TEXT NOT NULL CHECK(service IN ('spotify', 'yandex_music', 'youtube')),
    provider_account_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    last_sync_at INTEGER,
    PRIMARY KEY (account_id, service)
);
