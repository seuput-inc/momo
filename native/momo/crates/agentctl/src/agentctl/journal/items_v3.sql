-- Every change to a bot's MEMORY.md: who made it, where its words came from and the lines it added and removed,
-- secret-looking ones masked. No copy of any file is kept. OITM, schema v3.
CREATE TABLE bot_memory_change (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bot TEXT NOT NULL CHECK(length(trim(bot)) > 0),
    at REAL NOT NULL,
    change_json TEXT NOT NULL CHECK(json_valid(change_json)
        AND json_type(change_json, '$.by.kind') IS 'text'
        AND json_type(change_json, '$.added') IS 'array'
        AND json_type(change_json, '$.removed') IS 'array')
) STRICT;
CREATE INDEX bot_memory_history ON bot_memory_change(bot, at);
PRAGMA user_version = 3;
