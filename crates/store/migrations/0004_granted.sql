-- Why a request was allowed without asking: the owner had allowed everything
-- in this run, for an hour, or in general. NULL if they decided it themselves.
ALTER TABLE approvals ADD COLUMN granted TEXT CHECK (granted IN ('run', 'hour', 'yolo'));

-- The agent may do everything without asking, wherever its work comes from.
ALTER TABLE agents ADD COLUMN yolo INTEGER NOT NULL DEFAULT 0 CHECK (yolo IN (0, 1));
