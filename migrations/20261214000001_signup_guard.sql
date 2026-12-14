ALTER TABLE users
    ADD COLUMN IF NOT EXISTS signup_ip VARCHAR(64) NULL,
    ADD KEY IF NOT EXISTS idx_users_signup_ip (signup_ip, created_at);

CREATE TABLE IF NOT EXISTS pow_spent (
    id VARCHAR(64) NOT NULL PRIMARY KEY,
    expires_at DATETIME(3) NOT NULL,
    KEY idx_pow_spent_expires (expires_at)
) DEFAULT CHARSET = utf8mb4 COLLATE = utf8mb4_uca1400_as_cs;
