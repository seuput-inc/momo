CREATE TABLE index_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    git_head TEXT,
    generation INTEGER NOT NULL,
    schema_version INTEGER NOT NULL
);
INSERT INTO index_state VALUES (1, NULL, 0, 2);

CREATE TABLE documents (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    blob_oid TEXT NOT NULL,
    body_hash TEXT,
    status TEXT NOT NULL,
    confidence TEXT,
    pinned INTEGER NOT NULL,
    updated_at TEXT,
    indexed_rev TEXT,
    index_error TEXT
);
CREATE TABLE sections (
    id INTEGER PRIMARY KEY,
    document_id INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    heading TEXT,
    heading_path TEXT NOT NULL,
    level INTEGER NOT NULL,
    start_byte INTEGER NOT NULL,
    end_byte INTEGER NOT NULL,
    body TEXT NOT NULL,
    UNIQUE (document_id, ordinal)
);
CREATE TABLE aliases (
    alias TEXT NOT NULL,
    document_id INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
    PRIMARY KEY (alias, document_id)
) WITHOUT ROWID;
CREATE INDEX document_aliases ON aliases(document_id);
CREATE TABLE tags (
    document_id INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
    tag TEXT NOT NULL,
    PRIMARY KEY (document_id, tag)
) WITHOUT ROWID;
CREATE INDEX tag_documents ON tags(tag, document_id);
CREATE TABLE scopes (
    document_id INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
    applies_to TEXT NOT NULL,
    PRIMARY KEY (document_id, applies_to)
) WITHOUT ROWID;
CREATE INDEX scope_documents ON scopes(applies_to, document_id);

CREATE TABLE edges (
    id INTEGER PRIMARY KEY,
    source_document INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
    source_section INTEGER NOT NULL REFERENCES sections ON DELETE CASCADE,
    target_document INTEGER REFERENCES documents ON DELETE SET NULL,
    raw_target TEXT NOT NULL,
    target_heading TEXT,
    kind TEXT NOT NULL,
    lookup TEXT NOT NULL,
    excerpt TEXT
);
CREATE INDEX outgoing ON edges(source_document, target_document);
CREATE INDEX section_links ON edges(source_section);
CREATE INDEX incoming ON edges(target_document, source_document, kind);
CREATE INDEX pending_links ON edges(lookup);

CREATE VIRTUAL TABLE document_fts USING fts5(
    title, body, path_search, title_parts, body_parts,
    tokenize = "unicode61 remove_diacritics 2 tokenchars '_-'",
    prefix = '3 4'
);
CREATE VIRTUAL TABLE vocabulary USING fts5vocab(document_fts, 'row');
CREATE VIRTUAL TABLE document_cjk_fts USING fts5(
    title, body, path_search, tokenize = 'unicode61'
);
INSERT INTO document_fts(document_fts, rank) VALUES ('rank', 'bm25(8,1,3,5,0.75)');
INSERT INTO document_cjk_fts(document_cjk_fts, rank) VALUES ('rank', 'bm25(8,1,3)');

CREATE TABLE usage (
    document_id INTEGER PRIMARY KEY REFERENCES documents ON DELETE CASCADE,
    verified_successes INTEGER NOT NULL DEFAULT 0,
    verified_failures INTEGER NOT NULL DEFAULT 0,
    recent INTEGER NOT NULL DEFAULT 0,
    last_use TEXT,
    last_verified TEXT
);
CREATE TABLE code_drift (
    document_id INTEGER PRIMARY KEY REFERENCES documents ON DELETE CASCADE,
    blob_oid TEXT NOT NULL
);
PRAGMA user_version = 2;
