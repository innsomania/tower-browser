-- Saved logins. `password` holds an encrypted blob made by the caller; this
-- database never sees a plain password.
CREATE TABLE logins (
    id INTEGER PRIMARY KEY,
    origin TEXT NOT NULL,
    username TEXT NOT NULL,
    password BLOB NOT NULL,
    created INTEGER NOT NULL,
    last_used INTEGER,
    UNIQUE(origin, username)
);
CREATE INDEX logins_origin ON logins(origin);
