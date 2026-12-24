ALTER TABLE video_jobs
    ADD COLUMN api_key_id BIGINT NULL,
    ADD COLUMN request_id VARCHAR(64) NOT NULL DEFAULT '',
    ADD COLUMN settled_at DATETIME(3) NULL,
    ADD INDEX idx_video_jobs_unsettled (settled_at, created_at);

UPDATE video_jobs SET settled_at = created_at;
