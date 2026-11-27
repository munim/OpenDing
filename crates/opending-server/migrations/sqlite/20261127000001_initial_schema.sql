-- OpenDing Server Initial Schema (SQLite WAL)
-- All calendar dates are stored as TEXT in ISO-8601 YYYY-MM-DD format.
-- All instants are stored as INTEGER UTC epoch milliseconds.

-- ============================================================================
-- Users & Authentication
-- ============================================================================

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    email TEXT NOT NULL UNIQUE,
    username TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    password_hash TEXT,
    role TEXT NOT NULL DEFAULT 'member' CHECK (role IN ('admin', 'member')),
    disabled_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS user_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    user_agent TEXT,
    ip_address TEXT,
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER,
    last_used_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_user_sessions_user_id
    ON user_sessions (user_id);

CREATE TABLE IF NOT EXISTS oidc_identities (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    subject TEXT NOT NULL,
    email TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (provider, subject)
);

CREATE INDEX IF NOT EXISTS idx_oidc_identities_user_id
    ON oidc_identities (user_id);

CREATE TABLE IF NOT EXISTS personal_access_tokens (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_prefix TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    expires_at INTEGER,
    revoked_at INTEGER,
    last_used_at INTEGER,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pat_user_id
    ON personal_access_tokens (user_id);

-- ============================================================================
-- Workspace Entities
-- ============================================================================

CREATE TABLE IF NOT EXISTS areas (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_by TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_areas_owner_id
    ON areas (owner_id);

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    area_id TEXT REFERENCES areas(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    planning_state TEXT NOT NULL DEFAULT 'active' CHECK (planning_state IN ('active', 'scheduled', 'someday')),
    start_date TEXT,
    deadline TEXT,
    evening_intent INTEGER NOT NULL DEFAULT 0 CHECK (evening_intent IN (0, 1)),
    lifecycle_status TEXT NOT NULL DEFAULT 'open' CHECK (lifecycle_status IN ('open', 'completed', 'canceled')),
    lifecycle_at INTEGER,
    logged_at INTEGER,
    trashed_at INTEGER,
    created_by TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_projects_owner_trashed
    ON projects (owner_id, trashed_at);

CREATE INDEX IF NOT EXISTS idx_projects_area_id
    ON projects (area_id);

CREATE TABLE IF NOT EXISTS headings (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    archived_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_headings_project_id
    ON headings (project_id);

CREATE TABLE IF NOT EXISTS repeat_templates (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    target_kind TEXT NOT NULL CHECK (target_kind IN ('task', 'project')),
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    area_id TEXT REFERENCES areas(id) ON DELETE SET NULL,
    project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    heading_id TEXT REFERENCES headings(id) ON DELETE SET NULL,
    mode TEXT NOT NULL CHECK (mode IN ('fixed_schedule', 'after_completion')),
    cadence_json TEXT NOT NULL,
    deadline_offset_days INTEGER,
    reminder_time TEXT,
    end_date TEXT,
    paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
    stopped_at INTEGER,
    created_by TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_repeat_templates_owner_id
    ON repeat_templates (owner_id);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    processing_state TEXT NOT NULL DEFAULT 'inbox' CHECK (processing_state IN ('inbox', 'processed')),
    area_id TEXT REFERENCES areas(id) ON DELETE SET NULL,
    project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    heading_id TEXT REFERENCES headings(id) ON DELETE SET NULL,
    deadline TEXT,
    effort_minutes INTEGER,
    lifecycle_status TEXT NOT NULL DEFAULT 'open' CHECK (lifecycle_status IN ('open', 'completed', 'canceled')),
    lifecycle_at INTEGER,
    logged_at INTEGER,
    trashed_at INTEGER,
    assignee_id TEXT,
    created_by TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    completed_by TEXT,
    repeat_template_id TEXT REFERENCES repeat_templates(id) ON DELETE SET NULL,
    occurrence_date TEXT,
    source_url TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tasks_owner_trashed
    ON tasks (owner_id, trashed_at);

CREATE INDEX IF NOT EXISTS idx_tasks_project_heading
    ON tasks (project_id, heading_id);

CREATE INDEX IF NOT EXISTS idx_tasks_area_id
    ON tasks (area_id);

CREATE INDEX IF NOT EXISTS idx_tasks_deadline
    ON tasks (deadline);

CREATE TABLE IF NOT EXISTS checklist_items (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    completed INTEGER NOT NULL DEFAULT 0 CHECK (completed IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_checklist_items_task_id
    ON checklist_items (task_id);

CREATE TABLE IF NOT EXISTS tags (
    id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    parent_id TEXT REFERENCES tags(id) ON DELETE SET NULL,
    shortcut_slot INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tags_owner_id
    ON tags (owner_id);

CREATE TABLE IF NOT EXISTS item_tags (
    item_type TEXT NOT NULL CHECK (item_type IN ('area', 'project', 'task')),
    item_id TEXT NOT NULL,
    tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (item_type, item_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_item_tags_tag_id
    ON item_tags (tag_id);

CREATE TABLE IF NOT EXISTS reminders (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    local_time TEXT NOT NULL,
    timezone TEXT NOT NULL,
    state_status TEXT NOT NULL DEFAULT 'pending' CHECK (state_status IN ('pending', 'delivered', 'snoozed', 'dismissed')),
    state_at INTEGER,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_reminders_task_id
    ON reminders (task_id);

CREATE INDEX IF NOT EXISTS idx_reminders_state
    ON reminders (state_status, state_at);

CREATE TABLE IF NOT EXISTS user_task_plans (
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    planning_state TEXT NOT NULL DEFAULT 'active' CHECK (planning_state IN ('active', 'scheduled', 'someday')),
    start_date TEXT,
    evening_intent INTEGER NOT NULL DEFAULT 0 CHECK (evening_intent IN (0, 1)),
    today_order TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, task_id)
);

CREATE INDEX IF NOT EXISTS idx_user_task_plans_user_start
    ON user_task_plans (user_id, start_date);

CREATE TABLE IF NOT EXISTS order_entries (
    context_kind TEXT NOT NULL CHECK (context_kind IN ('inbox', 'area', 'project', 'heading', 'checklist', 'tags', 'personal_today')),
    context_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    position TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (context_kind, context_id, item_id)
);

CREATE INDEX IF NOT EXISTS idx_order_entries_context_pos
    ON order_entries (context_kind, context_id, position, item_id);

-- ============================================================================
-- Full-Text Search (FTS5)
-- Standalone index keyed by task_id UNINDEXED so VACUUM never breaks rowids.
-- ============================================================================

CREATE VIRTUAL TABLE IF NOT EXISTS tasks_fts USING fts5(
    task_id UNINDEXED,
    title,
    notes,
    tokenize = 'unicode61'
);

CREATE TRIGGER IF NOT EXISTS trg_tasks_fts_insert
AFTER INSERT ON tasks
BEGIN
    INSERT INTO tasks_fts (task_id, title, notes)
    VALUES (new.id, new.title, new.notes);
END;

CREATE TRIGGER IF NOT EXISTS trg_tasks_fts_update
AFTER UPDATE OF title, notes ON tasks
BEGIN
    DELETE FROM tasks_fts WHERE task_id = old.id;
    INSERT INTO tasks_fts (task_id, title, notes)
    VALUES (new.id, new.title, new.notes);
END;

CREATE TRIGGER IF NOT EXISTS trg_tasks_fts_delete
AFTER DELETE ON tasks
BEGIN
    DELETE FROM tasks_fts WHERE task_id = old.id;
END;

-- ============================================================================
-- Container Sharing & Invites
-- ============================================================================

CREATE TABLE IF NOT EXISTS resource_shares (
    resource_type TEXT NOT NULL CHECK (resource_type IN ('area', 'project')),
    resource_id TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    granted_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (resource_type, resource_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_resource_shares_user
    ON resource_shares (user_id, resource_type);

CREATE TABLE IF NOT EXISTS share_invites (
    id TEXT PRIMARY KEY NOT NULL,
    resource_type TEXT NOT NULL CHECK (resource_type IN ('area', 'project')),
    resource_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('owner', 'editor', 'viewer')),
    token_hash TEXT NOT NULL UNIQUE,
    created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    max_uses INTEGER,
    use_count INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER,
    revoked_at INTEGER,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_share_invites_resource
    ON share_invites (resource_type, resource_id);

-- ============================================================================
-- Sync Op-Log, Field Clocks & Compaction Watermarks
-- ============================================================================

CREATE TABLE IF NOT EXISTS sync_ops (
    server_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id TEXT NOT NULL UNIQUE,
    scope_key TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    actor_type TEXT NOT NULL DEFAULT 'human' CHECK (actor_type IN ('human', 'agent', 'integration')),
    client_timestamp INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    received_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sync_ops_scope_seq
    ON sync_ops (scope_key, server_seq);

CREATE INDEX IF NOT EXISTS idx_sync_ops_entity
    ON sync_ops (entity_type, entity_id);

CREATE TABLE IF NOT EXISTS entity_field_clocks (
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    field_name TEXT NOT NULL,
    hlc_timestamp INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    op_id TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_id, field_name)
);

CREATE TABLE IF NOT EXISTS sync_watermarks (
    scope_key TEXT PRIMARY KEY NOT NULL,
    compacted_before_seq INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);

-- ============================================================================
-- Integrations
-- ============================================================================

CREATE TABLE IF NOT EXISTS external_refs (
    id TEXT PRIMARY KEY NOT NULL,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    external_url TEXT NOT NULL,
    remote_status TEXT,
    sync_mode TEXT NOT NULL DEFAULT 'link_only' CHECK (sync_mode IN ('link_only', 'two_way_complete')),
    metadata_json TEXT NOT NULL DEFAULT '{}',
    last_synced_at INTEGER,
    UNIQUE (provider, external_id, task_id)
);

CREATE INDEX IF NOT EXISTS idx_external_refs_task_id
    ON external_refs (task_id);

CREATE INDEX IF NOT EXISTS idx_external_refs_provider_ext
    ON external_refs (provider, external_id);

CREATE TABLE IF NOT EXISTS calendar_feeds (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound')),
    name TEXT NOT NULL,
    source_url TEXT,
    token_hash TEXT UNIQUE,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    etag TEXT,
    last_synced_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_calendar_feeds_user_id
    ON calendar_feeds (user_id);

CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    secret TEXT NOT NULL,
    events_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_webhooks_user_id
    ON webhooks (user_id);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
    id TEXT PRIMARY KEY NOT NULL,
    webhook_id TEXT NOT NULL REFERENCES webhooks(id) ON DELETE CASCADE,
    event_type TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'delivered', 'failed')),
    attempt_count INTEGER NOT NULL DEFAULT 0,
    response_status INTEGER,
    response_body TEXT,
    next_attempt_at INTEGER,
    delivered_at INTEGER,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_webhook
    ON webhook_deliveries (webhook_id, created_at);

CREATE INDEX IF NOT EXISTS idx_webhook_deliveries_pending
    ON webhook_deliveries (status, next_attempt_at);

CREATE TABLE IF NOT EXISTS email_inboxes (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    address_token_hash TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL,
    target_project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_email_inboxes_user_id
    ON email_inboxes (user_id);
