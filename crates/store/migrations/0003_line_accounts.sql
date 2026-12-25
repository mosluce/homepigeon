-- The official accounts that the owner linked. A removed one stays for as long
-- as the history needs its name. Ids are never used again.
CREATE TABLE line_accounts (
    channel_id           TEXT PRIMARY KEY,
    -- The id that LINE gives the account itself.
    bot_user_id          TEXT NOT NULL,
    basic_id             TEXT NOT NULL,
    name                 TEXT NOT NULL,
    -- Whether LINE has reached this computer with the current settings.
    verified             INTEGER NOT NULL DEFAULT 0 CHECK (verified IN (0, 1)),
    -- The last two webhook URLs set by us, one per line.
    webhook_ours         TEXT,
    -- The URL of another service that the owner agreed to replace.
    webhook_consent      TEXT,
    -- The URL that was replaced, for the owner to look up.
    webhook_replaced     TEXT,
    -- The default rich menu that ours replaced.
    menu_replaced        TEXT,
    push                 TEXT,
    -- When the quota was found to be used up, in Unix seconds.
    push_quota_exhausted TEXT,
    created_at           INTEGER NOT NULL,
    removed_at           INTEGER,
    -- Its secrets still have to be deleted.
    secrets_left         INTEGER NOT NULL DEFAULT 0 CHECK (secrets_left IN (0, 1))
) STRICT;
CREATE UNIQUE INDEX line_accounts_linked ON line_accounts (bot_user_id) WHERE removed_at IS NULL;

-- There was at most one, which keeps the id that everything else refers to.
INSERT INTO line_accounts
    (channel_id, bot_user_id, basic_id, name, verified, webhook_ours, webhook_consent,
     webhook_replaced, menu_replaced, push, push_quota_exhausted, created_at)
SELECT 'line', value ->> 'user_id', value ->> 'basic_id', value ->> 'name',
       EXISTS (SELECT 1 FROM settings WHERE key = 'link_verified' AND value = 'yes'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'line_webhook_ours'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'line_webhook_consent'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'line_webhook_replaced'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'line_rich_menu_replaced'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'push'),
       (SELECT nullif(value, '') FROM settings WHERE key = 'push_quota_exhausted'),
       unixepoch() * 1000
FROM settings WHERE key = 'line_account' AND json_valid(value);

DELETE FROM settings WHERE key IN
    ('line_account', 'link_verified', 'line_webhook_ours', 'line_webhook_consent',
     'line_webhook_replaced', 'line_rich_menu_replaced', 'push', 'push_quota_exhausted');

-- At most one owner for each account.
ALTER TABLE owner RENAME TO only_owner;
CREATE TABLE owner (
    channel_id TEXT PRIMARY KEY REFERENCES line_accounts (channel_id) ON DELETE CASCADE,
    sender_id  TEXT NOT NULL,
    paired_at  INTEGER NOT NULL
) STRICT;
INSERT INTO owner (channel_id, sender_id, paired_at)
SELECT channel_id, sender_id, paired_at FROM only_owner
WHERE channel_id IN (SELECT channel_id FROM line_accounts);
DROP TABLE only_owner;

-- An agent answers in accounts that exist.
DELETE FROM channel_agents WHERE channel_id NOT IN (SELECT channel_id FROM line_accounts);

-- Only one run at a time in each account.
DROP INDEX runs_one_running;
CREATE UNIQUE INDEX runs_one_running ON runs (channel_id) WHERE state = 'running';
