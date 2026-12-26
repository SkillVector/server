CREATE TABLE IF NOT EXISTS users (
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
    activation_hash TEXT,
    activation_expires_at INTEGER,
    email_verified_at TEXT,
    UNIQUE (teacher_id, student_no)
);
CREATE UNIQUE INDEX IF NOT EXISTS users_activation ON users(activation_hash) WHERE activation_hash IS NOT NULL;
CREATE INDEX IF NOT EXISTS users_by_teacher ON users(teacher_id);

CREATE TABLE IF NOT EXISTS oidc_authorization_codes (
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
CREATE INDEX IF NOT EXISTS oidc_authorization_codes_expiry_idx ON oidc_authorization_codes(expires_at);

CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_user ON sessions(user_id);
CREATE INDEX IF NOT EXISTS sessions_expiry ON sessions(expires_at);

CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY NOT NULL,
    created_by TEXT NOT NULL REFERENCES users(id),
    company_name TEXT NOT NULL,
    title TEXT NOT NULL,
    location TEXT NOT NULL,
    description TEXT NOT NULL,
    contact TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    delivery TEXT NOT NULL DEFAULT '未指定'
);
CREATE INDEX IF NOT EXISTS jobs_by_recruiter ON jobs(created_by);

CREATE TABLE IF NOT EXISTS conversations (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS exchanges (
    id INTEGER PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    question TEXT NOT NULL,
    answer TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS conversation_history ON exchanges(conversation_id, id);

CREATE TABLE IF NOT EXISTS skill_entries (
    id TEXT NOT NULL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS skill_entries_by_user ON skill_entries(user_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS login_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    frontend_url TEXT NOT NULL
);
