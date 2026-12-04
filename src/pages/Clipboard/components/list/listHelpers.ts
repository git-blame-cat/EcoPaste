import type { TFunction } from "i18next";
import type { RefObject } from "react";
import { downloadRemoteFiles } from "@/commands";
import {
  getClipboardItemActivity,
  hasActiveClipboardItemDownload,
} from "@/stores/clipboardItemActivity";
import type {
  ClipboardAction,
  ClipboardGroupRecord,
  ClipboardItem,
  ClipboardKind,
  ClipboardRange,
} from "@/types/clipboard";
import type { ItemAction } from "@/types/settings";

/** 前 10 项的快捷键：index 0-8 对应 1-9，index 9 对应 0 */
export const KEY_HINTS = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

/** 隐藏窗口内的更新短暂合并，避免连续复制扇出多次整页查询。 */
export const HIDDEN_RANGE_REFRESH_DEBOUNCE_MS = 120;

export interface ClipboardUpdatedPayload {
  cleanup?: number;
  deduplicated?: boolean;
  id?: string;
  imported?: boolean;
  kind?: ClipboardKind;
  reconciled?: boolean;
}

export interface SourceAppUpdatedPayload {
  appId?: string;
}

export interface ClipboardMenuActionPayload {
  action: ClipboardAction;
  groupId?: string;
  itemId: string;
}

export function isDownloadedExternally(itemId: string) {
  return getClipboardItemActivity(itemId).syncStatus?.localState === "external";
}

export function shouldInterceptForRemoteDownload(item: ClipboardItem) {
  return Boolean(item.remoteFileState) && !isDownloadedExternally(item.id);
}

export function requestRemoteFileDownload(item: ClipboardItem) {
  if (!shouldInterceptForRemoteDownload(item)) return false;
  const activeDownload = hasActiveClipboardItemDownload(item.id);
  if (item.remoteFileState === "available" && !activeDownload) {
    void downloadRemoteFiles(item.id);
  }
  return true;
}

/** 使用完整路径数量判断，避免卡片展示上限把多文件记录误判为单文件。 */
export function hasOneOpenableFile(item: ClipboardItem) {
  const entries = item.fileEntries ?? [];
  const totalFiles = item.content.split("\n").filter((path) => {
    return path.length > 0;
  }).length;

  return totalFiles === 1 && entries.length === 1 && !entries[0]?.isDir;
}

/**
 * 进入卡片键盘导航态，并把真实 DOM 焦点同步到当前选中卡片。
 * 虚拟列表尚未挂载目标节点时，由 ref 回调在挂载后完成聚焦。
 */
export function focusClipboardCardElement(
  id: string,
  cardKeyboardModeRef: RefObject<boolean>,
  pendingCardFocusRef: RefObject<string | null>,
  itemElementMapRef: RefObject<Map<string, HTMLDivElement>>,
) {
  cardKeyboardModeRef.current = true;
  pendingCardFocusRef.current = id;

  const node = itemElementMapRef.current.get(id);
  if (!node) return;

  pendingCardFocusRef.current = null;
  node.focus({ preventScroll: true });
}

/**
 * 生成空列表文案，按搜索词、范围、分类和自定义分组组合出具体提示。
 */
export function getEmptyDescription(
  t: TFunction<"clipboard">,
  keyword: string,
  range: ClipboardRange,
  category: ClipboardKind | null,
  groupId: string | null,
  groupName: string | null,
) {
  const isSearching = keyword.length > 0;
  const isFavorite = range === "favorite";
  const hasGroup = groupId !== null;
  const categoryLabel = category ? t(`empty.categories.${category}`) : "";
  const groupLabel = groupName ?? t("empty.groupFallback");

  if (isSearching) {
    return getSearchingEmptyDescription(
      t,
      keyword,
      isFavorite,
      hasGroup,
      groupLabel,
      categoryLabel,
    );
  }

  if (hasGroup) {
    if (isFavorite && category) {
      return t("empty.groupFavoriteCategory", {
        category: categoryLabel,
        group: groupLabel,
      });
    }

    if (isFavorite) {
      return t("empty.groupFavorites", { group: groupLabel });
    }

    if (category) {
      return t("empty.groupCategory", {
        category: categoryLabel,
        group: groupLabel,
      });
    }

    return t("empty.group", { group: groupLabel });
  }

  if (isFavorite && category) {
    return t("empty.favoriteCategory", { category: categoryLabel });
  }

  if (category) {
    return t("empty.category", { category: categoryLabel });
  }

  return t(isFavorite ? "empty.favorites" : "empty.history");
}

function getSearchingEmptyDescription(
  t: TFunction<"clipboard">,
  keyword: string,
  isFavorite: boolean,
  hasGroup: boolean,
  groupLabel: string,
  categoryLabel: string,
) {
  const hasCategory = categoryLabel.length > 0;

  if (hasGroup) {
    if (isFavorite && hasCategory) {
      return t("empty.searchGroupFavoriteCategory", {
        category: categoryLabel,
        group: groupLabel,
        keyword,
      });
    }

    if (isFavorite) {
      return t("empty.searchGroupFavorites", {
        group: groupLabel,
        keyword,
      });
    }

    if (hasCategory) {
      return t("empty.searchGroupCategory", {
        category: categoryLabel,
        group: groupLabel,
        keyword,
      });
    }

    return t("empty.searchGroup", { group: groupLabel, keyword });
  }

  if (isFavorite && hasCategory) {
    return t("empty.searchFavoriteCategory", {
      category: categoryLabel,
      keyword,
    });
  }

  if (isFavorite) {
    return t("empty.searchFavorites", { keyword });
  }

  if (hasCategory) {
    return t("empty.searchCategory", { category: categoryLabel, keyword });
  }

  return t("empty.searchHistory", { keyword });
}

/** 从当前已加载分组列表中取出选中分组名称；找不到时交给文案层兜底。 */
export function getCurrentGroupName(
  groups: ClipboardGroupRecord[],
  groupId: string | null,
) {
  if (!groupId) return null;

  const current = groups.find((record) => {
    return record.id === groupId;
  });

  return current?.name ?? null;
}

/** 根据方向键和当前选中 id 计算下一项索引。 */
export function getNextKeyboardIndex(
  getItemIndexById: (id: string) => number | null,
  firstVisibleIndex: number,
  selectedId: string | null,
  total: number,
  key: string,
) {
  const selectedIndex =
    selectedId === null ? null : getItemIndexById(selectedId);
  const currentIndex = selectedIndex ?? firstVisibleIndex;

  if (key === "ArrowUp" || key === "ArrowLeft") {
    return Math.max(0, currentIndex - 1);
  }

  return Math.min(total - 1, currentIndex + 1);
}

/** 按条目保护规则过滤右键菜单动作，避免受保护项出现删除入口。 */
export function getAllowedClipboardActions(
  actions: ClipboardAction[] | undefined,
  item: ClipboardItem,
  canDeleteItem: (item: ClipboardItem) => boolean,
) {
  if (canDeleteItem(item)) return actions;

  return actions?.filter((action) => {
    return action !== "delete";
  });
}

/** 从后端声明的右键动作中取出可由 Cmd/Ctrl+O 触发的“打开”动作。 */
export function getOpenClipboardAction(actions: ClipboardAction[] | undefined) {
  const openActions: ClipboardAction[] = [
    "openLink",
    "sendEmail",
    "revealInFinder",
    "revealInExplorer",
  ];

  return actions?.find((action) => {
    return openActions.includes(action);
  });
}

/** 按条目保护规则过滤悬停快捷动作，避免受保护项出现删除按钮。 */
export function getAllowedItemActions(
  actions: readonly ItemAction[],
  item: ClipboardItem,
  canDeleteItem: (item: ClipboardItem) => boolean,
) {
  if (canDeleteItem(item)) return [...actions];

  return actions.filter((action) => {
    return action !== "delete";
  });
}

/**
 * 删除当前 active 项后优先选后一项；删除末尾时回退到前一项。
 * 右键删除非 active 项时保留当前显式选中，避免意外跳选。
 */
export function getSelectedIdAfterDelete(
  getItem: (index: number) => ClipboardItem | null,
  getItemIndexById: (id: string) => number | null,
  activeFallbackIndex: number,
  selectedId: string | null,
  deletedId: string,
) {
  const deletedIndex = getItemIndexById(deletedId);
  if (deletedIndex === null) return selectedId;

  const activeId =
    selectedId ?? getItem(activeFallbackIndex)?.id ?? getItem(0)?.id ?? null;

  if (activeId !== deletedId) return selectedId;

  const nextItem = getItem(deletedIndex + 1) ?? getItem(deletedIndex - 1);

  return nextItem?.id ?? null;
}

/** 判断 Cmd/Ctrl+C 是否应交给浏览器原生复制，避免覆盖输入框或文本选区复制。 */
export function shouldUseNativeCopy(event: KeyboardEvent) {
  const target = event.target;
  if (target instanceof HTMLElement) {
    const tagName = target.tagName.toLowerCase();
    if (target.isContentEditable) return true;
    if (tagName === "input" || tagName === "textarea") return true;
  }

  const selection = window.getSelection();

  return Boolean(selection && !selection.isCollapsed);
}

/** 判断普通剪贴板更新是否会出现在当前分组列表中。 */
export function shouldRefreshCurrentGroup(
  range: ClipboardRange,
  category: ClipboardKind | null,
  groupId: string | null,
  kind?: ClipboardKind,
) {
  if (groupId) return false;
  if (range === "favorite") return false;
  if (!category) return true;
  if (kind === void 0) return false;

  return category === kind;
}
