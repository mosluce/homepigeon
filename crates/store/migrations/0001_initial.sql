-- Times are Unix milliseconds. Columns holding message content, replies or tool
-- input are nullable so that history can be erased while ids stay for dedup.

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

-- At most one owner.
CREATE TABLE owner (
    singleton  INTEGER PRIMARY KEY CHECK (singleton = 1),
    channel_id TEXT NOT NULL,
    sender_id  TEXT NOT NULL,
    paired_at  INTEGER NOT NULL
) STRICT;

-- Events are stored before the channel is told they were received.
CREATE TABLE events (
    id           INTEGER PRIMARY KEY,
    channel_id   TEXT NOT NULL,
    event_id     TEXT NOT NULL,
    sender_id    TEXT NOT NULL,
    chat_id      TEXT NOT NULL,
    kind         TEXT NOT NULL CHECK (kind IN ('text', 'action', 'unsupported')),
    body         TEXT,
    reply_token  TEXT,
    occurred_at  INTEGER NOT NULL,
    received_at  INTEGER NOT NULL,
    processed_at INTEGER,
    UNIQUE (channel_id, event_id)
) STRICT;
CREATE INDEX events_unprocessed ON events (id) WHERE processed_at IS NULL;

-- The agent conversation that each chat continues.
CREATE TABLE sessions (
    channel_id  TEXT NOT NULL,
    chat_id     TEXT NOT NULL,
    session_id  TEXT NOT NULL,
    working_dir TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (channel_id, chat_id)
) STRICT;

CREATE TABLE runs (
    id          INTEGER PRIMARY KEY,
    event_id    INTEGER NOT NULL UNIQUE REFERENCES events (id) ON DELETE CASCADE,
    channel_id  TEXT NOT NULL,
    chat_id     TEXT NOT NULL,
    state       TEXT NOT NULL CHECK (state IN
                    ('queued', 'running', 'succeeded', 'failed', 'stopped', 'interrupted', 'expired')),
    session_id  TEXT,
    error       TEXT,
    created_at  INTEGER NOT NULL,
    started_at  INTEGER,
    finished_at INTEGER,
    CHECK ((finished_at IS NULL) = (state IN ('queued', 'running')))
) STRICT;
-- Only one run at a time.
CREATE UNIQUE INDEX runs_one_running ON runs (state) WHERE state = 'running';
CREATE INDEX runs_queued ON runs (id) WHERE state = 'queued';

-- Tool servers that a run had to do without.
CREATE TABLE run_tool_servers (
    run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    name   TEXT NOT NULL,
    status TEXT NOT NULL,
    PRIMARY KEY (run_id, name)
) STRICT;

-- Everything said to the owner waits here until the channel accepts it.
CREATE TABLE outbox (
    id           INTEGER PRIMARY KEY,
    run_id       INTEGER REFERENCES runs (id) ON DELETE CASCADE,
    channel_id   TEXT NOT NULL,
    chat_id      TEXT NOT NULL,
    body         TEXT,
    state        TEXT NOT NULL DEFAULT 'pending'
                     CHECK (state IN ('pending', 'sending', 'uncertain', 'delivered')),
    -- Long messages are delivered in parts, one for each reply.
    next_page    INTEGER NOT NULL DEFAULT 0,
    -- How often the channel definitely refused it.
    rejections   INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL,
    delivered_at INTEGER,
    CHECK ((delivered_at IS NULL) = (state <> 'delivered'))
) STRICT;
CREATE INDEX outbox_run ON outbox (run_id);
CREATE INDEX outbox_undelivered ON outbox (channel_id, chat_id, id) WHERE state <> 'delivered';

CREATE TABLE approvals (
    id         TEXT PRIMARY KEY,
    run_id     INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
    tool       TEXT NOT NULL,
    input      TEXT,
    state      TEXT NOT NULL DEFAULT 'pending'
                   CHECK (state IN ('pending', 'allowed', 'denied', 'timed_out', 'void')),
    created_at INTEGER NOT NULL,
    decided_at INTEGER,
    CHECK ((decided_at IS NULL) = (state = 'pending'))
) STRICT;
CREATE INDEX approvals_run ON approvals (run_id);
