PRAGMA foreign_keys = ON;

-- Separate cold encrypted snapshot payloads from hot control-plane metadata in `sync_items`
-- so frequent queue/status queries never scan multi-megabyte ciphertext pages.
CREATE TABLE sync_item_payloads (
    sync_key TEXT PRIMARY KEY NOT NULL REFERENCES sync_items(sync_key) ON DELETE CASCADE,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

INSERT INTO sync_item_payloads (sync_key, nonce, ciphertext, created_at, updated_at)
SELECT sync_key, nonce, ciphertext, created_at, updated_at
FROM sync_items
WHERE nonce IS NOT NULL AND ciphertext IS NOT NULL;

ALTER TABLE sync_items ADD COLUMN has_payload INTEGER NOT NULL DEFAULT 0;

UPDATE sync_items
SET has_payload = 1
WHERE nonce IS NOT NULL AND ciphertext IS NOT NULL;

ALTER TABLE sync_items DROP COLUMN nonce;
ALTER TABLE sync_items DROP COLUMN ciphertext;

-- Per-target monotonic outbound push watermarks turn outbound delivery and pending-count
-- queries from O(N history) anti-joins into O(k pending) range seeks.
CREATE TABLE sync_target_cursors (
    target_id TEXT PRIMARY KEY NOT NULL,
    realtime_push_cursor INTEGER NOT NULL DEFAULT 0,
    backfill_push_cursor INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX idx_sync_items_ready_realtime_seq
ON sync_items(local_seq DESC, payload_updated_at_ms DESC, manual_share DESC, sync_key)
WHERE prep_state = 'ready'
  AND has_payload = 1
  AND item_key IS NOT NULL
  AND local_seq > 0
  AND (history_backfill = 0 OR manual_share = 1);

CREATE INDEX idx_sync_items_ready_backfill_seq
ON sync_items(local_seq DESC, payload_updated_at_ms DESC, sync_key)
WHERE prep_state = 'ready'
  AND has_payload = 1
  AND item_key IS NOT NULL
  AND local_seq > 0
  AND history_backfill = 1
  AND manual_share = 0;

CREATE INDEX idx_sync_item_blobs_cloud_pending
ON sync_item_blobs(sync_key, local_available, blob_id, size)
WHERE optional = 0 AND cloud_available = 0;

INSERT INTO sync_target_cursors (
    target_id, realtime_push_cursor, backfill_push_cursor, created_at, updated_at
)
SELECT
    targets.target_id,
    COALESCE(
        (
            SELECT MIN(s.local_seq) - 1
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = targets.target_id
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND (s.history_backfill = 0 OR s.manual_share = 1)
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
        ),
        (
            SELECT COALESCE(MAX(s.local_seq), 0)
            FROM sync_items s
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND (s.history_backfill = 0 OR s.manual_share = 1)
        )
    ),
    COALESCE(
        (
            SELECT MIN(s.local_seq) - 1
            FROM sync_items s
            LEFT JOIN sync_item_targets t
              ON t.sync_key = s.sync_key AND t.target_id = targets.target_id
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.history_backfill = 1
              AND s.manual_share = 0
              AND (t.target_id IS NULL OR t.pushed_local_seq < s.local_seq)
        ),
        (
            SELECT COALESCE(MAX(s.local_seq), 0)
            FROM sync_items s
            WHERE s.prep_state = 'ready'
              AND s.has_payload = 1
              AND s.item_key IS NOT NULL
              AND s.local_seq > 0
              AND s.history_backfill = 1
              AND s.manual_share = 0
        )
    ),
    strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
    strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
FROM (
    SELECT 'cloud' AS target_id
    UNION
    SELECT 'peer:' || device_id AS target_id FROM sync_peers
) AS targets;
