-- An agent as the owner knows it: a name, the program that does the work and
-- the directory it works in. Ids are never used again.
CREATE TABLE agents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    -- Checked by the program, so that new kinds need no new table.
    kind        TEXT NOT NULL,
    working_dir TEXT NOT NULL,
    created_at  INTEGER NOT NULL
) STRICT;

-- Which agent answers in a channel.
CREATE TABLE channel_agents (
    channel_id   TEXT PRIMARY KEY,
    agent_id     INTEGER NOT NULL REFERENCES agents (id) ON DELETE RESTRICT,
    -- Set when the agent was changed, until the owner is told: how many runs
    -- that stopped.
    stopped_runs INTEGER
) STRICT;

ALTER TABLE runs ADD COLUMN agent_id INTEGER REFERENCES agents (id) ON DELETE SET NULL;
-- The name of the agent, once it was removed.
ALTER TABLE runs ADD COLUMN removed_agent TEXT;

-- Before there was a choice, it was always this one.
INSERT INTO settings (key, value)
SELECT 'agent_kind', 'claude' FROM settings WHERE key = 'agent_program'
ON CONFLICT (key) DO NOTHING;
-- Who chose a directory was past the check of the computer.
INSERT INTO settings (key, value)
SELECT 'environment_confirmed', 'yes' FROM settings WHERE key = 'working_dir'
ON CONFLICT (key) DO NOTHING;

INSERT INTO agents (name, kind, working_dir, created_at)
SELECT CASE chosen.value WHEN 'codex' THEN 'Codex' ELSE 'Claude Code' END,
       chosen.value, dir.value, unixepoch() * 1000
FROM settings AS chosen JOIN settings AS dir ON dir.key = 'working_dir'
WHERE chosen.key = 'agent_kind' AND chosen.value IN ('claude', 'codex');
INSERT INTO channel_agents (channel_id, agent_id) SELECT 'line', id FROM agents;

-- Conversations of Codex had a mark. Those of the other agent could not be
-- continued before either.
DELETE FROM sessions
WHERE NOT EXISTS (SELECT 1 FROM agents)
   OR (substr(session_id, 1, 6) = 'codex:') <> (SELECT kind = 'codex' FROM agents);
UPDATE sessions SET session_id = substr(session_id, 7) WHERE substr(session_id, 1, 6) = 'codex:';
UPDATE runs SET agent_id = (SELECT id FROM agents) WHERE state IN ('queued', 'running');

-- From here on this is only what the setup is about, before there is an agent.
DELETE FROM settings WHERE key = 'working_dir'
                        OR (key = 'agent_kind' AND EXISTS (SELECT 1 FROM agents));
