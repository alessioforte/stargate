CREATE TABLE store_cleanup (
    id TEXT PRIMARY KEY,
    resource_kind TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    next_attempt_at TIMESTAMPTZ NOT NULL,
    attempts BIGINT NOT NULL DEFAULT 0,
    completed_at TIMESTAMPTZ
);
CREATE INDEX store_cleanup_pending ON store_cleanup (next_attempt_at, id) WHERE completed_at IS NULL;
CREATE INDEX store_cleanup_resource ON store_cleanup (resource_kind, resource_id) WHERE completed_at IS NULL;
CREATE INDEX store_cleanup_completed ON store_cleanup (completed_at) WHERE completed_at IS NOT NULL;
