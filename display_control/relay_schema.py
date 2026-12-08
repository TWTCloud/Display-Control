"""Additive relay storage; the numbered migration owns backup and transaction."""

from __future__ import annotations

import sqlite3


def migrate_relay(db: sqlite3.Connection, now: int) -> None:
    """Keep relay approvals apart from provider announcements and consumer grants."""
    db.execute("""CREATE TABLE relay_resources (
        id TEXT PRIMARY KEY NOT NULL CHECK(typeof(id) = 'text' AND length(id) > 0),
        workspace_id TEXT NOT NULL, owner_id TEXT NOT NULL,
        resource_id TEXT NOT NULL CHECK(typeof(resource_id) = 'text' AND length(resource_id) > 0),
        definition TEXT NOT NULL CHECK(typeof(definition) = 'text' AND
            CASE WHEN json_valid(definition) THEN json_type(definition) = 'object' ELSE 0 END),
        announced_digest TEXT NOT NULL CHECK(typeof(announced_digest) = 'text' AND
            length(announced_digest) = 64 AND instr(announced_digest, char(0)) = 0 AND
            announced_digest NOT GLOB '*[^0-9a-f]*'),
        approved_digest TEXT NOT NULL DEFAULT '' CHECK(typeof(approved_digest) = 'text' AND
            (approved_digest = '' OR (length(approved_digest) = 64 AND
                instr(approved_digest, char(0)) = 0 AND
                approved_digest NOT GLOB '*[^0-9a-f]*'))),
        enabled INTEGER NOT NULL DEFAULT 0 CHECK(typeof(enabled) = 'integer' AND enabled IN (0, 1)),
        generation INTEGER NOT NULL DEFAULT 1 CHECK(typeof(generation) = 'integer' AND
            generation BETWEEN 1 AND 9007199254740991),
        host_label TEXT NOT NULL UNIQUE CHECK(typeof(host_label) = 'text' AND
            length(host_label) = 16 AND instr(host_label, char(0)) = 0 AND
            host_label NOT GLOB '*[^a-z2-7]*'),
        created_at INTEGER NOT NULL CHECK(typeof(created_at) = 'integer'),
        updated_at INTEGER NOT NULL CHECK(typeof(updated_at) = 'integer'),
        UNIQUE(owner_id, resource_id),
        CHECK(enabled = 0 OR (approved_digest <> '' AND approved_digest = announced_digest)))""")
    db.execute("""CREATE TABLE relay_assignments (
        workspace_id TEXT NOT NULL, screen_id TEXT NOT NULL, resource_key TEXT NOT NULL,
        nonce BLOB NOT NULL CHECK(typeof(nonce) = 'blob' AND length(nonce) = 32),
        created_at INTEGER NOT NULL CHECK(typeof(created_at) = 'integer'),
        PRIMARY KEY(screen_id, resource_key))""")
    db.execute("CREATE INDEX relay_resources_workspace_owner ON relay_resources (workspace_id,owner_id)")
    db.execute("CREATE INDEX relay_assignments_workspace_resource "
               "ON relay_assignments (workspace_id,resource_key)")

    # Controller connections deliberately leave foreign_keys disabled. These guards still
    # enforce ownership and dependency order; deletion remains explicit in the caller's TX.
    db.execute("""CREATE TRIGGER relay_resources_owner_insert BEFORE INSERT ON relay_resources
        WHEN NOT EXISTS (SELECT 1 FROM displays JOIN workspaces ON workspaces.id=displays.workspace_id
            WHERE displays.id=NEW.owner_id AND displays.workspace_id=NEW.workspace_id
                AND displays.transport='remote')
        BEGIN SELECT RAISE(ABORT, 'relay owner must be a remote display in the workspace'); END""")
    db.execute("""CREATE TRIGGER relay_resources_identity_update
        BEFORE UPDATE OF id,workspace_id,owner_id,resource_id,host_label ON relay_resources
        WHEN NEW.id IS NOT OLD.id OR NEW.workspace_id IS NOT OLD.workspace_id OR
            NEW.owner_id IS NOT OLD.owner_id OR NEW.resource_id IS NOT OLD.resource_id OR
            NEW.host_label IS NOT OLD.host_label
        BEGIN SELECT RAISE(ABORT, 'relay resource identity never changes'); END""")
    # REPLACE suppresses delete triggers unless recursive_triggers is enabled. Guard its
    # conflicts before SQLite can remove a referenced row. An opaque-host collision remains
    # a no-op, including for INSERT ... ON CONFLICT(host_label) DO NOTHING.
    db.execute("""CREATE TRIGGER relay_resources_identity_insert BEFORE INSERT ON relay_resources
        BEGIN
            SELECT CASE WHEN EXISTS (SELECT 1 FROM relay_resources WHERE
                (id=NEW.id AND (workspace_id IS NOT NEW.workspace_id OR owner_id IS NOT NEW.owner_id
                    OR resource_id IS NOT NEW.resource_id OR host_label IS NOT NEW.host_label)) OR
                (id IS NOT NEW.id AND owner_id=NEW.owner_id AND resource_id=NEW.resource_id))
                THEN RAISE(ABORT, 'relay resource identity never changes') END;
            SELECT CASE WHEN EXISTS (SELECT 1 FROM relay_resources
                WHERE host_label=NEW.host_label AND id IS NOT NEW.id)
                THEN RAISE(IGNORE) END;
        END""")
    db.execute("""CREATE TRIGGER relay_assignments_scope_insert BEFORE INSERT ON relay_assignments
        WHEN NOT EXISTS (SELECT 1 FROM displays WHERE id=NEW.screen_id
            AND workspace_id=NEW.workspace_id AND transport='remote') OR
            NOT EXISTS (SELECT 1 FROM relay_resources WHERE id=NEW.resource_key
                AND workspace_id=NEW.workspace_id)
        BEGIN SELECT RAISE(ABORT, 'relay assignment must stay in its remote workspace'); END""")
    db.execute("""CREATE TRIGGER relay_assignments_identity_update
        BEFORE UPDATE OF workspace_id,screen_id,resource_key ON relay_assignments
        WHEN NEW.workspace_id IS NOT OLD.workspace_id OR NEW.screen_id IS NOT OLD.screen_id OR
            NEW.resource_key IS NOT OLD.resource_key
        BEGIN SELECT RAISE(ABORT, 'relay assignment identity never changes'); END""")
    db.execute("""CREATE TRIGGER relay_resources_assignments_delete BEFORE DELETE ON relay_resources
        WHEN EXISTS (SELECT 1 FROM relay_assignments WHERE resource_key=OLD.id)
        BEGIN SELECT RAISE(ABORT, 'remove relay assignments before their resource'); END""")
    db.execute("""CREATE TRIGGER relay_displays_dependants_delete BEFORE DELETE ON displays
        WHEN EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=OLD.id) OR
            EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=OLD.id)
        BEGIN SELECT RAISE(ABORT, 'remove relay dependencies before their display'); END""")
    db.execute("""CREATE TRIGGER relay_displays_identity_update
        BEFORE UPDATE OF id,workspace_id,transport ON displays
        WHEN (NEW.id IS NOT OLD.id OR NEW.workspace_id IS NOT OLD.workspace_id OR
            NEW.transport IS NOT 'remote') AND
            (EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=OLD.id) OR
                EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=OLD.id))
        BEGIN SELECT RAISE(ABORT, 'referenced relay display must keep its remote identity'); END""")
    db.execute("""CREATE TRIGGER relay_displays_dependants_insert BEFORE INSERT ON displays
        WHEN EXISTS (SELECT 1 FROM displays WHERE
            ((id=NEW.id AND (workspace_id IS NOT NEW.workspace_id OR NEW.transport IS NOT 'remote'))
                OR (id IS NOT NEW.id AND ticket=NEW.ticket)) AND
            (EXISTS (SELECT 1 FROM relay_resources WHERE owner_id=displays.id) OR
                EXISTS (SELECT 1 FROM relay_assignments WHERE screen_id=displays.id)))
        BEGIN SELECT RAISE(ABORT, 'referenced relay display must keep its remote identity'); END""")
    db.execute("""CREATE TRIGGER relay_workspaces_dependants_delete BEFORE DELETE ON workspaces
        WHEN EXISTS (SELECT 1 FROM relay_resources WHERE workspace_id=OLD.id) OR
            EXISTS (SELECT 1 FROM relay_assignments WHERE workspace_id=OLD.id)
        BEGIN SELECT RAISE(ABORT, 'remove relay dependencies before their workspace'); END""")
    db.execute("""CREATE TRIGGER relay_workspaces_identity_update BEFORE UPDATE OF id ON workspaces
        WHEN NEW.id IS NOT OLD.id AND
            (EXISTS (SELECT 1 FROM relay_resources WHERE workspace_id=OLD.id) OR
                EXISTS (SELECT 1 FROM relay_assignments WHERE workspace_id=OLD.id))
        BEGIN SELECT RAISE(ABORT, 'referenced relay workspace identity never changes'); END""")
