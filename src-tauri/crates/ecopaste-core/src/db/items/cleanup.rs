use anyhow::Context;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::core::Result;
use crate::db::models::ClipboardKind;

const HISTORY_CLEANUP_BATCH_SIZE: i64 = 256;

/// The same protection predicate is compiled into the age, count and capacity queries.
macro_rules! evictable_history {
    () => {
        "is_pinned = 0 AND is_favorite = 0 AND NOT EXISTS (
            SELECT 1 FROM sync_active_transfers active
            WHERE active.item_id = clipboard_items.id
        ) AND NOT EXISTS (
            SELECT 1 FROM sync_items sync_row
            WHERE sync_row.item_id = clipboard_items.id
              AND julianday(sync_row.updated_at) > julianday('now', '-24 hours')
              AND (
                  (sync_row.manual_share = 1 AND sync_row.prep_state <> 'ready')
                  OR (
                      sync_row.prep_state = 'ready'
                      AND sync_row.deleted = 0
                      AND (
                          sync_row.cloud_blob_policy = 'requested'
                          OR (sync_row.manual_share = 1 AND sync_row.origin = 'local')
                      )
                      AND (
                          (sync_row.local_seq > 0 AND NOT EXISTS (
                              SELECT 1 FROM sync_item_targets target
                              WHERE target.sync_key = sync_row.sync_key
                                AND target.pushed_local_seq >= sync_row.local_seq
                          ))
                          OR (
                              sync_row.cloud_blob_policy IN ('auto', 'requested')
                              AND EXISTS (
                                  SELECT 1 FROM sync_item_blobs blob
                                  WHERE blob.sync_key = sync_row.sync_key
                                    AND blob.optional = 0
                                    AND blob.cloud_available = 0
                                    AND blob.local_available = 1
                              )
                          )
                      )
                  )
              )
        )"
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteItemOutcome {
    pub image_file_name: Option<String>,
}

/// 删除单条记录并记录墓碑。
pub async fn delete_item(pool: &SqlitePool, id: &str) -> Result<Option<DeleteItemOutcome>> {
    let mut transaction = pool
        .begin()
        .await
        .context("begin clipboard item deletion")?;
    let row = sqlx::query_as::<_, (ClipboardKind, String, String, bool)>(
        "DELETE FROM clipboard_items WHERE id = ? RETURNING kind, content, sync_key, is_sensitive",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .context("failed to delete clipboard item")?;

    let Some((kind, content, sync_key, is_sensitive)) = row else {
        transaction
            .commit()
            .await
            .context("commit empty clipboard item deletion")?;
        return Ok(None);
    };

    crate::db::sync_items::mark_local_deleted_on(&mut transaction, &sync_key, is_sensitive).await?;
    transaction
        .commit()
        .await
        .context("commit clipboard item deletion")?;
    let image_file_name = image_file_name(kind, content);
    Ok(Some(DeleteItemOutcome { image_file_name }))
}

/// 取被删行里需要连带删除的图片文件名：kind 为 image 时 `content` 即文件名，否则 `None`。
fn image_file_name(kind: ClipboardKind, content: String) -> Option<String> {
    (kind == ClipboardKind::Image).then_some(content)
}

/// 批量删除，返回实际删除行数；`ids` 为空时不发查询。
#[allow(dead_code)]
pub async fn delete_items(pool: &SqlitePool, ids: &[String]) -> Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }

    let mut qb: QueryBuilder<Sqlite> =
        QueryBuilder::new("DELETE FROM clipboard_items WHERE id IN (");
    let mut separated = qb.separated(", ");
    for id in ids {
        separated.push_bind(id);
    }
    qb.push(")");

    let result = qb
        .build()
        .execute(pool)
        .await
        .context("failed to delete clipboard items")?;
    Ok(result.rows_affected())
}

/// 历史清理的结果：删除行数 + 其中图片记录的落盘文件名（供调用方删图）。
#[derive(Debug, Default)]
pub struct CleanupOutcome {
    pub removed: u64,
    pub image_files: Vec<String>,
}

/// 历史清理：按时间和条数裁剪，保留置顶、收藏与保护期内的手动分享。
/// 返回删除行数与被删图片的文件名。`older_than = None` 跳过时长清理；`max_count = None` 或 `Some(0)` 跳过条数清理。
pub async fn cleanup_history(
    pool: &SqlitePool,
    older_than: Option<chrono::DateTime<chrono::Utc>>,
    max_count: Option<u32>,
) -> Result<CleanupOutcome> {
    let max_count = max_count.filter(|count| *count > 0);
    if older_than.is_none() && max_count.is_none() {
        return Ok(CleanupOutcome::default());
    }

    let mut transaction = pool
        .begin()
        .await
        .context("failed to begin clipboard history cleanup")?;
    let mut outcome = CleanupOutcome::default();

    if let Some(cutoff) = older_than {
        loop {
            let rows = sqlx::query_scalar::<_, Option<String>>(concat!(
                "DELETE FROM clipboard_items WHERE id IN ( \
                     SELECT id FROM clipboard_items \
                     WHERE ",
                evictable_history!(),
                " AND created_at < ? \
                     LIMIT ? \
                 ) \
                 RETURNING CASE WHEN kind = ? THEN content ELSE NULL END"
            ))
            .bind(cutoff)
            .bind(HISTORY_CLEANUP_BATCH_SIZE)
            .bind(ClipboardKind::Image)
            .fetch_all(&mut *transaction)
            .await
            .context("failed to cleanup clipboard items by retention")?;
            if absorb_cleanup_rows(&mut outcome, rows) < HISTORY_CLEANUP_BATCH_SIZE as usize {
                break;
            }
        }
    }

    if let Some(max) = max_count {
        // 仅在非置顶 / 非收藏集合内按 created_at DESC 保留前 max 条，多余的删除。
        loop {
            let rows = sqlx::query_scalar::<_, Option<String>>(concat!(
                "DELETE FROM clipboard_items WHERE id IN ( \
                     SELECT id FROM clipboard_items \
                     WHERE ",
                evictable_history!(),
                " \
                     ORDER BY created_at DESC \
                     LIMIT ? OFFSET ? \
                 ) \
                 RETURNING CASE WHEN kind = ? THEN content ELSE NULL END"
            ))
            .bind(HISTORY_CLEANUP_BATCH_SIZE)
            .bind(max as i64)
            .bind(ClipboardKind::Image)
            .fetch_all(&mut *transaction)
            .await
            .context("failed to cleanup clipboard items by max_count")?;
            if absorb_cleanup_rows(&mut outcome, rows) < HISTORY_CLEANUP_BATCH_SIZE as usize {
                break;
            }
        }
    }

    transaction
        .commit()
        .await
        .context("failed to commit clipboard history cleanup")?;
    Ok(outcome)
}

/// Deletes an oldest-first prefix atomically. Managed resources and images with unknown sizes form
/// a remeasurement boundary; external file cards use their database footprint and stay batched.
pub async fn evict_oldest_history(
    pool: &SqlitePool,
    excess_bytes: u64,
    managed_reference_prefix: &str,
) -> Result<CleanupOutcome> {
    let rows = sqlx::query_scalar::<_, Option<String>>(concat!(
        "WITH oldest AS MATERIALIZED (
            SELECT id, updated_at, created_at,
                CASE WHEN kind = 'text' THEN MAX(1, length(CAST(content AS BLOB))
                    + COALESCE(length(CAST(search_text AS BLOB)), 0)
                    + COALESCE(length(CAST(note AS BLOB)), 0))
                    WHEN kind = 'image' AND size > 0 THEN MIN(size, ?1)
                    WHEN kind = 'files' AND instr(content, ?2) = 0 THEN
                        MAX(1, length(CAST(content AS BLOB))
                            + COALESCE(length(CAST(search_text AS BLOB)), 0)
                            + COALESCE(length(CAST(note AS BLOB)), 0))
                    ELSE ?1 END AS bytes
            FROM clipboard_items WHERE ", evictable_history!(), "
            ORDER BY updated_at, created_at, id LIMIT ?3
        ), ranked AS (
            SELECT id, SUM(bytes) OVER (ORDER BY updated_at, created_at, id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS previous_bytes
            FROM oldest
        )
        DELETE FROM clipboard_items WHERE id IN (
            SELECT id FROM ranked WHERE COALESCE(previous_bytes, 0) < ?1
        ) RETURNING CASE WHEN kind = 'image' THEN content ELSE NULL END"
    ))
    .bind(i64::try_from(excess_bytes).unwrap_or(i64::MAX))
    .bind(managed_reference_prefix)
    .bind(HISTORY_CLEANUP_BATCH_SIZE)
    .fetch_all(pool).await.context("evict oldest local clipboard records")?;
    let mut outcome = CleanupOutcome::default();
    absorb_cleanup_rows(&mut outcome, rows);
    Ok(outcome)
}

/// 只保留批量删除返回的图片文件名；文本行仅以 `NULL` 计数，不把正文载入内存。
fn absorb_cleanup_rows(outcome: &mut CleanupOutcome, rows: Vec<Option<String>>) -> usize {
    let removed = rows.len();
    outcome.removed += removed as u64;
    outcome.image_files.extend(rows.into_iter().flatten());
    removed
}

/// 清空记录，返回删除行数与被删图片文件名；未显式删除的收藏 / 置顶项会保留。
pub async fn clear_items(
    pool: &SqlitePool,
    delete_favorites: bool,
    delete_pinned: bool,
) -> Result<CleanupOutcome> {
    let mut transaction = pool.begin().await.context("begin clipboard item clear")?;
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("DELETE FROM clipboard_items");

    let mut has_condition = false;
    if !delete_favorites {
        qb.push(" WHERE is_favorite = 0");
        has_condition = true;
    }
    if !delete_pinned {
        qb.push(if has_condition { " AND " } else { " WHERE " });
        qb.push("is_pinned = 0");
    }
    qb.push(" RETURNING kind, content, sync_key, is_sensitive");

    let rows = qb
        .build_query_as::<(ClipboardKind, String, String, bool)>()
        .fetch_all(&mut *transaction)
        .await
        .context("failed to clear clipboard items")?;

    let mut outcome = CleanupOutcome::default();
    for (kind, content, sync_key, is_sensitive) in rows {
        outcome.removed += 1;
        if let Some(file_name) = image_file_name(kind, content) {
            outcome.image_files.push(file_name);
        }
        crate::db::sync_items::mark_local_deleted_on(&mut transaction, &sync_key, is_sensitive)
            .await?;
    }
    transaction
        .commit()
        .await
        .context("commit clipboard item clear")?;
    Ok(outcome)
}
