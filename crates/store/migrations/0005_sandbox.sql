-- The agent sees only its own directory and the folders below. Agents from
-- before this may need more than that, so they stay as they are.
ALTER TABLE agents ADD COLUMN sandbox INTEGER NOT NULL DEFAULT 0 CHECK (sandbox IN (0, 1));

-- What the owner shares with one agent. Only used in the sandbox.
CREATE TABLE agent_folders (
    agent_id INTEGER NOT NULL REFERENCES agents (id) ON DELETE CASCADE,
    path     TEXT NOT NULL,
    writable INTEGER NOT NULL DEFAULT 0 CHECK (writable IN (0, 1)),
    PRIMARY KEY (agent_id, path)
) STRICT;

-- Why stopped_runs is set: the same agent sees less than before, and not that
-- another one answers.
ALTER TABLE channel_agents ADD COLUMN narrowed INTEGER NOT NULL DEFAULT 0
    CHECK (narrowed IN (0, 1));
