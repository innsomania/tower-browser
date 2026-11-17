-- Site permissions the user chose to remember (camera, microphone, location,
-- notifications). `kind` is a stable text name chosen by the caller; `allow`
-- is 1 for allowed and 0 for blocked; `updated` is Unix milliseconds.
CREATE TABLE site_permissions (
    origin TEXT NOT NULL,
    kind TEXT NOT NULL,
    allow INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    PRIMARY KEY (origin, kind)
);
