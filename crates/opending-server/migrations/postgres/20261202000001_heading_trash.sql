-- Heading soft-trash support and cascade restore links (PostgreSQL)

ALTER TABLE headings ADD COLUMN IF NOT EXISTS trashed_at BIGINT;

CREATE INDEX IF NOT EXISTS idx_headings_project_trashed
    ON headings (project_id, trashed_at);

CREATE TABLE IF NOT EXISTS heading_trash_links (
    heading_id TEXT NOT NULL REFERENCES headings(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (heading_id, task_id)
);

CREATE INDEX IF NOT EXISTS idx_heading_trash_links_task_id
    ON heading_trash_links (task_id);
