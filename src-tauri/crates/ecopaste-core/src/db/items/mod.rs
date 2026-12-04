mod cleanup;
mod query;
mod write;

pub use cleanup::evict_oldest_history;
pub use cleanup::{cleanup_history, clear_items, delete_item, CleanupOutcome};
pub use query::{
    file_items_missing_size, find_item_by_id, find_item_by_sync_key, find_item_for_list_by_id,
    find_item_index, local_item_ids_for_sync, query_items_page,
};
pub use write::{
    fill_file_item_size, update_file_item_size, upsert_item_with_sync_outbox,
    upsert_materialized_synced_item, upsert_remote_file_item,
};

use anyhow::Context;
use blake3::Hasher;
use chrono::Utc;
use sqlx::SqlitePool;

use crate::core::Result;
use crate::db::models::ClipboardKind;

fn kind_tag(kind: ClipboardKind) -> &'static str {
    match kind {
        ClipboardKind::Text => "text",
        ClipboardKind::Image => "image",
        ClipboardKind::Files => "files",
    }
}

/// 入库去重的结果：`id` 为生效行的主键（命中时是已有行，未命中时是新插入行），
/// `deduplicated` 表示是否命中了已有内容（命中则只 `use_count + 1` 未插入新行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertResult {
    pub id: String,
    pub deduplicated: bool,
}

/// 计算去重指纹：`blake3("<kind>:<content>")`。
/// 加 `kind` 前缀，避免 text 与 files 恰好同串内容被误判为重复。
/// text 直接哈希内容串即可；image/files 的 `content` 是落盘引用/路径，
/// 调用方持有原始字节时可改为对原始内容字节哈希后写入 `content_hash`。
pub fn content_hash(kind: ClipboardKind, content: &str) -> String {
    let mut hasher = Hasher::new();
    hasher.update(kind_tag(kind).as_bytes());
    hasher.update(b":");
    hasher.update(content.as_bytes());
    hasher.finalize().to_hex().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleFavoriteOutcome {
    pub is_favorite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TogglePinnedOutcome {
    pub is_pinned: bool,
}

/// 翻转 `is_favorite`（收藏 / 取消收藏），原子记录待同步状态并返回新值。
pub async fn toggle_item_favorite(pool: &SqlitePool, id: &str) -> Result<ToggleFavoriteOutcome> {
    let mut transaction = pool.begin().await.context("begin favorite update")?;
    let row: (bool, bool, String, String, bool) = sqlx::query_as(
        "UPDATE clipboard_items SET is_favorite = NOT is_favorite WHERE id = ? RETURNING is_favorite, is_pinned, sync_key, kind, is_sensitive",
    )
    .bind(id)
    .fetch_one(&mut *transaction)
    .await
    .context("failed to toggle clipboard item favorite")?;
    crate::db::sync_items::mark_local_favorite_on(
        &mut transaction,
        &row.2,
        id,
        &row.3,
        row.4,
        row.0,
        row.1,
    )
    .await?;
    transaction
        .commit()
        .await
        .context("commit favorite update")?;
    Ok(ToggleFavoriteOutcome { is_favorite: row.0 })
}

/// 幂等地将 `is_favorite` 置为 true（已收藏的无变化）。auto-favorite 场景用。
pub async fn mark_item_favorite(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<ToggleFavoriteOutcome>> {
    let mut transaction = pool
        .begin()
        .await
        .context("begin automatic favorite update")?;
    let row: Option<(bool, bool, String, String, bool)> = sqlx::query_as(
        "UPDATE clipboard_items SET is_favorite = 1 WHERE id = ? AND is_favorite = 0 RETURNING is_favorite, is_pinned, sync_key, kind, is_sensitive",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await
    .context("failed to mark clipboard item favorite")?;
    if let Some((is_favorite, is_pinned, sync_key, kind, is_sensitive)) = row.as_ref() {
        crate::db::sync_items::mark_local_favorite_on(
            &mut transaction,
            sync_key,
            id,
            kind,
            *is_sensitive,
            *is_favorite,
            *is_pinned,
        )
        .await?;
    }
    transaction
        .commit()
        .await
        .context("commit automatic favorite update")?;
    Ok(row.map(|(is_favorite, _, _, _, _)| ToggleFavoriteOutcome { is_favorite }))
}

/// 翻转 `is_pinned`（置顶 / 取消置顶），原子记录待同步状态并返回新值。
pub async fn toggle_item_pinned(pool: &SqlitePool, id: &str) -> Result<TogglePinnedOutcome> {
    let mut transaction = pool.begin().await.context("begin pinned update")?;
    let row: (bool, bool, String, String, bool) = sqlx::query_as(
        "UPDATE clipboard_items SET is_pinned = NOT is_pinned WHERE id = ? RETURNING is_favorite, is_pinned, sync_key, kind, is_sensitive",
    )
    .bind(id)
    .fetch_one(&mut *transaction)
    .await
    .context("failed to toggle clipboard item pinned")?;
    crate::db::sync_items::mark_local_pinned_on(
        &mut transaction,
        &row.2,
        id,
        &row.3,
        row.4,
        row.0,
        row.1,
    )
    .await?;
    transaction.commit().await.context("commit pinned update")?;
    Ok(TogglePinnedOutcome { is_pinned: row.1 })
}

/// 更新备注，传 `None` 清空备注，并在同一事务中记录待同步状态。
pub async fn update_item_note(pool: &SqlitePool, id: &str, note: Option<&str>) -> Result<()> {
    let mut transaction = pool.begin().await.context("begin note update")?;
    let row: (String, String, bool) = sqlx::query_as(
        "UPDATE clipboard_items SET note = ? WHERE id = ? RETURNING sync_key, kind, is_sensitive",
    )
    .bind(note)
    .bind(id)
    .fetch_one(&mut *transaction)
    .await
    .context("failed to update clipboard item note")?;
    crate::db::sync_items::mark_local_note_on(&mut transaction, &row.0, id, &row.1, row.2, note)
        .await?;
    transaction.commit().await.context("commit note update")?;
    Ok(())
}

/// 更新条目所属分组；不刷新 `updated_at`，避免污染最近使用排序。
pub async fn update_item_group(pool: &SqlitePool, id: &str, group_id: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE clipboard_items SET group_id = ? WHERE id = ?")
        .bind(group_id)
        .bind(id)
        .execute(pool)
        .await
        .context("failed to update clipboard item group")?;
    Ok(())
}

/// `use_count + 1` 并刷新 `updated_at`（命中去重时复用）。
pub async fn increment_item_use_count(pool: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE clipboard_items SET use_count = use_count + 1, updated_at = ? WHERE id = ?",
    )
    .bind(Utc::now())
    .bind(id)
    .execute(pool)
    .await
    .context("failed to increment clipboard item use_count")?;
    Ok(())
}
