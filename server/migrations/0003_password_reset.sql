-- Email OTP password reset & server-managed encrypted sync key (zero Recovery Key friction)

ALTER TABLE users ADD COLUMN managed_sync_key TEXT;

CREATE TABLE IF NOT EXISTS password_resets (
    email TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
