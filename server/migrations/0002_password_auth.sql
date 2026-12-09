-- Email + Password authentication table (PBKDF2-HMAC-SHA256 salted hash)

CREATE TABLE IF NOT EXISTS password_identities (
    email TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    password_hash TEXT NOT NULL,
    password_salt TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
