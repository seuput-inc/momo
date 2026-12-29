-- A reserved board and its blobs commit together. Only the coordinator's
-- Active decision permits publishing the blobs in the shared content stores.
CREATE TABLE item_move (
    operation TEXT PRIMARY KEY NOT NULL,
    claim TEXT NOT NULL CHECK(json_valid(claim) AND json_extract(claim,'$.operation') IS operation),
    digest TEXT NOT NULL,
    last_event INTEGER NOT NULL,
    pending TEXT CHECK(pending IS NULL OR json_valid(pending))
) STRICT;
PRAGMA user_version = 5;
