-- The owner can stop a job run. The harness sees the request and ends the agent's process.
ALTER TABLE job_runs ADD COLUMN stop_requested INTEGER NOT NULL DEFAULT 0;
