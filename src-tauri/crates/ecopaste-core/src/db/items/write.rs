use anyhow::Context;
use chrono::Utc;
use sqlx::{SqliteConnection, SqlitePool};

use super::UpsertResult;
use crate::core::Result;
use crate::db::models::{ClipboardItem, ClipboardKind};

/// Persists one local capture and its synchronization intent in the same SQLite transaction.
/// Returns its history identity and whether sync was staged, including carried manual-share intent.
pub async fn upsert_item_with_sync_outbox(
    pool: &SqlitePool,
    item: &ClipboardItem,
    sync_options: Option<crate::db::sync_items::ContentSyncOptions>,
) -> Result<(UpsertResult, bool)> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin local clipboard upsert")?;
    let existing_id: Option<String> = sqlx::query_scalar(
        "SELECT id FROM clipboard_items WHERE content_hash = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&item.content_hash)
    .fetch_optional(&mut *transaction)
    .await
    .context("find local clipboard item by content hash")?;

    let (id, deduplicated) = if let Some(existing_id) = existing_id {
        merge_local_reuse_on(&mut transaction, &existing_id, item).await?;
        (existing_id, true)
    } else {
        insert_item_on(&mut transaction, item).await?;
        (item.id.clone(), false)
    };

    // Reusing identical content can change its source revision before a queued share is sent.
    // Carry explicit share intent forward even when automatic synchronization is disabled.
    let pending_manual_share: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sync_items WHERE item_id = ? AND manual_share = 1 AND prep_state = 'pending_content')",
    )
    .bind(&id)
    .fetch_one(&mut *transaction)
    .await
    .context("read pending manual share intent")?;
    let sync_options = if pending_manual_share {
        Some(crate::db::sync_items::ContentSyncOptions {
            manual_share: true,
            ..sync_options.unwrap_or_default()
        })
    } else {
        sync_options
    };

    if let Some(options) = sync_options {
        let (source_revision, sync_key): (String, String) =
            sqlx::query_as("SELECT source_revision, sync_key FROM clipboard_items WHERE id = ?")
                .bind(&id)
                .fetch_one(&mut *transaction)
                .await
                .context("load staged clipboard item revision")?;
        crate::db::sync_items::stage_content_on(
            &mut transaction,
            item,
            &id,
            &sync_key,
            &source_revision,
            options,
        )
        .await?;
    }

    transaction
        .commit()
        .await
        .context("commit local clipboard upsert")?;
    Ok((UpsertResult { id, deduplicated }, sync_options.is_some()))
}

/// Atomically creates or refreshes a metadata-only remote file card and marks its sync row.
pub async fn upsert_remote_file_item(
    pool: &SqlitePool,
    item: &ClipboardItem,
) -> Result<UpsertResult> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin remote file metadata upsert")?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT id FROM clipboard_items WHERE sync_key = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&item.sync_key)
    .fetch_optional(&mut *transaction)
    .await
    .context("find remote file metadata item")?;

    let (id, deduplicated) = match existing {
        Some(id) => {
            replace_remote_content_on(&mut transaction, &id, item).await?;
            (id, true)
        }
        None => {
            insert_item_on(&mut transaction, item).await?;
            (item.id.clone(), false)
        }
    };
    let now = Utc::now();
    sqlx::query(
        r#"
        INSERT INTO sync_items (
            sync_key, item_id, origin, kind, cloud_blob_policy,
            local_state, remote_file_state, created_at, updated_at
        ) VALUES (?, ?, 'remote', 'files', 'defer', 'metadata', 'available', ?, ?)
        ON CONFLICT(sync_key) DO UPDATE SET
            item_id = excluded.item_id,
            local_state = 'metadata',
            remote_file_state = 'available',
            updated_at = excluded.updated_at
        "#,
    )
    .bind(&item.sync_key)
    .bind(&id)
    .bind(now)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .context("register remote file metadata")?;
    apply_cached_sync_metadata_on(&mut transaction, &id, &item.sync_key).await?;
    transaction
        .commit()
        .await
        .context("commit remote file metadata upsert")?;
    Ok(UpsertResult { id, deduplicated })
}

/// Promotes a metadata-only card to materialized local content without leaving a remote marker.
pub async fn upsert_materialized_synced_item(
    pool: &SqlitePool,
    item: &ClipboardItem,
) -> Result<UpsertResult> {
    let mut transaction = pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .context("begin materialized synchronized item upsert")?;
    let existing: Option<(String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT item.id, sync_row.remote_file_state
        FROM clipboard_items item
        LEFT JOIN sync_items sync_row ON sync_row.item_id = item.id
        WHERE item.sync_key = ?
        ORDER BY item.created_at DESC
        LIMIT 1
        "#,
    )
    .bind(&item.sync_key)
    .fetch_optional(&mut *transaction)
    .await
    .context("find materialized synchronized item")?;

    let (id, deduplicated) = match existing {
        Some((id, Some(_))) => {
            replace_remote_content_on(&mut transaction, &id, item).await?;
            sqlx::query(
                "UPDATE sync_items SET remote_file_state = NULL, local_state = 'managed', updated_at = ? WHERE sync_key = ?",
            )
            .bind(Utc::now())
            .bind(&item.sync_key)
            .execute(&mut *transaction)
            .await
            .context("clear remote file metadata after materialization")?;
            (id, true)
        }
        Some((id, None)) => {
            if item.kind == ClipboardKind::Files {
                replace_materialized_file_paths_on(&mut transaction, &id, item).await?;
            }
            merge_synced_item_on(&mut transaction, &id, item).await?;
            (id, true)
        }
        None => {
            insert_item_on(&mut transaction, item).await?;
            (item.id.clone(), false)
        }
    };
    apply_cached_sync_metadata_on(&mut transaction, &id, &item.sync_key).await?;
    transaction
        .commit()
        .await
        .context("commit materialized synchronized item upsert")?;
    Ok(UpsertResult { id, deduplicated })
}

async fn apply_cached_sync_metadata_on(
    connection: &mut SqliteConnection,
    item_id: &str,
    sync_key: &str,
) -> Result<()> {
    let state: Option<(i64, bool, i64, bool, i64, Option<String>)> = sqlx::query_as(
        r#"
        SELECT favorite_seq, is_favorite, pinned_seq, is_pinned, note_seq, note
        FROM sync_items
        WHERE sync_key = ?
        "#,
    )
    .bind(sync_key)
    .fetch_optional(&mut *connection)
    .await
    .context("read cached sync metadata")?;
    let Some((fav_seq, is_favorite, pin_seq, is_pinned, note_seq, note)) = state else {
        return Ok(());
    };
    if fav_seq > 0 || pin_seq > 0 || note_seq > 0 {
        sqlx::query(
            r#"
            UPDATE clipboard_items
            SET is_favorite = CASE WHEN ? > 0 THEN ? ELSE is_favorite END,
                is_pinned = CASE WHEN ? > 0 THEN ? ELSE is_pinned END,
                note = CASE WHEN ? > 0 THEN ? ELSE note END
            WHERE id = ?
            "#,
        )
        .bind(fav_seq)
        .bind(is_favorite)
        .bind(pin_seq)
        .bind(is_pinned)
        .bind(note_seq)
        .bind(note)
        .bind(item_id)
        .execute(&mut *connection)
        .await
        .context("apply cached sync metadata to clipboard item")?;
    }
    Ok(())
}

async fn merge_synced_item_on(
    connection: &mut SqliteConnection,
    id: &str,
    item: &ClipboardItem,
) -> Result<()> {
    let source_updated_at = item.source_updated_at.unwrap_or(item.updated_at);
    sqlx::query(
        r#"
        UPDATE clipboard_items
        SET created_at = CASE WHEN created_at > ? THEN ? ELSE created_at END,
            updated_at = CASE WHEN updated_at < ? THEN ? ELSE updated_at END,
            source_app_id = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_app_id END,
            source_device_id = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_device_id END,
            source_device_name = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_device_name END,
            source_revision = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_revision END,
            source_updated_at = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_updated_at END
        WHERE id = ?
        "#,
    )
    .bind(item.created_at)
    .bind(item.created_at)
    .bind(item.updated_at)
    .bind(item.updated_at)
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_app_id.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_device_id.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_device_name.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(&item.source_revision)
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(source_updated_at)
    .bind(id)
    .execute(connection)
    .await
    .context("merge synchronized clipboard timestamps")?;
    Ok(())
}

async fn replace_remote_content_on(
    connection: &mut SqliteConnection,
    id: &str,
    item: &ClipboardItem,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE clipboard_items
        SET kind = ?, sub_kind = ?, content = ?, content_hash = ?, search_text = ?,
            summary = ?, file_types = ?, size = ?, width = ?, height = ?,
            is_sensitive = ?, platform = ?
        WHERE id = ?
        "#,
    )
    .bind(item.kind)
    .bind(item.sub_kind)
    .bind(&item.content)
    .bind(&item.content_hash)
    .bind(item.search_text.as_deref())
    .bind(item.summary.as_deref())
    .bind(item.file_types.as_deref())
    .bind(item.size)
    .bind(item.width)
    .bind(item.height)
    .bind(item.is_sensitive)
    .bind(item.platform)
    .bind(id)
    .execute(&mut *connection)
    .await
    .context("promote remote metadata to local content")?;
    merge_synced_item_on(connection, id, item).await?;
    Ok(())
}

/// Repairs only the physical paths of an existing local file record while preserving its metadata.
async fn replace_materialized_file_paths_on(
    connection: &mut SqliteConnection,
    id: &str,
    item: &ClipboardItem,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE clipboard_items
        SET content = ?, content_hash = ?, search_text = ?, summary = ?,
            file_types = ?, size = ?, width = ?, height = ?, is_sensitive = ?
        WHERE id = ?
        "#,
    )
    .bind(&item.content)
    .bind(&item.content_hash)
    .bind(item.search_text.as_deref())
    .bind(item.summary.as_deref())
    .bind(item.file_types.as_deref())
    .bind(item.size)
    .bind(item.width)
    .bind(item.height)
    .bind(item.is_sensitive)
    .bind(id)
    .execute(connection)
    .await
    .context("replace synchronized file paths")?;
    Ok(())
}

/// 合并一次本机重新使用，并用捕获时刻与稳定 revision 决定最新来源应用。
async fn merge_local_reuse_on(
    connection: &mut SqliteConnection,
    id: &str,
    item: &ClipboardItem,
) -> Result<()> {
    let now = Utc::now();
    let source_updated_at = item.source_updated_at.unwrap_or(item.updated_at);
    sqlx::query(
        r#"
        UPDATE clipboard_items
        SET use_count = use_count + 1,
            updated_at = ?,
            size = ?,
            source_app_id = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_app_id END,
            source_device_id = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_device_id END,
            source_device_name = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_device_name END,
            source_revision = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_revision END,
            source_updated_at = CASE
                WHEN source_updated_at < ? OR (source_updated_at = ? AND source_revision < ?)
                THEN ? ELSE source_updated_at END
        WHERE id = ?
        "#,
    )
    .bind(now)
    .bind(item.size)
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_app_id.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_device_id.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(item.source_device_name.as_deref())
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(&item.source_revision)
    .bind(source_updated_at)
    .bind(source_updated_at)
    .bind(&item.source_revision)
    .bind(source_updated_at)
    .bind(id)
    .execute(connection)
    .await
    .context("merge local clipboard reuse")?;
    Ok(())
}

async fn insert_item_on(connection: &mut SqliteConnection, item: &ClipboardItem) -> Result<()> {
    sqlx::query(
        "INSERT INTO clipboard_items \
         (id, kind, sub_kind, group_id, source_app_id, source_device_id, source_device_name, source_revision, source_updated_at, content, content_hash, sync_key, search_text, \
          summary, file_types, size, width, height, use_count, is_favorite, is_pinned, is_sensitive, platform, note, \
          created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(item.id.as_str())
    .bind(item.kind)
    .bind(item.sub_kind)
    .bind(item.group_id.as_deref())
    .bind(item.source_app_id.as_deref())
    .bind(item.source_device_id.as_deref())
    .bind(item.source_device_name.as_deref())
    .bind(&item.source_revision)
    .bind(item.source_updated_at.unwrap_or(item.updated_at))
    .bind(item.content.as_str())
    .bind(item.content_hash.as_str())
    .bind(item.sync_key.as_str())
    .bind(item.search_text.as_deref())
    .bind(item.summary.as_deref())
    .bind(item.file_types.as_deref())
    .bind(item.size)
    .bind(item.width)
    .bind(item.height)
    .bind(item.use_count)
    .bind(item.is_favorite)
    .bind(item.is_pinned)
    .bind(item.is_sensitive)
    .bind(item.platform)
    .bind(item.note.as_deref())
    .bind(item.created_at)
    .bind(item.updated_at)
    .execute(connection)
    .await
    .context("failed to insert clipboard item")?;
    Ok(())
}

/// 后台目录统计只填充仍为空且 revision 未变化的大小，避免覆盖更新后的同路径记录。
pub async fn fill_file_item_size(
    pool: &SqlitePool,
    item_id: &str,
    source_revision: &str,
    size: i64,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE clipboard_items SET size = ? \
         WHERE id = ? AND kind = ? AND source_revision = ? AND size IS NULL",
    )
    .bind(size)
    .bind(item_id)
    .bind(ClipboardKind::Files)
    .bind(source_revision)
    .execute(pool)
    .await
    .context("fill clipboard file size")?;
    Ok(result.rows_affected() > 0)
}

/// 文件真正打包时用复核后的总大小更新记录，但不改变记录排序时间。
pub async fn update_file_item_size(
    pool: &SqlitePool,
    item_id: &str,
    source_revision: &str,
    size: i64,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE clipboard_items SET size = ? \
         WHERE id = ? AND kind = ? AND source_revision = ?",
    )
    .bind(size)
    .bind(item_id)
    .bind(ClipboardKind::Files)
    .bind(source_revision)
    .execute(pool)
    .await
    .context("update clipboard file size")?;
    Ok(result.rows_affected() > 0)
}
