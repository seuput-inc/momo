-- A bot's MEMORY.md as the core last recorded it, every change to it with where it came from, and a tidy-up between
-- its plan and its last write. OITM, schema v3.
CREATE TABLE bot_memory (
    bot TEXT PRIMARY KEY NOT NULL CHECK(length(trim(bot)) > 0),
    text TEXT NOT NULL
) STRICT;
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
CREATE TABLE bot_memory_tidy (
    bot TEXT PRIMARY KEY NOT NULL CHECK(length(trim(bot)) > 0),
    plan_json TEXT NOT NULL CHECK(json_valid(plan_json))
) STRICT;
PRAGMA user_version = 3;
