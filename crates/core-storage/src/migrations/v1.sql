CREATE TABLE urls (
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL DEFAULT '',
    visit_count INTEGER NOT NULL DEFAULT 0,
    last_visit INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE visits (
    id INTEGER PRIMARY KEY,
    url_id INTEGER NOT NULL REFERENCES urls(id) ON DELETE CASCADE,
    visited_at INTEGER NOT NULL
);
CREATE INDEX visits_url_id ON visits(url_id);
CREATE INDEX visits_visited_at ON visits(visited_at);
CREATE INDEX urls_last_visit ON urls(last_visit);

CREATE VIRTUAL TABLE urls_fts USING fts5(url, title, content='urls', content_rowid='id');
CREATE TRIGGER urls_ai AFTER INSERT ON urls BEGIN
    INSERT INTO urls_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;
CREATE TRIGGER urls_ad AFTER DELETE ON urls BEGIN
    INSERT INTO urls_fts(urls_fts, rowid, url, title) VALUES ('delete', old.id, old.url, old.title);
END;
CREATE TRIGGER urls_au AFTER UPDATE ON urls BEGIN
    INSERT INTO urls_fts(urls_fts, rowid, url, title) VALUES ('delete', old.id, old.url, old.title);
    INSERT INTO urls_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;

CREATE TABLE bookmarks (
    id INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES bookmarks(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('folder', 'bookmark')),
    title TEXT NOT NULL,
    url TEXT,
    position INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK ((kind = 'folder') = (url IS NULL))
);
CREATE INDEX bookmarks_parent ON bookmarks(parent_id, position);
CREATE INDEX bookmarks_url ON bookmarks(url);

CREATE TABLE session_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_index INTEGER
);
CREATE TABLE session_tabs (
    position INTEGER PRIMARY KEY,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    pinned INTEGER NOT NULL
);
