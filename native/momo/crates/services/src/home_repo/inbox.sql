CREATE TABLE IF NOT EXISTS state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

-- Only hashes of completed saves are needed to make an IPC retry idempotent.
CREATE TABLE IF NOT EXISTS operations (
    op_id TEXT PRIMARY KEY,
    request_hash TEXT NOT NULL,
    blob TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS edits (
    path TEXT PRIMARY KEY,
    content TEXT,
    resolved_head TEXT
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS proposals (
    key TEXT PRIMARY KEY,
    submission TEXT NOT NULL,
    created INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN (
        'queued','claimed','validated','prepared','committing',
        'pushing','unknown','published','rejected'
    )),
    reason TEXT,
    oid TEXT,
    acknowledged INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS queue ON proposals(state, created);

-- One attestation lives on the proposal and all other independent passes
-- here. Old published receipts start at one without a backfill.
CREATE TABLE IF NOT EXISTS rechecks (
    proposal TEXT NOT NULL REFERENCES proposals(key),
    execution TEXT NOT NULL,
    PRIMARY KEY(proposal, execution)
) WITHOUT ROWID;

-- A pass over existing documents has no submitted proposal or evidence to
-- replay. Keep the confirmed commit's engine and quorum receipt locally.
CREATE TABLE IF NOT EXISTS refactors (
    oid TEXT NOT NULL UNIQUE,
    key TEXT NOT NULL UNIQUE,
    engine TEXT NOT NULL,
    acknowledged INTEGER NOT NULL DEFAULT 0
);

-- The local fence survives a process restart. Releasing a batch leaves its
-- generation behind so a delayed result cannot reclaim it.
CREATE TABLE IF NOT EXISTS leader (
    id INTEGER PRIMARY KEY CHECK(id=1),
    generation INTEGER NOT NULL,
    token TEXT
);
INSERT OR IGNORE INTO leader VALUES(1,0,NULL);
PRAGMA user_version = 1;
