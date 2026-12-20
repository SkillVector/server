-- SQLite requires a table rebuild to extend the role CHECK. Move the child
-- table too so the FK cascade cannot discard outstanding authorization codes.
ALTER TABLE users RENAME TO old_users;
CREATE TABLE users (
    id TEXT NOT NULL PRIMARY KEY,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('student', 'teacher', 'alumni', 'recruiter')),
    display_name TEXT NOT NULL,
    major TEXT,
    grade TEXT,
    graduation_year INTEGER,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    disabled_at TEXT,
    student_no TEXT,
    teacher_id TEXT REFERENCES users(id),
    must_change_password INTEGER NOT NULL DEFAULT 0,
    UNIQUE (teacher_id, student_no)
);
INSERT INTO users (id,email,password_hash,role,display_name,major,grade,graduation_year,created_at,updated_at,disabled_at)
SELECT id,email,password_hash,role,display_name,major,grade,graduation_year,created_at,updated_at,disabled_at FROM old_users;

ALTER TABLE oidc_authorization_codes RENAME TO old_codes;
CREATE TABLE oidc_authorization_codes (
    id TEXT NOT NULL PRIMARY KEY,
    code_hash TEXT NOT NULL UNIQUE,
    client_id TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    redirect_uri TEXT NOT NULL,
    scope TEXT NOT NULL,
    nonce TEXT,
    code_challenge TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    consumed_at INTEGER
);
INSERT INTO oidc_authorization_codes SELECT * FROM old_codes;
DROP TABLE old_codes;
DROP TABLE old_users;
CREATE INDEX oidc_authorization_codes_expiry_idx ON oidc_authorization_codes(expires_at);

CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE INDEX sessions_user ON sessions(user_id);
CREATE INDEX sessions_expiry ON sessions(expires_at);
