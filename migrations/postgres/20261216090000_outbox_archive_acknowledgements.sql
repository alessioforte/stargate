ALTER TABLE outbox_events ADD COLUMN ack_outcome TEXT
    CHECK (ack_outcome IN ('stored', 'duplicate', 'dead_lettered'));
ALTER TABLE outbox_events ADD COLUMN ack_reason TEXT CHECK (octet_length(ack_reason) <= 128);
ALTER TABLE outbox_events ADD COLUMN acked_at TIMESTAMPTZ;
ALTER TABLE outbox_events ADD COLUMN publish_attempts INTEGER NOT NULL DEFAULT 0
    CHECK (publish_attempts >= 0);
ALTER TABLE outbox_events ADD COLUMN next_publish_at TIMESTAMPTZ;

CREATE INDEX idx_outbox_events_republish ON outbox_events ((COALESCE(next_publish_at, published_at)), seq)
    WHERE published_at IS NOT NULL AND ack_outcome IS NULL;
CREATE INDEX idx_outbox_events_archived ON outbox_events (acked_at, seq)
    WHERE ack_outcome IN ('stored', 'duplicate');
CREATE INDEX idx_outbox_events_dead_lettered ON outbox_events (seq)
    WHERE ack_outcome = 'dead_lettered';
