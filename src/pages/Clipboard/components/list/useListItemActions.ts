import { useRef } from "react";
import {
  deleteClipboardItem,
  openClipboardItemLink,
  pasteClipboardItem,
  revealClipboardItem,
  saveClipboardImageToFile,
  toggleClipboardItemFavorite,
  toggleClipboardItemPinned,
  updateClipboardItemGroup,
  writeToClipboard,
} from "@/commands";
import { TAURI_EVENT } from "@/constants/events";
import { useTauriListen } from "@/hooks/useTauriListen";
import type {
  ClipboardAction,
  ClipboardItem,
  ClipboardRange,
} from "@/types/clipboard";
import {
  type ClipboardMenuActionPayload,
  getSelectedIdAfterDelete,
} from "./listHelpers";

interface UseListItemActionsInput {
  active: boolean;
  closePreview: (reason: string) => void;
  deleteFavoriteItems: boolean;
  deleteFavoriteItemsOnlyInFavoriteGroup: boolean;
  deletePinnedItems: boolean;
  findItemById: (id: string) => ClipboardItem | null;
  firstVisibleIndex: number;
  getItem: (index: number) => ClipboardItem | null;
  getItemIndexById: (id: string) => number | null;
  groupId: string | null;
  keyword: string;
  patchItemById: (id: string, patch: Partial<ClipboardItem>) => void;
  previewItemId?: string | null;
  range: ClipboardRange;
  reloadCurrentRange: () => Promise<void>;
  removeItemById: (id: string) => void;
  selectedId: string | null;
  setNoteTarget: (item: ClipboardItem | null) => void;
  setSelectedId: (id: string | null) => void;
}

/** 封装剪贴板条目的删除、收藏、置顶、备注、移动分组与 Rust 右键菜单派发。 */
export function useListItemActions(input: UseListItemActionsInput) {
  const {
    active,
    closePreview,
    deleteFavoriteItems,
    deleteFavoriteItemsOnlyInFavoriteGroup,
    deletePinnedItems,
    findItemById,
    firstVisibleIndex,
    getItem,
    getItemIndexById,
    groupId,
    keyword,
    patchItemById,
    previewItemId,
    range,
    reloadCurrentRange,
    removeItemById,
    selectedId,
    setNoteTarget,
    setSelectedId,
  } = input;

  const canDeleteItem = (item: ClipboardItem) => {
    if (item.isPinned && !deletePinnedItems) return false;
    if (!item.isFavorite) return true;
    if (!deleteFavoriteItems) return false;
    if (!deleteFavoriteItemsOnlyInFavoriteGroup) return true;

    return range === "favorite";
  };

  const handleFavoriteToggled = (id: string, isFavorite: boolean) => {
    if (range === "favorite" && !isFavorite) {
      removeItemById(id);
      return;
    }

    patchItemById(id, { isFavorite });
  };

  const handleNoteSaved = (
    id: string,
    note: string | null,
    autoFavorited: boolean,
  ) => {
    if (keyword.trim()) {
      void reloadCurrentRange();
      return;
    }

    patchItemById(id, autoFavorited ? { isFavorite: true, note } : { note });
  };

  const handleCloseNote = () => {
    setNoteTarget(null);
  };

  const handleOpenNote = (item: ClipboardItem, reason: string) => {
    if (previewItemId === item.id) closePreview(reason);

    setNoteTarget(item);
  };

  const handleMoveToGroup = async (
    item: ClipboardItem,
    nextGroupId: string,
  ) => {
    if (previewItemId === item.id) closePreview("moveToGroup");

    await updateClipboardItemGroup(item.id, nextGroupId);

    if (groupId !== null && groupId !== nextGroupId) {
      removeItemById(item.id);
      return;
    }

    patchItemById(item.id, { groupId: nextGroupId });
  };

  const handleShortcutDelete = async (id: string) => {
    const target = findItemById(id);
    if (!target || !canDeleteItem(target)) return;

    if (previewItemId === id) closePreview("delete");

    const deleted = await deleteClipboardItem(
      id,
      target.isFavorite,
      target.isPinned,
    );
    if (!deleted) return;

    setSelectedId(
      getSelectedIdAfterDelete(
        getItem,
        getItemIndexById,
        firstVisibleIndex,
        selectedId,
        id,
      ),
    );
    removeItemById(id);
  };

  const handleShortcutToggleFavorite = async (id: string) => {
    const current = findItemById(id);
    if (!current) return;

    const next = await toggleClipboardItemFavorite(id, !current.isFavorite);
    handleFavoriteToggled(id, next);
  };

  const handleTogglePinned = async (id: string) => {
    const current = findItemById(id);
    if (!current) return;

    await toggleClipboardItemPinned(id, !current.isPinned);
    void reloadCurrentRange();
  };

  const handleShortcutOpen = async (
    item: ClipboardItem,
    action: ClipboardAction,
  ) => {
    if (previewItemId === item.id) closePreview("shortcutOpen");

    switch (action) {
      case "openLink":
        await openClipboardItemLink(item.id, false);
        return;
      case "sendEmail":
        await openClipboardItemLink(item.id, true);
        return;
      case "revealInFinder":
      case "revealInExplorer":
        await revealClipboardItem(item.id);
        return;
      default:
        return;
    }
  };

  const handleMenuActionRef = useRef<
    (payload: ClipboardMenuActionPayload) => void
  >(() => {});
  handleMenuActionRef.current = (payload) => {
    if (!active) return;

    const { action, groupId: targetGroupId, itemId } = payload;
    const target = findItemById(itemId);
    if (!target) return;

    switch (action) {
      case "paste":
        closePreview("paste");
        pasteClipboardItem(target.id, false);
        return;
      case "pasteAsPlainText":
      case "pasteAsPath":
        closePreview("pastePlain");
        pasteClipboardItem(target.id, true);
        return;
      case "copy":
        if (previewItemId === target.id) closePreview("copy");
        writeToClipboard(target.id, false);
        return;
      case "saveImage":
        if (previewItemId === target.id) closePreview("saveImage");
        saveClipboardImageToFile(target.id);
        return;
      case "openLink":
        if (previewItemId === target.id) closePreview("openLink");
        openClipboardItemLink(target.id, false);
        return;
      case "sendEmail":
        if (previewItemId === target.id) closePreview("sendEmail");
        openClipboardItemLink(target.id, true);
        return;
      case "revealInFinder":
      case "revealInExplorer":
        if (previewItemId === target.id) closePreview("reveal");
        revealClipboardItem(target.id);
        return;
      case "toggleFavorite":
        void handleShortcutToggleFavorite(target.id);
        return;
      case "togglePinned":
        void handleTogglePinned(target.id);
        return;
      case "moveToGroup":
        if (!targetGroupId) return;
        void handleMoveToGroup(target, targetGroupId);
        return;
      case "editNote":
        handleOpenNote(target, "editNote");
        return;
      case "delete":
        if (!canDeleteItem(target)) return;
        void handleShortcutDelete(target.id);
        return;
    }
  };

  useTauriListen(TAURI_EVENT.CLIPBOARD_MENU_ACTION, (event) => {
    handleMenuActionRef.current(event.payload as ClipboardMenuActionPayload);
  });

  return {
    canDeleteItem,
    handleCloseNote,
    handleNoteSaved,
    handleOpenNote,
    handleShortcutDelete,
    handleShortcutOpen,
    handleShortcutToggleFavorite,
    handleTogglePinned,
  };
}
