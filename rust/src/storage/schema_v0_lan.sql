-- SPDX-License-Identifier: AGPL-3.0-only

-- The released LAN-only version zero schema from tests/test_migration.py.
CREATE TABLE displays (
        id TEXT PRIMARY KEY, agent_url TEXT NOT NULL, agent_fingerprint TEXT NOT NULL,
        display_id TEXT NOT NULL, label TEXT NOT NULL, ticket TEXT NOT NULL UNIQUE,
        token BLOB, state TEXT NOT NULL, url TEXT NOT NULL DEFAULT '',
        power TEXT NOT NULL DEFAULT 'on', revision INTEGER NOT NULL DEFAULT 0,
        last_error TEXT NOT NULL DEFAULT '', success_views INTEGER NOT NULL DEFAULT 0);

CREATE TABLE users (
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
        totp_secret BLOB, totp_last_step INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL);

CREATE TABLE auth_sessions (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL,
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);

CREATE TABLE auth_challenges (
        id_hash TEXT PRIMARY KEY, account TEXT NOT NULL, expires_at INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0);
