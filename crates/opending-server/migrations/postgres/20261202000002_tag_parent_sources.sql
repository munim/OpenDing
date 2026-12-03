-- Sparse parent intent. Keep it when either tag disappears from the materialized projection.
CREATE TABLE tag_parent_sources (
    tag_id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    parent_id TEXT
);

CREATE INDEX idx_tag_parent_sources_owner_id ON tag_parent_sources (owner_id);
