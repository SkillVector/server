-- SQLx decodes *_bin columns as bytes. Only opaque lookup keys need binary collation.
CREATE TABLE users (
 sort_id BIGINT NOT NULL AUTO_INCREMENT UNIQUE,
 id VARCHAR(255) PRIMARY KEY, email VARCHAR(255) NOT NULL, password_hash TEXT NOT NULL,
 role VARCHAR(32) NOT NULL CHECK (role IN ('student','teacher','alumni','recruiter')),
 display_name TEXT NOT NULL, major TEXT, grade TEXT, graduation_year INTEGER,
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL, disabled_at TEXT,
 student_no VARCHAR(32), teacher_id VARCHAR(255), must_change_password BOOLEAN NOT NULL DEFAULT FALSE,
 student_no_key VARBINARY(128) GENERATED ALWAYS AS (student_no) STORED,
 activation_hash VARCHAR(255) COLLATE utf8mb4_bin, activation_expires_at BIGINT, email_verified_at TEXT,
 UNIQUE KEY users_email (email), UNIQUE KEY users_teacher_student (teacher_id, student_no_key),
 UNIQUE KEY users_activation (activation_hash), KEY users_by_teacher (teacher_id),
 CONSTRAINT users_teacher_fk FOREIGN KEY (teacher_id) REFERENCES users(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE oidc_authorization_codes (
 id VARCHAR(255) PRIMARY KEY, code_hash VARCHAR(255) COLLATE utf8mb4_bin NOT NULL UNIQUE, client_id TEXT NOT NULL,
 user_id VARCHAR(255) NOT NULL, redirect_uri TEXT NOT NULL, scope TEXT NOT NULL, nonce TEXT,
 code_challenge TEXT NOT NULL, expires_at BIGINT NOT NULL, created_at BIGINT NOT NULL, consumed_at BIGINT,
 KEY oidc_codes_expiry (expires_at),
 CONSTRAINT oidc_codes_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE sessions (
 token_hash VARCHAR(255) COLLATE utf8mb4_bin PRIMARY KEY, user_id VARCHAR(255) NOT NULL, expires_at BIGINT NOT NULL,
 KEY sessions_user (user_id), KEY sessions_expiry (expires_at),
 CONSTRAINT sessions_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE jobs (
 sort_id BIGINT NOT NULL AUTO_INCREMENT UNIQUE,
 id VARCHAR(255) PRIMARY KEY, created_by VARCHAR(255) NOT NULL, company_name TEXT NOT NULL, title TEXT NOT NULL,
 location TEXT NOT NULL, description TEXT NOT NULL, contact TEXT NOT NULL,
 created_at VARCHAR(19) NOT NULL DEFAULT (UTC_TIMESTAMP()),
 delivery VARCHAR(300) NOT NULL DEFAULT '未指定', KEY jobs_by_recruiter (created_by),
 CONSTRAINT jobs_recruiter_fk FOREIGN KEY (created_by) REFERENCES users(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE conversations (
 id VARCHAR(255) PRIMARY KEY, user_id VARCHAR(255) NOT NULL,
 CONSTRAINT conversations_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE exchanges (
 id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY, conversation_id VARCHAR(255) NOT NULL, question TEXT NOT NULL, answer TEXT NOT NULL,
 KEY conversation_history (conversation_id,id),
 CONSTRAINT exchanges_conversation_fk FOREIGN KEY (conversation_id) REFERENCES conversations(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE skill_entries (
 id VARCHAR(255) PRIMARY KEY, user_id VARCHAR(255) NOT NULL, name TEXT NOT NULL, description TEXT NOT NULL,
 created_at VARCHAR(19) NOT NULL DEFAULT (UTC_TIMESTAMP()),
 updated_at VARCHAR(19) NOT NULL DEFAULT (UTC_TIMESTAMP()),
 KEY skill_entries_by_user (user_id,updated_at),
 CONSTRAINT skill_entries_user_fk FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
CREATE TABLE login_settings (id INTEGER PRIMARY KEY, frontend_url TEXT NOT NULL, CONSTRAINT login_settings_id CHECK(id=1)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
