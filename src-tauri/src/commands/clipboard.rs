//! 剪贴板相关命令入口（薄封装）：参数校验与转发至 `crate::clipboard`。

use std::sync::Arc;

use tauri::{AppHandle, State};

use crate::clipboard::{
    delete_unreferenced_apps, validate_image_file_name, AppIconStore, AppsRegistry,
    ClipboardFingerprintState, FileIconStore, ImageStore,
};
use crate::core::{AppError, Result};
use crate::db::items::find_item_index;
use crate::db::models::{ClipboardApp, ClipboardGroup, ClipboardItemQuery};
use crate::db::DatabaseState;

#[allow(unused_imports)]
pub(crate) use crate::clipboard::compute_available_actions;
#[cfg(not(target_os = "android"))]
pub(crate) use crate::clipboard::{prepare_clipboard_item_content, reject_incomplete_local_file};
pub use crate::clipboard::{
    ClipboardAppView, ClipboardGroupInput, ClipboardGroupLayoutInput, ClipboardItemPage,
    ClipboardItemResponse, ClipboardPreviewPayload, FileIconResult, ReadClipboardResult,
    UpdateNoteResult,
};

/// 手动读取当前剪贴板并入库（「重新读取」按钮）。
#[tauri::command]
pub async fn read_clipboard(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    app_icon_store: State<'_, AppIconStore>,
    registry: State<'_, AppsRegistry>,
) -> Result<Option<ReadClipboardResult>> {
    crate::clipboard::read_clipboard_now(
        &app,
        db.inner(),
        store.inner(),
        app_icon_store.inner(),
        registry.inner(),
    )
    .await
}

/// 把入库的图片文件名解析为磁盘绝对路径，供前端预览取图。
#[tauri::command]
pub async fn get_clipboard_image_path(
    store: State<'_, ImageStore>,
    file_name: String,
    thumbnail: bool,
) -> Result<String> {
    validate_image_file_name(&file_name)?;

    let path = if thumbnail {
        store.ensure_thumbnail(&file_name).await?
    } else {
        store.origin_path(&file_name)
    };

    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| AppError::Clipboard("image path is not valid utf-8".to_owned()))
}

/// 把 `clipboard_apps.icon_file` 解析为磁盘绝对路径，供前端渲染。
#[tauri::command]
pub async fn get_clipboard_app_icon_path(
    store: State<'_, AppIconStore>,
    file_name: String,
) -> Result<String> {
    validate_image_file_name(&file_name)?;
    store
        .icon_path(&file_name)
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| AppError::Clipboard("app icon path is not valid utf-8".to_owned()))
}

/// 将图片历史记录另存为本地 PNG 文件。
#[tauri::command]
pub async fn save_clipboard_image_to_file(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    id: String,
) -> Result<Option<String>> {
    crate::clipboard::save_image_to_file(&app, db.inner(), store.inner(), &id).await
}

/// Opens an Android image or file record (including externally downloaded SAF URIs) via system handler or APK installer.
#[tauri::command]
pub async fn open_android_clipboard_file(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    id: String,
    index: usize,
) -> Result<()> {
    crate::clipboard::open_android_clipboard_file(&app, db.inner(), store.inner(), &id, index).await
}

/// Exports an Android image or file record through the system document picker.
#[tauri::command]
pub async fn save_android_clipboard_file(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    id: String,
    index: usize,
) -> Result<bool> {
    crate::clipboard::save_android_clipboard_file(&app, db.inner(), store.inner(), &id, index).await
}

/// 获取文件类型 icon 的磁盘绝对路径，供前端 FilesCard 渲染。
#[tauri::command]
pub async fn get_file_icon_path(
    db: State<'_, DatabaseState>,
    file_icon_store: State<'_, FileIconStore>,
    path: String,
    file_types: Option<String>,
    index: usize,
) -> Result<FileIconResult> {
    crate::clipboard::get_file_icon_result(
        db.inner(),
        file_icon_store.inner(),
        &path,
        file_types.as_deref(),
        index,
    )
    .await
}

/// 读取单条剪贴板记录的完整预览 payload。
#[tauri::command]
pub async fn get_clipboard_preview_payload(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    image_store: State<'_, ImageStore>,
    file_icon_store: State<'_, FileIconStore>,
    app_icon_store: State<'_, AppIconStore>,
    item_id: String,
) -> Result<Option<ClipboardPreviewPayload>> {
    crate::clipboard::get_clipboard_preview_payload(
        &app,
        db.inner(),
        image_store.inner(),
        file_icon_store.inner(),
        app_icon_store.inner(),
        &item_id,
    )
    .await
}

/// 播放一次复制成功提示音，用于偏好设置页试听。
#[tauri::command]
pub async fn play_copy_sound() {
    crate::clipboard::play_copy_sound();
}

/// 把指定历史记录写回系统剪贴板（不触发模拟粘贴）。
#[tauri::command]
pub async fn write_to_clipboard(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    _store: State<'_, ImageStore>,
    fingerprints: State<'_, Arc<ClipboardFingerprintState>>,
    id: String,
    _plain: bool,
) -> Result<()> {
    crate::clipboard::write_item_to_clipboard(
        &app,
        db.inner(),
        _store.inner(),
        fingerprints.inner().as_ref(),
        &id,
        _plain,
    )
    .await
}

/// 「点击列表项 → 自动粘贴」的组合命令：写回剪贴板 + 隐藏剪贴板窗口 + 触发系统级粘贴。
#[tauri::command]
pub async fn paste_clipboard_item(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    _store: State<'_, ImageStore>,
    fingerprints: State<'_, Arc<ClipboardFingerprintState>>,
    id: String,
    _plain: bool,
) -> Result<()> {
    crate::clipboard::paste_clipboard_item(
        &app,
        db.inner(),
        _store.inner(),
        fingerprints.inner().as_ref(),
        &id,
        _plain,
    )
    .await
}

/// 列表查询命令（薄封装）：参数缺省时走 Rust 端默认。
#[tauri::command]
pub async fn list_clipboard_items(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    image_store: State<'_, ImageStore>,
    app_icon_store: State<'_, AppIconStore>,
    file_icon_store: State<'_, FileIconStore>,
    query: Option<ClipboardItemQuery>,
) -> Result<ClipboardItemPage> {
    crate::clipboard::list_clipboard_items_page(
        &app,
        db.inner(),
        image_store.inner(),
        app_icon_store.inner(),
        file_icon_store.inner(),
        query,
    )
    .await
}

/// 返回记录在指定列表视图中的零基索引，供虚拟列表直接定位。
#[tauri::command]
pub async fn get_clipboard_item_index(
    db: State<'_, DatabaseState>,
    id: String,
    query: Option<ClipboardItemQuery>,
) -> Result<Option<i64>> {
    let pool = db.pool().await;
    find_item_index(&pool, &id, &query.unwrap_or_default()).await
}

/// 单条查询命令：监听到 `clipboard://updated` 后前端按 id 拉单条。
#[tauri::command]
pub async fn get_clipboard_item(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    image_store: State<'_, ImageStore>,
    app_icon_store: State<'_, AppIconStore>,
    file_icon_store: State<'_, FileIconStore>,
    id: String,
) -> Result<Option<ClipboardItemResponse>> {
    crate::clipboard::get_clipboard_item_response(
        &app,
        db.inner(),
        image_store.inner(),
        app_icon_store.inner(),
        file_icon_store.inner(),
        &id,
    )
    .await
}

/// 按 id 列表批量取来源应用——前端渲染卡片时一次性补齐图标/名称。
#[tauri::command]
pub async fn list_clipboard_apps(
    db: State<'_, DatabaseState>,
    ids: Vec<String>,
) -> Result<Vec<ClipboardApp>> {
    let pool = db.pool().await;
    crate::db::apps::list_apps_by_ids(&pool, &ids).await
}

/// 列出可过滤应用：DB 已知应用加上本次运行中枚举到的临时应用。
#[tauri::command]
pub async fn list_all_apps(
    app_icon_store: State<'_, AppIconStore>,
    db: State<'_, DatabaseState>,
    registry: State<'_, AppsRegistry>,
) -> Result<Vec<ClipboardAppView>> {
    crate::clipboard::list_all_app_views(app_icon_store.inner(), db.inner(), registry.inner()).await
}

/// 从用户手动选择的应用路径写入来源应用注册表。
#[tauri::command]
pub async fn add_clipboard_app_from_path(
    app_icon_store: State<'_, AppIconStore>,
    registry: State<'_, AppsRegistry>,
    path: String,
) -> Result<ClipboardAppView> {
    crate::clipboard::add_app_view_from_path(app_icon_store.inner(), registry.inner(), path).await
}

/// 删除未被历史记录引用的来源应用，通常用于从忽略列表移除手动/默认物化应用。
#[tauri::command]
pub async fn delete_unreferenced_clipboard_apps(
    registry: State<'_, AppsRegistry>,
    ids: Vec<String>,
) -> Result<Vec<String>> {
    delete_unreferenced_apps(registry.inner().clone(), ids).await
}

/// 列出全部分组（薄封装），供前端构建分组 tab 栏。
#[tauri::command]
pub async fn list_clipboard_groups(db: State<'_, DatabaseState>) -> Result<Vec<ClipboardGroup>> {
    let pool = db.pool().await;
    crate::db::groups::list_groups(&pool).await
}

/// 新建自定义剪贴板分组。
#[tauri::command]
pub async fn create_clipboard_group(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    input: ClipboardGroupInput,
) -> Result<ClipboardGroup> {
    crate::clipboard::create_clipboard_group(&app, db.inner(), input).await
}

/// 更新自定义剪贴板分组名称、图标和显示状态。
#[tauri::command]
pub async fn update_clipboard_group(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
    input: ClipboardGroupInput,
) -> Result<()> {
    crate::clipboard::update_clipboard_group(&app, db.inner(), &id, input).await
}

/// 批量更新自定义剪贴板分组排序和显示状态。
#[tauri::command]
pub async fn update_clipboard_groups_layout(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    input: ClipboardGroupLayoutInput,
) -> Result<()> {
    crate::clipboard::update_clipboard_groups_layout(&app, db.inner(), input).await
}

/// 删除自定义剪贴板分组。
#[tauri::command]
pub async fn delete_clipboard_group(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
) -> Result<()> {
    crate::clipboard::delete_clipboard_group(&app, db.inner(), &id).await
}

/// 读取用户通过 Tauri dialog 选择的 SVG 文件内容，供前端作为自定义分组图标保存。
#[tauri::command]
pub async fn import_clipboard_group_svg(path: String) -> Result<String> {
    crate::clipboard::import_clipboard_group_svg(&path)
}

/// 翻转收藏状态（薄封装）。
#[tauri::command]
pub async fn toggle_clipboard_item_favorite(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
) -> Result<bool> {
    let pool = db.pool().await;
    let outcome = crate::db::items::toggle_item_favorite(&pool, &id).await?;
    crate::sync_host::notify_local_state_changed(&app);
    Ok(outcome.is_favorite)
}

/// 翻转置顶状态（薄封装）。不更新 `updated_at`，避免污染最近使用排序。
#[tauri::command]
pub async fn toggle_clipboard_item_pinned(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
) -> Result<bool> {
    let pool = db.pool().await;
    let outcome = crate::db::items::toggle_item_pinned(&pool, &id).await?;
    crate::sync_host::notify_local_state_changed(&app);
    Ok(outcome.is_pinned)
}

/// 删除单条记录，并回收其图片和托管文件资源。
#[tauri::command]
pub async fn delete_clipboard_item(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    id: String,
) -> Result<()> {
    crate::clipboard::delete_clipboard_item(&app, db.inner(), store.inner(), &id).await
}

/// 清空全部历史记录，并删除对应图片与托管文件资源。
#[tauri::command]
pub async fn clear_clipboard_items(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    store: State<'_, ImageStore>,
    delete_favorites: bool,
    delete_pinned: bool,
) -> Result<u64> {
    crate::clipboard::clear_clipboard_items(
        &app,
        db.inner(),
        store.inner(),
        delete_favorites,
        delete_pinned,
    )
    .await
}

/// 写入备注；`note` 由 Rust 统一 trim + 空串归一化为 NULL，并按设置触发 auto-favorite。
#[tauri::command]
pub async fn update_clipboard_item_note(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
    note: Option<String>,
) -> Result<UpdateNoteResult> {
    crate::clipboard::update_clipboard_item_note(&app, db.inner(), &id, note.as_deref()).await
}

/// 更新条目所属分组；分组 id 来自右键菜单的实时分组列表。
#[tauri::command]
pub async fn update_clipboard_item_group(
    db: State<'_, DatabaseState>,
    id: String,
    group_id: String,
) -> Result<()> {
    crate::clipboard::update_clipboard_item_group(db.inner(), &id, &group_id).await
}

/// 打开条目 URL 或发送邮件。
#[tauri::command]
pub async fn open_clipboard_item_link(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
    mailto: bool,
) -> Result<()> {
    crate::clipboard::open_clipboard_item_link(&app, db.inner(), &id, mailto).await
}

/// 在系统文件管理器中显示条目对应文件。
#[tauri::command]
pub async fn reveal_clipboard_item(
    app: AppHandle,
    db: State<'_, DatabaseState>,
    id: String,
) -> Result<()> {
    crate::clipboard::reveal_clipboard_item(&app, db.inner(), &id).await
}
