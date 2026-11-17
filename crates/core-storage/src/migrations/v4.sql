-- Several windows: every window has its own tab strip and active tab.
-- Old sessions (one strip) become window 0.
CREATE TABLE session_windows (
    window INTEGER PRIMARY KEY,
    active_index INTEGER
);
INSERT INTO session_windows(window, active_index)
    SELECT 0, active_index FROM session_meta;
CREATE TABLE session_tabs_v4 (
    window INTEGER NOT NULL,
    position INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    pinned INTEGER NOT NULL,
    PRIMARY KEY (window, position)
);
INSERT INTO session_tabs_v4(window, position, url, title, pinned)
    SELECT 0, position, url, title, pinned FROM session_tabs;
DROP TABLE session_tabs;
ALTER TABLE session_tabs_v4 RENAME TO session_tabs;
DROP TABLE session_meta;
