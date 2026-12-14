CREATE TABLE library_receipts (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    payload_hash BLOB NOT NULL CHECK(length(payload_hash) = 32),
    revision INTEGER NOT NULL,
    PRIMARY KEY (account_id, key)
) WITHOUT ROWID;
