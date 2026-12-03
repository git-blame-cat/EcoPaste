use anyhow::Context;
use blake3::Hasher;
use chrono::Utc;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection, SqlitePool};

use crate::core::Result;
use crate::db::models::{
    ClipboardGroupFilter, ClipboardItem, ClipboardItemQuery, ClipboardItemSort, ClipboardKind,
};

const SELECT_ITEM: &str = "SELECT clipboard_items.id, clipboard_items.kind, clipboard_items.sub_kind, \
     clipboard_items.group_id, clipboard_items.source_app_id, clipboard_items.source_revision, clipboard_items.source_updated_at, \
     clipboard_items.source_device_id, clipboard_items.source_device_name, clipboard_items.content, \
     clipboard_items.content_hash, clipboard_items.sync_key, clipboard_items.search_text, clipboard_items.summary, \
     clipboard_items.file_types, clipboard_items.size, clipboard_items.width, clipboard_items.height, \
     clipboard_items.use_count, clipboard_items.is_favorite, clipboard_items.is_pinned, \
     clipboard_items.is_sensitive, clipboard_items.platform, clipboard_items.note, \
     clipboard_items.created_at, clipboard_items.updated_at, \
     clipboard_apps.name AS source_app_name, \
     clipboard_apps.icon_file AS source_app_icon_file, \
     clipboard_apps.accent_start AS source_app_accent_start, \
     clipboard_apps.accent_end AS source_app_accent_end, \
     sync_items.remote_file_state AS remote_file_state \
     FROM clipboard_items \
     LEFT JOIN clipboard_apps ON clipboard_apps.id = clipboard_items.source_app_id \
     LEFT JOIN sync_items ON sync_items.item_id = clipboard_items.id";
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

/// 列表/单条刷新场景的精简 SELECT：普通 text 由前端用 `summary` 渲染；URL 保留完整
/// `content`，避免长地址被摘要截断。HTML/RTF/长纯文本可能很大（用户复制整段文档），
/// 不应整段过 IPC + 进 DOM；image/files 的 content 是文件名 / 路径列表，同样保留。
/// 预览/写回走 [`find_item_by_id`] 拿完整 content。
///
/// LEFT JOIN `clipboard_apps` 顺带把来源应用名 / 图标文件名带回，前端直接渲染，
/// 不再额外发 list_clipboard_apps + get_clipboard_app_icon_path 请求。
const LIST_SELECT_ITEM: &str = "SELECT clipboard_items.id, clipboard_items.kind, \
     clipboard_items.sub_kind, clipboard_items.group_id, clipboard_items.source_app_id, clipboard_items.source_revision, clipboard_items.source_updated_at, \
     clipboard_items.source_device_id, clipboard_items.source_device_name, \
     CASE WHEN clipboard_items.sub_kind = 'url' THEN clipboard_items.content \
          WHEN clipboard_items.kind = 'text' THEN '' ELSE clipboard_items.content END AS content, \
     clipboard_items.content_hash, clipboard_items.sync_key, \
     CASE WHEN clipboard_items.kind = 'text' THEN NULL ELSE clipboard_items.search_text END AS search_text, \
     clipboard_items.summary, \
     CASE WHEN clipboard_items.kind = 'text' \
          THEN length(COALESCE(clipboard_items.search_text, clipboard_items.content)) \
          ELSE NULL END AS text_char_count, \
     clipboard_items.file_types, clipboard_items.size, \
     clipboard_items.width, clipboard_items.height, clipboard_items.use_count, \
     clipboard_items.is_favorite, clipboard_items.is_pinned, \
     clipboard_items.is_sensitive, \
     clipboard_items.platform, clipboard_items.note, \
     clipboard_items.created_at, clipboard_items.updated_at, \
     clipboard_apps.name AS source_app_name, \
     clipboard_apps.icon_file AS source_app_icon_file, \
     clipboard_apps.accent_start AS source_app_accent_start, \
     clipboard_apps.accent_end AS source_app_accent_end, \
     sync_items.remote_file_state AS remote_file_state \
     FROM clipboard_items \
     LEFT JOIN clipboard_apps ON clipboard_apps.id = clipboard_items.source_app_id \
     LEFT JOIN sync_items ON sync_items.item_id = clipboard_items.id";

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

/// Finds the newest local row associated with a stable cross-device item key.
pub async fn find_item_by_sync_key(
    pool: &SqlitePool,
    sync_key: &str,
) -> Result<Option<ClipboardItem>> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(SELECT_ITEM);
    qb.push(" WHERE clipboard_items.sync_key = ")
        .push_bind(sync_key.to_owned())
        .push(" ORDER BY clipboard_items.created_at DESC LIMIT 1");

    Ok(qb
        .build_query_as::<ClipboardItem>()
        .fetch_optional(pool)
        .await
        .context("failed to find clipboard item by sync key")?)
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

/// 列表 + 总数一次返回，供命令层组装 [`ClipboardItemPage`]：
/// 一次 IPC 拿到「本页项 / 当前过滤下的总数 / 是否还有下一页」。
/// `keyword` 按字符长度分流：≥3 走 FTS5（trigram 分词），1–2 走 `LIKE '%kw%'`
/// （兜底短词；trigram 索引最短 3 字符，对 1–2 字符词永远 0 命中）。
pub async fn query_items_page(
    pool: &SqlitePool,
    q: &ClipboardItemQuery,
) -> Result<(Vec<ClipboardItem>, i64)> {
    let keyword = KeywordFilter::from_keyword(q.keyword.as_deref());
    let items = fetch_items(pool, q, keyword.clone()).await?;
    let total = fetch_items_count(pool, q, keyword).await?;
    Ok((items, total))
}

/// 返回指定记录在当前筛选与排序下的零基索引；记录不属于该视图时返回 `None`。
pub async fn find_item_index(
    pool: &SqlitePool,
    id: &str,
    q: &ClipboardItemQuery,
) -> Result<Option<i64>> {
    let keyword = KeywordFilter::from_keyword(q.keyword.as_deref());
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT item_index FROM (SELECT clipboard_items.id, ROW_NUMBER() OVER (ORDER BY ",
    );
    push_sort_clause(&mut qb, q.sort);
    qb.push(") - 1 AS item_index FROM clipboard_items WHERE 1 = 1");
    push_filter_clauses(&mut qb, q, &keyword);
    qb.push(") ranked WHERE id = ").push_bind(id.to_owned());

    let row = qb
        .build_query_as::<(i64,)>()
        .fetch_optional(pool)
        .await
        .context("find clipboard item index")?;
    Ok(row.map(|(index,)| index))
}

/// 按 `id` 查找单条记录，不存在时返回 `None`。
pub async fn find_item_by_id(pool: &SqlitePool, id: &str) -> Result<Option<ClipboardItem>> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(SELECT_ITEM);
    qb.push(" WHERE clipboard_items.id = ")
        .push_bind(id.to_owned());

    let item = qb
        .build_query_as::<ClipboardItem>()
        .fetch_optional(pool)
        .await
        .context("failed to find clipboard item by id")?;
    Ok(item)
}

/// Reads local-origin record ids ordered from newest to oldest for full one-time sync backfill.
/// Remote-only records are already owned by another endpoint and must not be re-originated here.
/// Callers load the full records one at a time so large histories do not coexist in memory.
pub async fn local_item_ids_for_sync(pool: &SqlitePool) -> Result<Vec<String>> {
    let mut qb: QueryBuilder<Sqlite> =
        QueryBuilder::new("SELECT clipboard_items.id FROM clipboard_items");
    qb.push(
        r#"
        WHERE NOT EXISTS (
            SELECT 1 FROM sync_items s
            WHERE s.sync_key = clipboard_items.sync_key
        )
        ORDER BY clipboard_items.updated_at DESC, clipboard_items.created_at DESC
        "#,
    );

    Ok(qb
        .build_query_scalar::<String>()
        .fetch_all(pool)
        .await
        .context("failed to query local clipboard item ids for sync")?)
}

/// 返回尚未记录总大小的文件卡片，供升级后的后台回填使用。
pub async fn file_items_missing_size(pool: &SqlitePool) -> Result<Vec<ClipboardItem>> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(SELECT_ITEM);
    qb.push(" WHERE clipboard_items.kind = ")
        .push_bind(ClipboardKind::Files)
        .push(" AND clipboard_items.size IS NULL ORDER BY clipboard_items.updated_at DESC");

    Ok(qb
        .build_query_as::<ClipboardItem>()
        .fetch_all(pool)
        .await
        .context("query clipboard file items missing size")?)
}

/// 按 `id` 查找单条记录的「列表视图」副本——与 [`fetch_items`] 走同款 [`LIST_SELECT_ITEM`] 裁剪：
/// URL 保留完整 `content`，其它 text 的 `content` 与全部 text 的 `search_text` 置空，
/// 由前端用 `summary` 渲染。
/// 供前端响应 `clipboard://updated` 事件时按 id 拉取使用，避免事件驱动刷新整页 refetch
/// 时回传整段 HTML/RTF。需要完整 `content` 的写回 / 预览路径请走 [`find_item_by_id`]。
pub async fn find_item_for_list_by_id(
    pool: &SqlitePool,
    id: &str,
) -> Result<Option<ClipboardItem>> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(LIST_SELECT_ITEM);
    qb.push(" WHERE clipboard_items.id = ")
        .push_bind(id.to_owned());

    let item = qb
        .build_query_as::<ClipboardItem>()
        .fetch_optional(pool)
        .await
        .context("failed to find clipboard item (list view) by id")?;
    Ok(item)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleFavoriteOutcome {
    pub is_favorite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TogglePinnedOutcome {
    pub is_pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteItemOutcome {
    pub image_file_name: Option<String>,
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
pub(crate) async fn evict_oldest_history(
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

/// 关键词过滤分流：≥3 字符走 FTS5（trigram），1–2 字符走 LIKE 兜底，空 / 仅空白不过滤。
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeywordFilter {
    None,
    /// `clipboard_items_fts MATCH ?` 的表达式，已含前缀通配。
    Fts(String),
    /// 已转义 `% _ \` 的关键词；下游统一拼成 `%<kw>%` 多列模糊匹配。
    Like(String),
}

impl KeywordFilter {
    /// 按字符数（非字节）判定走 FTS 还是 LIKE。CJK 一个字符也算 1，
    /// 与 trigram 的 3 字符门槛保持一致。
    ///
    /// 注意：门槛按**每个空白分词**判定，而非整串字符数。trigram 索引对 <3 字符的
    /// token 永远 0 命中，而 FTS5 表达式里多 token 之间默认是 AND —— 只要有一个短词，
    /// 整条表达式就被拖成 0 结果（例如 `a b` 会生成 `"a"* "b"*`，二者皆 <3 字符）。
    /// 因此仅当所有分词均 ≥3 字符时才走 FTS，否则降级到 LIKE 兜底。
    fn from_keyword(keyword: Option<&str>) -> Self {
        let Some(trimmed) = keyword.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::None;
        };

        let fts_viable = trimmed
            .split_whitespace()
            .all(|token| token.chars().count() >= 3);

        if fts_viable {
            if let Some(expr) = build_fts_expr(trimmed) {
                return Self::Fts(expr);
            }
        }

        Self::Like(escape_like(trimmed))
    }
}

/// 把用户关键词拆成 FTS5 前缀匹配表达式（如 `foo bar` -> `"foo"* "bar"*`）。
/// 双引号包裹 + 转义，避免关键词中的 FTS5 语法字符被当作运算符。空白关键词返回 `None`。
fn build_fts_expr(keyword: &str) -> Option<String> {
    let expr = keyword
        .split_whitespace()
        .map(|token| format!("\"{}\"*", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ");

    (!expr.is_empty()).then_some(expr)
}

/// 转义 LIKE 的特殊字符（`\ % _`），配合 SQL 端 `ESCAPE '\\'`。
fn escape_like(keyword: &str) -> String {
    let mut out = String::with_capacity(keyword.len());
    for ch in keyword.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 拼装查询：过滤（含可选关键词匹配） + 排序（置顶恒前置） + 分页。
/// 所有 bind 均传入拥有所有权/Copy 的值，避免 `QueryBuilder` 借用 `q` 引发的生命周期问题。
async fn fetch_items(
    pool: &SqlitePool,
    q: &ClipboardItemQuery,
    keyword: KeywordFilter,
) -> Result<Vec<ClipboardItem>> {
    let build_query = |select_clause: &str| {
        let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(select_clause);
        qb.push(" WHERE 1 = 1");
        push_filter_clauses(&mut qb, q, &keyword);

        qb.push(" ORDER BY ");
        push_sort_clause(&mut qb, q.sort);

        qb.push(" LIMIT ").push_bind(q.limit);
        qb.push(" OFFSET ").push_bind(q.offset);
        qb
    };

    let items = build_query(LIST_SELECT_ITEM)
        .build_query_as::<ClipboardItem>()
        .fetch_all(pool)
        .await
        .context("failed to query clipboard items")?;
    Ok(items)
}

/// 统计满足同样过滤条件的总条数（不参与排序 / 分页），与 [`fetch_items`] 共用 [`push_filter_clauses`]。
async fn fetch_items_count(
    pool: &SqlitePool,
    q: &ClipboardItemQuery,
    keyword: KeywordFilter,
) -> Result<i64> {
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new("SELECT COUNT(*) FROM clipboard_items");
    qb.push(" WHERE 1 = 1");
    push_filter_clauses(&mut qb, q, &keyword);

    let row: (i64,) = qb
        .build_query_as()
        .fetch_one(pool)
        .await
        .context("failed to count filtered clipboard items")?;
    Ok(row.0)
}

/// 追加与列表查询完全一致的排序，供分页查询和记录定位共同使用。
fn push_sort_clause(qb: &mut QueryBuilder<Sqlite>, sort: ClipboardItemSort) {
    qb.push("clipboard_items.is_pinned DESC, ");
    match sort {
        ClipboardItemSort::CreatedAt => {
            qb.push("clipboard_items.created_at DESC");
        }
        ClipboardItemSort::UpdatedAt => {
            qb.push("clipboard_items.updated_at DESC, clipboard_items.created_at DESC");
        }
        ClipboardItemSort::UseCount => {
            qb.push("clipboard_items.use_count DESC, clipboard_items.created_at DESC");
        }
    }
    qb.push(", clipboard_items.id ASC");
}

/// 把当前查询的过滤条件追加到 `qb`（不含 ORDER BY / LIMIT / OFFSET），供列表查询与计数共用。
fn push_filter_clauses(
    qb: &mut QueryBuilder<Sqlite>,
    q: &ClipboardItemQuery,
    keyword: &KeywordFilter,
) {
    match keyword {
        KeywordFilter::None => {}
        KeywordFilter::Fts(expr) => {
            qb.push(
                " AND clipboard_items.rowid IN (SELECT rowid FROM clipboard_items_fts WHERE clipboard_items_fts MATCH ",
            )
            .push_bind(expr.clone())
            .push(")");
        }
        KeywordFilter::Like(kw) => {
            // FTS 索引覆盖 search_text / note 两列，LIKE 兜底也跟齐，
            // 让 1–2 字符短词的命中范围与长词一致。
            let pattern = format!("%{kw}%");
            qb.push(" AND (clipboard_items.search_text LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR clipboard_items.note LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\')");
        }
    }
    // group（UI Tab）覆盖显式 kind / favorite；为 None 时回退到显式字段（单测使用）。
    let (effective_kind, effective_favorite) = match q.group {
        Some(ClipboardGroupFilter::All) => (None, None),
        Some(ClipboardGroupFilter::Text) => (Some(ClipboardKind::Text), None),
        Some(ClipboardGroupFilter::Image) => (Some(ClipboardKind::Image), None),
        Some(ClipboardGroupFilter::Files) => (Some(ClipboardKind::Files), None),
        Some(ClipboardGroupFilter::Favorite) => (None, Some(true)),
        None => (q.kind, q.favorite),
    };
    if let Some(kind) = effective_kind {
        qb.push(" AND clipboard_items.kind = ").push_bind(kind);
    }
    if let Some(group_id) = &q.group_id {
        qb.push(" AND clipboard_items.group_id = ")
            .push_bind(group_id.clone());
    }
    if let Some(favorite) = effective_favorite {
        qb.push(" AND clipboard_items.is_favorite = ")
            .push_bind(favorite);
    }
    if let Some(pinned) = q.pinned {
        qb.push(" AND clipboard_items.is_pinned = ")
            .push_bind(pinned);
    }
}
