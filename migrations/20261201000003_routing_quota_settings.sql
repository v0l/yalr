ALTER TABLE routing_config
    ADD COLUMN quota_tiebreak BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN quota_warn_hours DOUBLE NULL;
