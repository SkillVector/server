-- Existing accounts retain their password and sign-in state.
ALTER TABLE users ADD COLUMN activation_hash TEXT;
ALTER TABLE users ADD COLUMN activation_expires_at INTEGER;
ALTER TABLE users ADD COLUMN email_verified_at TEXT;
CREATE UNIQUE INDEX users_activation ON users(activation_hash) WHERE activation_hash IS NOT NULL;
CREATE INDEX users_by_teacher ON users(teacher_id);

CREATE TABLE login_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    frontend_url TEXT NOT NULL
);
