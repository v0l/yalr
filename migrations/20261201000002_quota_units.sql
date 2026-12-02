ALTER TABLE request_log
    ADD COLUMN quota_units DOUBLE NULL,
    ADD COLUMN cost_usd_micro BIGINT NULL,
    ADD COLUMN quota_pct_at_start DOUBLE NULL,
    ADD COLUMN quota_pct_at_end DOUBLE NULL,
    ADD COLUMN quota_window VARCHAR(32) NULL;

CREATE TABLE provider_unit_weights (
    provider_id BIGINT NOT NULL PRIMARY KEY,
    input DOUBLE NOT NULL DEFAULT 1,
    cache_write DOUBLE NOT NULL DEFAULT 1.25,
    cache_read DOUBLE NOT NULL DEFAULT 0.1,
    output DOUBLE NOT NULL DEFAULT 5,
    request DOUBLE NOT NULL DEFAULT 0,
    per_second DOUBLE NOT NULL DEFAULT 0,
    updated_at DATETIME(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)
) DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_uca1400_as_cs;
