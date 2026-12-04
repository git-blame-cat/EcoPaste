use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{Row, SqlitePool};

use super::{blob_meta::load_item_blobs, cursors::rewind_push_cursors_on, PendingCloudBlobUpload};
use crate::repository::CLOUD_TARGET;

/// One unuploaded content blob belonging to a LAN-routed or metadata-only Cloud item that can
/// be verified against the Hub without re-uploading attachment bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCloudBlobCheck {
    pub sync_key: String,
    pub blob_id: String,
    pub size: u64,
}

/// Summary of local item promotions after verifying blobs already stored on the Cloud Hub.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CloudBlobVerifyPromotion {
    pub promoted_items: usize,
    pub needs_control_push: bool,
}

/// Lists non-optional unuploaded blobs for deferred-blob or metadata-only Cloud items so
/// existing Hub storage can be confirmed via `CheckCloudBlobs`.
pub async fn pending_cloud_blob_verifications(
    pool: &SqlitePool,
    include_sensitive: bool,
    limit: u16,
) -> Result<Vec<PendingCloudBlobCheck>> {
    let effective_limit = i64::from(limit.max(1));
    let rows = sqlx::query(
        r#"
        SELECT DISTINCT s.sync_key, b.blob_id, b.size, s.payload_updated_at_ms, s.local_seq
        FROM sync_item_blobs b
        JOIN sync_items s
          ON s.sync_key = b.sync_key
        LEFT JOIN sync_item_targets t
          ON t.sync_key = s.sync_key AND t.target_id = 'cloud'
        WHERE b.optional = 0
          AND b.cloud_available = 0
          AND b.size > 0
          AND s.prep_state = 'ready'
          AND s.has_payload = 1
          AND s.deleted = 0
          AND (? OR s.is_sensitive = 0 OR s.manual_share = 1)
          AND s.cloud_blob_policy NOT IN ('blocked', 'canceled')
          AND (
              (t.target_id = 'cloud' AND t.confirmed_content = 'metadata')
              OR (
                  s.origin = 'local'
                  AND (
                      t.target_id IS NULL
                      OR (t.confirmed_content = 'none' AND s.cloud_blob_policy = 'defer')
                  )
              )
          )
        ORDER BY s.payload_updated_at_ms DESC, s.local_seq DESC, b.blob_id ASC
        LIMIT ?
        "#,
    )
    .bind(include_sensitive)
    .bind(effective_limit)
    .fetch_all(pool)
    .await
    .context("query sync blobs needing cloud availability verification")?;

    let mut checks = Vec::with_capacity(rows.len());
    for row in rows {
        let size = u64::try_from(row.try_get::<i64, _>("size")?).unwrap_or(0);
        if size == 0 {
            continue;
        }
        checks.push(PendingCloudBlobCheck {
            sync_key: row.try_get("sync_key")?,
            blob_id: row.try_get("blob_id")?,
            size,
        });
    }
    Ok(checks)
}

/// Marks Hub-confirmed blobs available and promotes complete metadata-only items to confirmed
/// Cloud completion (or queues their metadata push when never pushed to Cloud).
pub async fn promote_cloud_blobs_available(
    pool: &SqlitePool,
    available_blob_ids: &[String],
) -> Result<CloudBlobVerifyPromotion> {
    if available_blob_ids.is_empty() {
        return Ok(CloudBlobVerifyPromotion::default());
    }

    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin promoting existing cloud blobs")?;
    let now = Utc::now();

    let mut affected_query = sqlx::QueryBuilder::new(
        "SELECT DISTINCT sync_key FROM sync_item_blobs WHERE optional = 0 AND cloud_available = 0 AND blob_id IN (",
    );
    let mut separated = affected_query.separated(", ");
    for blob_id in available_blob_ids {
        separated.push_bind(blob_id);
    }
    affected_query.push(")");
    let affected_sync_keys: Vec<String> = affected_query
        .build_query_scalar()
        .fetch_all(&mut *transaction)
        .await
        .context("list items affected by verified cloud blobs")?;

    let mut mark =
        sqlx::QueryBuilder::new("UPDATE sync_item_blobs SET cloud_available = 1, updated_at = ");
    mark.push_bind(now)
        .push(" WHERE cloud_available = 0 AND blob_id IN (");
    let mut separated = mark.separated(", ");
    for blob_id in available_blob_ids {
        separated.push_bind(blob_id);
    }
    mark.push(")");
    mark.build()
        .execute(&mut *transaction)
        .await
        .context("mark verified cloud blobs available")?;

    let mut promotion = CloudBlobVerifyPromotion::default();
    for sync_key in affected_sync_keys {
        let missing_blobs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sync_item_blobs \
             WHERE sync_key = ? AND optional = 0 AND cloud_available = 0",
        )
        .bind(&sync_key)
        .fetch_one(&mut *transaction)
        .await
        .context("count remaining unuploaded blobs after cloud verification")?;
        if missing_blobs > 0 {
            continue;
        }

        let Some((origin, current_local_seq, cloud_blob_policy)): Option<(String, i64, String)> =
            sqlx::query_as(
                "SELECT origin, local_seq, cloud_blob_policy \
                 FROM sync_items WHERE sync_key = ? AND prep_state = 'ready' AND deleted = 0",
            )
            .bind(&sync_key)
            .fetch_optional(&mut *transaction)
            .await
            .context("load sync item for cloud verification promotion")?
        else {
            continue;
        };

        if matches!(cloud_blob_policy.as_str(), "blocked" | "canceled") {
            continue;
        }

        let existing_target: Option<(String, i64)> = sqlx::query_as(
            "SELECT confirmed_content, pushed_local_seq \
             FROM sync_item_targets WHERE sync_key = ? AND target_id = 'cloud'",
        )
        .bind(&sync_key)
        .fetch_optional(&mut *transaction)
        .await
        .context("load cloud target for cloud verification promotion")?;

        if let Some((confirmed_content, pushed_local_seq)) = existing_target {
            if confirmed_content == "metadata" {
                let still_current = pushed_local_seq >= current_local_seq;
                sqlx::query(
                    r#"
                    UPDATE sync_item_targets
                    SET confirmed_content = 'complete',
                        last_error = NULL,
                        updated_at = ?
                    WHERE sync_key = ? AND target_id = 'cloud'
                    "#,
                )
                .bind(now)
                .bind(&sync_key)
                .execute(&mut *transaction)
                .await
                .context("promote metadata-only cloud target to complete")?;

                promotion.promoted_items += 1;
                if !still_current {
                    rewind_push_cursors_on(
                        &mut transaction,
                        Some(CLOUD_TARGET),
                        current_local_seq,
                        now,
                    )
                    .await?;
                    promotion.needs_control_push = true;
                }
                continue;
            }
            if confirmed_content == "complete" {
                continue;
            }
        }

        if origin == "local" {
            let effective_seq = if current_local_seq <= 0 {
                let local_seq =
                    ecopaste_core::db::sync_items::next_local_seq_on(&mut transaction).await?;
                sqlx::query(
                    "UPDATE sync_items SET local_seq = ?, updated_at = ? WHERE sync_key = ?",
                )
                .bind(local_seq)
                .bind(now)
                .bind(&sync_key)
                .execute(&mut *transaction)
                .await
                .context("assign local_seq for cloud-present blobs")?;
                local_seq
            } else {
                current_local_seq
            };
            rewind_push_cursors_on(&mut transaction, Some(CLOUD_TARGET), effective_seq, now)
                .await?;
            promotion.promoted_items += 1;
            promotion.needs_control_push = true;
        }
    }

    transaction
        .commit()
        .await
        .context("commit existing cloud blob verification promotions")?;
    Ok(promotion)
}

/// Lists local items that still have un-uploaded content blobs desired on the Cloud Hub.
/// Ordered realtime-first (`history_backfill ASC, payload_updated_at_ms DESC`). When
/// `realtime_only` is `true`, only freshly captured or manually shared items are returned for the
/// dedicated VIP upload worker.
pub async fn pending_cloud_blob_uploads(
    pool: &SqlitePool,
    realtime_only: bool,
    limit: u16,
) -> Result<Vec<PendingCloudBlobUpload>> {
    let rows = sqlx::query(
        r#"
        SELECT DISTINCT s.sync_key, s.item_id, s.kind, s.history_backfill, s.manual_share,
               s.payload_updated_at_ms, s.local_seq
        FROM sync_item_blobs b
        JOIN sync_items s ON s.sync_key = b.sync_key
        WHERE b.optional = 0
          AND b.cloud_available = 0
          AND b.local_available = 1
          AND s.prep_state = 'ready'
          AND s.deleted = 0
          AND (
              (s.origin = 'local' AND s.cloud_blob_policy IN ('auto', 'requested'))
              OR s.cloud_blob_policy = 'requested'
          )
          AND (? = 0 OR s.history_backfill = 0 OR s.manual_share = 1)
        ORDER BY s.manual_share DESC,
                 s.history_backfill ASC,
                 s.payload_updated_at_ms DESC,
                 s.local_seq DESC
        LIMIT ?
        "#,
    )
    .bind(i64::from(realtime_only))
    .bind(i64::from(limit.max(1)))
    .fetch_all(pool)
    .await
    .context("list pending cloud blob uploads")?;

    let mut uploads = Vec::with_capacity(rows.len());
    for row in rows {
        let sync_key: String = row.try_get("sync_key")?;
        let blobs = load_item_blobs(pool, &sync_key)
            .await?
            .into_iter()
            .filter(|blob| !blob.optional && !blob.cloud_available && blob.local_available)
            .collect::<Vec<_>>();
        if blobs.is_empty() {
            continue;
        }
        uploads.push(PendingCloudBlobUpload {
            sync_key,
            item_id: row.try_get("item_id")?,
            kind: row.try_get("kind")?,
            history_backfill: row.try_get("history_backfill")?,
            manual_share: row.try_get("manual_share")?,
            payload_updated_at_ms: row.try_get("payload_updated_at_ms")?,
            blobs,
        });
    }
    Ok(uploads)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudBlobAvailableOutcome {
    pub completed: bool,
    pub needs_control_push: bool,
}

/// Marks one content blob uploaded to Cloud and promotes the cloud target to `Complete` once all blobs land.
pub async fn mark_blob_cloud_available(
    pool: &SqlitePool,
    sync_key: &str,
    blob_id: &str,
) -> Result<CloudBlobAvailableOutcome> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin marking cloud blob available")?;
    let now = Utc::now();
    sqlx::query(
        "UPDATE sync_item_blobs SET cloud_available = 1, updated_at = ? \
         WHERE sync_key = ? AND blob_id = ?",
    )
    .bind(now)
    .bind(sync_key)
    .bind(blob_id)
    .execute(&mut *transaction)
    .await
    .context("mark sync item blob cloud_available")?;

    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sync_item_blobs \
         WHERE sync_key = ? AND optional = 0 AND cloud_available = 0",
    )
    .bind(sync_key)
    .fetch_one(&mut *transaction)
    .await
    .context("count remaining cloud blobs for item")?;

    let (completed, needs_control_push) = if remaining == 0 {
        let current_seq: i64 =
            sqlx::query_scalar("SELECT local_seq FROM sync_items WHERE sync_key = ?")
                .bind(sync_key)
                .fetch_optional(&mut *transaction)
                .await?
                .unwrap_or(0);
        let existing_target: Option<(String, i64)> = sqlx::query_as(
            "SELECT confirmed_content, pushed_local_seq FROM sync_item_targets \
             WHERE sync_key = ? AND target_id = 'cloud'",
        )
        .bind(sync_key)
        .fetch_optional(&mut *transaction)
        .await?;
        let needs_push = if let Some((confirmed_content, pushed_local_seq)) = existing_target {
            if pushed_local_seq > 0 || confirmed_content != "none" {
                sqlx::query(
                    r#"
                    UPDATE sync_item_targets
                    SET confirmed_content = 'complete',
                        last_error = NULL,
                        updated_at = ?
                    WHERE sync_key = ? AND target_id = 'cloud'
                    "#,
                )
                .bind(now)
                .bind(sync_key)
                .execute(&mut *transaction)
                .await
                .context("promote cloud target to complete")?;
                (true, pushed_local_seq < current_seq)
            } else {
                // Metadata has not been accepted by the Hub yet; let the control plane push it.
                (false, true)
            }
        } else {
            // No Hub metadata record exists yet; let the control plane push it first.
            (false, true)
        };
        if needs_push.1 && current_seq > 0 {
            rewind_push_cursors_on(&mut transaction, Some(CLOUD_TARGET), current_seq, now).await?;
        }
        needs_push
    } else {
        (false, false)
    };
    transaction
        .commit()
        .await
        .context("commit cloud blob availability")?;
    Ok(CloudBlobAvailableOutcome {
        completed,
        needs_control_push,
    })
}
