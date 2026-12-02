CREATE TABLE provider_quota_history (
    provider VARCHAR(255) NOT NULL,
    `window` VARCHAR(32) NOT NULL,
    sampled_at_ms BIGINT NOT NULL,
    used_pct DOUBLE NOT NULL,
    remaining BIGINT NULL,
    limit_units BIGINT NULL,
    resets_at_ms BIGINT NULL,
    status VARCHAR(32) NOT NULL,
    PRIMARY KEY (provider, `window`, sampled_at_ms),
    KEY idx_quota_history_reset (provider, `window`, resets_at_ms)
) DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_uca1400_as_cs;
