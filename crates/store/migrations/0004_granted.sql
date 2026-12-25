-- Why a request was allowed without asking: the owner had allowed everything
-- in this run, for an hour, or in general. NULL if they decided it themselves.
ALTER TABLE approvals ADD COLUMN granted TEXT CHECK (granted IN ('run', 'hour', 'yolo'));

-- Everything in the account is allowed without asking. Ends with its owner.
ALTER TABLE line_accounts ADD COLUMN yolo INTEGER NOT NULL DEFAULT 0 CHECK (yolo IN (0, 1));
