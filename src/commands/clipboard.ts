import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import {
  updateClipboardItemSyncStatus,
  updateClipboardItemSyncStatuses,
} from "@/stores/clipboardItemActivity";
import { settingsState } from "@/stores/settings";
import type {
  ClipboardApp,
  ClipboardGroupInput,
  ClipboardGroupRecord,
  ClipboardItem,
  ClipboardItemPage,
  ClipboardItemQuery,
  FileIconResult,
  UpdateNoteResult,
} from "@/types/clipboard";
import type { SyncItemStatus } from "@/types/sync";
import { getMessageApi, getModalApi } from "@/utils/feedback";
import { confirmClearClipboardItems } from "./confirmClearClipboardItems";
import { call } from "./invoke";

interface ClipboardItemPageWire extends ClipboardItemPage {
  syncStatuses?: SyncItemStatus[];
}

interface ClipboardItemWire extends ClipboardItem {
  syncStatus?: SyncItemStatus;
}

/**
 * 列出可过滤应用：DB 已知应用加上当前运行中应用。
 */
export const listAllApps = () => {
  return call<ClipboardApp[]>(
    TAURI_COMMAND.LIST_ALL_APPS,
    "commands:labels.loadApps",
  );
};

/**
 * 手动添加一个来源应用，并返回写入后的应用信息。
 */
export const addClipboardAppFromPath = (path: string) => {
  return call<ClipboardApp>(
    TAURI_COMMAND.ADD_CLIPBOARD_APP_FROM_PATH,
    "commands:labels.addApp",
    { path },
  );
};

/**
 * 删除没有被历史记录引用的来源应用，并返回实际删除的应用 id。
 */
export const deleteUnreferencedClipboardApps = (ids: string[]) => {
  return call<string[]>(
    TAURI_COMMAND.DELETE_UNREFERENCED_CLIPBOARD_APPS,
    "commands:labels.deleteApps",
    { ids },
  );
};

/**
 * 列表查询；返回顶页项 + 总数 + `hasMore`，并在提交给组件前同步注水首帧同步徽标状态。
 */
export const listClipboardItems = async (
  query: ClipboardItemQuery,
): Promise<ClipboardItemPage> => {
  const page = await call<ClipboardItemPageWire>(
    TAURI_COMMAND.LIST_CLIPBOARD_ITEMS,
    "commands:labels.loadClipboardList",
    { query },
  );

  if (page.syncStatuses && page.syncStatuses.length > 0) {
    updateClipboardItemSyncStatuses(page.syncStatuses);
  }

  return {
    hasMore: page.hasMore,
    list: page.list,
    total: page.total,
  };
};

/** 可见文件行挂载后按需补齐系统图标，复用 Rust 的文件类型缓存。 */
export const getFileIconPath = (path: string, isDirectory: boolean) => {
  return call<FileIconResult>(
    TAURI_COMMAND.GET_FILE_ICON_PATH,
    "commands:labels.loadClipboardList",
    { fileTypes: isDirectory ? "d" : "f", index: 0, path },
  );
};

/** 按 id 拉取一条列表视图记录，供剪贴板事件做增量更新，并同步注水首帧同步徽标状态。 */
export const getClipboardItem = async (
  id: string,
): Promise<ClipboardItem | null> => {
  const item = await call<ClipboardItemWire | null>(
    TAURI_COMMAND.GET_CLIPBOARD_ITEM,
    "commands:labels.loadClipboardList",
    { id },
  );

  if (!item) return null;

  const { syncStatus, ...rest } = item;

  if (syncStatus) {
    updateClipboardItemSyncStatus(syncStatus);
  }

  return rest;
};

/** 查询记录在指定筛选与排序下的零基索引，供虚拟列表定位。 */
export const getClipboardItemIndex = (
  id: string,
  query: ClipboardItemQuery,
) => {
  return call<number | null>(
    TAURI_COMMAND.GET_CLIPBOARD_ITEM_INDEX,
    "commands:labels.loadClipboardList",
    { id, query },
  );
};

/**
 * 列出自定义剪贴板分组；隐藏态由调用方按场景决定是否过滤。
 */
export const listClipboardGroups = () => {
  return call<ClipboardGroupRecord[]>(
    TAURI_COMMAND.LIST_CLIPBOARD_GROUPS,
    "commands:labels.loadClipboardGroups",
  );
};

/**
 * 新建自定义剪贴板分组。
 */
export const createClipboardGroup = async (input: ClipboardGroupInput) => {
  const group = await call<ClipboardGroupRecord>(
    TAURI_COMMAND.CREATE_CLIPBOARD_GROUP,
    "commands:labels.saveClipboardGroup",
    { input },
  );

  getMessageApi().success(i18n.t("commands:messages.clipboardGroupSaved"));

  return group;
};

/**
 * 更新自定义剪贴板分组。
 */
export const updateClipboardGroup = async (
  id: string,
  input: ClipboardGroupInput,
) => {
  await call<void>(
    TAURI_COMMAND.UPDATE_CLIPBOARD_GROUP,
    "commands:labels.saveClipboardGroup",
    { id, input },
  );

  getMessageApi().success(i18n.t("commands:messages.clipboardGroupSaved"));
};

/**
 * 保存自定义剪贴板分组的排序和主界面显隐状态。
 */
export const updateClipboardGroupsLayout = async (
  order: string[],
  visibleIds: string[],
) => {
  await call<void>(
    TAURI_COMMAND.UPDATE_CLIPBOARD_GROUPS_LAYOUT,
    "commands:labels.saveClipboardGroupsLayout",
    { input: { order, visibleIds } },
  );

  getMessageApi().success(
    i18n.t("commands:messages.clipboardGroupsLayoutSaved"),
  );
};

/**
 * 删除自定义剪贴板分组。
 */
export const deleteClipboardGroup = async (id: string) => {
  await call<void>(
    TAURI_COMMAND.DELETE_CLIPBOARD_GROUP,
    "commands:labels.deleteClipboardGroup",
    { id },
  );

  getMessageApi().success(i18n.t("commands:messages.clipboardGroupDeleted"));
};

/**
 * 将单条剪贴板记录移动到指定自定义分组。
 */
export const updateClipboardItemGroup = async (id: string, groupId: string) => {
  await call<void>(
    TAURI_COMMAND.UPDATE_CLIPBOARD_ITEM_GROUP,
    "commands:labels.moveToGroup",
    { groupId, id },
  );

  getMessageApi().success(i18n.t("commands:messages.itemMovedToGroup"));
};

/**
 * 读取 Tauri dialog 选中的 SVG 文件内容。
 */
export const importClipboardGroupSvg = (path: string) => {
  return call<string>(
    TAURI_COMMAND.IMPORT_CLIPBOARD_GROUP_SVG,
    "commands:labels.importClipboardGroupSvg",
    { path },
  );
};

/**
 * 打开条目 URL：`mailto = true` 时 Rust 侧自动裹 `mailto:`。
 * 用于右键菜单「打开链接 / 发送邮件」。
 */
export const openClipboardItemLink = (id: string, mailto: boolean) => {
  return call<void>(
    TAURI_COMMAND.OPEN_CLIPBOARD_ITEM_LINK,
    "commands:labels.openLink",
    {
      id,
      mailto,
    },
  );
};

/**
 * 在系统文件管理器中定位条目对应文件；Rust 侧自动按 kind 提路径（files 取首个，text 取 content）。
 */
export const revealClipboardItem = (id: string) => {
  return call<void>(
    TAURI_COMMAND.REVEAL_CLIPBOARD_ITEM,
    "commands:labels.reveal",
    { id },
  );
};

/**
 * 将图片历史记录另存为本地 PNG 文件；用户取消保存时返回 `null` 且不提示成功。
 */
export const saveClipboardImageToFile = async (id: string) => {
  const path = await call<string | null>(
    TAURI_COMMAND.SAVE_CLIPBOARD_IMAGE_TO_FILE,
    "commands:labels.saveImage",
    { id },
  );

  if (path !== null) {
    getMessageApi().success(i18n.t("commands:messages.imageSaved"));
  }

  return path;
};

/** Android：通过系统应用选择器打开图片原图或文件记录中的一个文件。 */
export const openAndroidClipboardFile = async (id: string, index: number) => {
  await call<void>(
    TAURI_COMMAND.OPEN_ANDROID_CLIPBOARD_FILE,
    "commands:labels.openFile",
    { id, index },
  );
};

/** Android：通过系统文档选择器另存图片原图或文件；取消选择时返回 false。 */
export const saveAndroidClipboardFile = async (id: string, index: number) => {
  const saved = await call<boolean>(
    TAURI_COMMAND.SAVE_ANDROID_CLIPBOARD_FILE,
    "commands:labels.saveFile",
    { id, index },
  );

  if (saved) {
    getMessageApi().success(i18n.t("commands:messages.fileSaved"));
  }

  return saved;
};

/**
 * 写回剪贴板（不模拟粘贴）：右键菜单「复制」走此命令。
 * `plain` 为显式纯文本动作；默认复制格式由 Rust 按设置与记录类型决定。
 * 成功后统一 toast「已复制」，调用方无需再处理。
 */
export const writeToClipboard = async (id: string, plain: boolean) => {
  await call<void>(TAURI_COMMAND.WRITE_TO_CLIPBOARD, "commands:labels.copy", {
    id,
    plain,
  });

  getMessageApi().success(i18n.t("commands:messages.copied"));
};

/**
 * 「写回剪贴板 + 隐藏剪贴板窗口 + 模拟系统粘贴」的组合命令。
 * `plain` 为显式纯文本 / 路径粘贴动作；默认粘贴格式由 Rust 按设置与记录类型决定。
 * 回车 / 数字快捷键 / 右键菜单全部走这里。
 */
export const pasteClipboardItem = (id: string, plain: boolean) => {
  return call<void>(
    TAURI_COMMAND.PASTE_CLIPBOARD_ITEM,
    "commands:labels.paste",
    { id, plain },
  );
};

/**
 * 翻转收藏态；`favorite` 表示本次期望的新状态（用于 toast 文案）。
 * Rust 返回翻转后的真实状态，调用方据此同步 UI。
 * 成功后统一 toast「已收藏 / 已取消收藏」，失败也按意图分开「收藏失败 / 取消收藏失败」。
 */
export const toggleClipboardItemFavorite = async (
  id: string,
  favorite: boolean,
) => {
  const next = await call<boolean>(
    TAURI_COMMAND.TOGGLE_CLIPBOARD_ITEM_FAVORITE,
    favorite
      ? "commands:labels.toggleFavorite"
      : "commands:labels.cancelFavorite",
    { id },
  );

  getMessageApi().success(
    i18n.t(
      next
        ? "commands:messages.favoriteAdded"
        : "commands:messages.favoriteRemoved",
    ),
  );

  return next;
};

/**
 * 翻转置顶态；`pinned` 表示本次期望的新状态，用于失败 toast 文案。
 * Rust 返回翻转后的真实状态，调用方据此同步 UI 和列表排序。
 */
export const toggleClipboardItemPinned = async (
  id: string,
  pinned: boolean,
) => {
  const next = await call<boolean>(
    TAURI_COMMAND.TOGGLE_CLIPBOARD_ITEM_PINNED,
    pinned ? "commands:labels.pinItem" : "commands:labels.unpinItem",
    { id },
  );

  getMessageApi().success(
    i18n.t(
      next ? "commands:messages.itemPinned" : "commands:messages.itemUnpinned",
    ),
  );

  return next;
};

/**
 * 删除条目；命令**不**广播 `clipboard://updated`，调用方需根据返回值本地移除该项。
 * 普通条目、收藏条目与置顶条目分别读取对应保护 / 确认开关。
 * 成功后统一 toast「已删除」。
 */
export const deleteClipboardItem = async (
  id: string,
  isFavorite: boolean,
  isPinned: boolean,
): Promise<boolean> => {
  const contentSettings = settingsState.clipboard?.content;

  if (isFavorite && !(contentSettings?.deleteFavoriteItems ?? false)) {
    return false;
  }

  if (isPinned && !(contentSettings?.deletePinnedItems ?? false)) {
    return false;
  }

  const needConfirm =
    (isFavorite && (contentSettings?.deleteFavoriteConfirm ?? true)) ||
    (isPinned && (contentSettings?.deletePinnedConfirm ?? true)) ||
    (!isFavorite && !isPinned && (contentSettings?.deleteConfirm ?? true));

  if (needConfirm) {
    const ok = await new Promise<boolean>((resolve) => {
      getModalApi().confirm({
        cancelText: i18n.t("common:actions.cancel"),
        centered: true,
        content: i18n.t("commands:deleteConfirm.content"),
        okButtonProps: { danger: true },
        okText: i18n.t("common:actions.delete"),
        onCancel: () => {
          resolve(false);
        },
        onOk: () => {
          resolve(true);
        },
        title: i18n.t("commands:deleteConfirm.title"),
      });
    });

    if (!ok) return false;
  }

  await call<void>(
    TAURI_COMMAND.DELETE_CLIPBOARD_ITEM,
    "commands:labels.delete",
    { id },
  );

  getMessageApi().success(i18n.t("commands:messages.deleted"));

  return true;
};

/**
 * 清空剪贴板历史；默认保留收藏和置顶，确认选项决定是否连带删除受保护记录。
 */
export const clearClipboardItems = async (): Promise<boolean> => {
  const options = await confirmClearClipboardItems();

  if (!options) return false;

  const removed = await call<number>(
    TAURI_COMMAND.CLEAR_CLIPBOARD_ITEMS,
    "commands:labels.clearClipboardItems",
    {
      deleteFavorites: options.deleteFavorites,
      deletePinned: options.deletePinned,
    },
  );

  getMessageApi().success(
    i18n.t("commands:messages.clipboardItemsCleared", { count: removed }),
  );

  return true;
};

/**
 * 更新备注；Rust 统一 trim + 空串归一为 `null`，返回归一化后的 `note` 与 `autoFavorited`。
 * 调用方用返回的 `note` 回填本地镜像，避免「输入纯空白时镜像非空但 DB 为 NULL」的漂移。
 * 成功后统一 toast：触发 auto-favorite 时「已保存并收藏」，否则「已保存」。
 */
export const updateClipboardItemNote = async (
  id: string,
  note: string | null,
) => {
  const result = await call<UpdateNoteResult>(
    TAURI_COMMAND.UPDATE_CLIPBOARD_ITEM_NOTE,
    "commands:labels.saveNote",
    { id, note },
  );

  getMessageApi().success(
    i18n.t(
      result.autoFavorited
        ? "commands:messages.noteSavedAndFavorited"
        : "commands:messages.noteSaved",
    ),
  );

  return result;
};
