-- Thinking effort for a job's agent. NULL means the CLI's own default.
ALTER TABLE job_settings ADD COLUMN effort TEXT;
ALTER TABLE job_runs ADD COLUMN effort TEXT;
