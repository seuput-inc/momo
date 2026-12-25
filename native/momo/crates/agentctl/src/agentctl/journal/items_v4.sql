-- Every question the owner's inbox listed on this computer and how it ended, its words with secrets masked.
-- The owner id names this store in every key, so two computers never share one. OITM, schema v4.
CREATE TABLE question_owner (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(trim(id)) > 0)
) STRICT;
INSERT INTO question_owner(id) VALUES (lower(hex(randomblob(16))));
CREATE TABLE question_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT UNIQUE NOT NULL CHECK(length(trim(key)) > 0),
    source TEXT NOT NULL CHECK(source IN ('item', 'ask', 'approval', 'access')),
    bot TEXT,
    at INTEGER NOT NULL,
    entry_json TEXT NOT NULL CHECK(json_valid(entry_json)
        AND json_extract(entry_json, '$.key') IS key
        AND json_extract(entry_json, '$.source') IS source
        AND json_extract(entry_json, '$.at') IS at)
) STRICT;
CREATE INDEX question_history_at ON question_history(at, id);
PRAGMA user_version = 4;
