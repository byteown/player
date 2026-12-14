ALTER TABLE guest_tracks ADD COLUMN metadata TEXT CHECK(metadata IS NULL OR json_valid(metadata));
ALTER TABLE guest_tracks ADD COLUMN own INTEGER NOT NULL DEFAULT 1 CHECK (own = 1);
ALTER TABLE guest_tracks ADD COLUMN imported INTEGER NOT NULL DEFAULT 0 CHECK (imported = 0);
ALTER TABLE guest_settings ADD COLUMN preferences TEXT NOT NULL DEFAULT '{}' CHECK(json_valid(preferences));
