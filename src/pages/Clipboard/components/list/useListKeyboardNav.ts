import { useEventListener } from "ahooks";
import type { RefObject } from "react";
import type { VirtuosoHandle } from "react-virtuoso";
import { hideWindow, pasteClipboardItem, writeToClipboard } from "@/commands";
import {
  CLIPBOARD_FOCUS_SEARCH_EVENT,
  CLIPBOARD_TYPE_TO_SEARCH_EVENT,
} from "@/constants/keyboard";
import { WINDOW_LABEL } from "@/constants/windows";
import {
  allowsEditableGlobalKeyboard,
  useKeyboardEvent,
} from "@/hooks/useKeyboardEvent";
import { toggleClipboardWindowPinned } from "@/stores/clipboardPin";
import { clipboardViewState } from "@/stores/clipboardView";
import type { ClipboardAction, ClipboardItem } from "@/types/clipboard";
import { isMac } from "@/utils/is";
import { isSpaceKey } from "../../hooks/useClipboardPreviewController";
import {
  focusClipboardCardElement,
  getNextKeyboardIndex,
  getOpenClipboardAction,
  requestRemoteFileDownload,
  shouldInterceptForRemoteDownload,
  shouldUseNativeCopy,
} from "./listHelpers";

interface UseListKeyboardNavInput {
  active: boolean;
  cardKeyboardModeRef: RefObject<boolean>;
  closePreview: (reason: string) => void;
  firstVisibleIndex: number;
  getActiveItem: () => ClipboardItem | null;
  getItem: (index: number) => ClipboardItem | null;
  getItemIndexById: (id: string) => number | null;
  handleKeyboardPreviewMove: (item: ClipboardItem) => void;
  handleOpenNote: (item: ClipboardItem, reason: string) => void;
  handlePreviewSpaceDown: (event: KeyboardEvent) => void;
  handleShortcutDelete: (id: string) => Promise<void>;
  handleShortcutOpen: (
    item: ClipboardItem,
    action: ClipboardAction,
  ) => Promise<void>;
  handleShortcutToggleFavorite: (id: string) => Promise<void>;
  handleTogglePinned: (id: string) => Promise<void>;
  itemElementMapRef: RefObject<Map<string, HTMLDivElement>>;
  loadRange: (startIndex: number, endIndex: number) => void;
  pendingCardFocusRef: RefObject<string | null>;
  previewItemId?: string | null;
  selectedId: string | null;
  setIsModifierPressed: (pressed: boolean) => void;
  setSelectedId: (id: string | null) => void;
  total: number;
  virtuosoRef: RefObject<VirtuosoHandle | null>;
}

/** 封装剪贴板列表键盘导航、快捷键动作及预览/过滤层级 Escape 退出。 */
export function useListKeyboardNav(input: UseListKeyboardNavInput) {
  const {
    active,
    cardKeyboardModeRef,
    closePreview,
    firstVisibleIndex,
    getActiveItem,
    getItem,
    getItemIndexById,
    handleKeyboardPreviewMove,
    handleOpenNote,
    handlePreviewSpaceDown,
    handleShortcutDelete,
    handleShortcutOpen,
    handleShortcutToggleFavorite,
    handleTogglePinned,
    itemElementMapRef,
    loadRange,
    pendingCardFocusRef,
    previewItemId,
    selectedId,
    setIsModifierPressed,
    setSelectedId,
    total,
    virtuosoRef,
  } = input;

  useEventListener("focusin", (event: FocusEvent) => {
    if (!allowsEditableGlobalKeyboard(event.target)) return;

    cardKeyboardModeRef.current = false;
    pendingCardFocusRef.current = null;
  });

  function isClipboardCardNavigationActive(target: HTMLElement | null) {
    return (
      cardKeyboardModeRef.current || Boolean(target?.closest('[role="option"]'))
    );
  }

  function closeTopEscapeLayer() {
    if (previewItemId !== void 0 && previewItemId !== null) {
      closePreview("escape");
      return;
    }

    if (clipboardViewState.groupId !== null) {
      clipboardViewState.groupId = null;
      return;
    }

    if (clipboardViewState.category !== null) {
      clipboardViewState.category = null;
      return;
    }

    void hideWindow(WINDOW_LABEL.CLIPBOARD);
  }

  function getNextKeyboardTarget(event: KeyboardEvent) {
    const nextIndex = getNextKeyboardIndex(
      getItemIndexById,
      firstVisibleIndex,
      selectedId,
      total,
      event.key,
    );
    const item = getItem(nextIndex);
    if (!item) {
      loadRange(nextIndex, nextIndex);
      return null;
    }

    return { index: nextIndex, item };
  }

  const handleKeyDown = (event: KeyboardEvent) => {
    if (!active) return;

    const eventTarget =
      event.target instanceof HTMLElement ? event.target : null;
    const target =
      eventTarget ?? (document.activeElement as HTMLElement | null);
    const isInputActive =
      target &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.isContentEditable);
    // macOS WebView 的输入法确认事件可能只通过遗留 keyCode=229 标记组合态。
    const shouldPasteFromSearch =
      isInputActive &&
      event.key === "Enter" &&
      !event.isComposing &&
      event.keyCode !== 229 &&
      allowsEditableGlobalKeyboard(target);

    if (
      isInputActive &&
      event.key === "ArrowDown" &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.shiftKey &&
      !event.isComposing &&
      event.keyCode !== 229 &&
      allowsEditableGlobalKeyboard(target)
    ) {
      event.preventDefault();

      const activeItem = getActiveItem();
      if (!activeItem) {
        target.focus();
        return;
      }

      const activeIndex = getItemIndexById(activeItem.id) ?? firstVisibleIndex;
      setSelectedId(activeItem.id);
      virtuosoRef.current?.scrollIntoView({
        behavior: "auto",
        index: activeIndex,
      });
      focusClipboardCardElement(
        activeItem.id,
        cardKeyboardModeRef,
        pendingCardFocusRef,
        itemElementMapRef,
      );

      return;
    }

    if (isInputActive) {
      if (event.key === "Escape") {
        event.preventDefault();
        closeTopEscapeLayer();
      }
      if (!shouldPasteFromSearch) return;
    }

    const eventModifierPressed = isMac ? event.metaKey : event.ctrlKey;
    setIsModifierPressed(eventModifierPressed);

    if (event.key === "Escape") {
      event.preventDefault();
      closeTopEscapeLayer();
      return;
    }

    if (
      event.key === "ArrowUp" &&
      !event.altKey &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.shiftKey &&
      isClipboardCardNavigationActive(target)
    ) {
      event.preventDefault();
      cardKeyboardModeRef.current = false;
      pendingCardFocusRef.current = null;
      window.dispatchEvent(new Event(CLIPBOARD_FOCUS_SEARCH_EVENT));
      return;
    }

    if (total === 0) return;

    if (event.key === "Enter") {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem) return;
      if (requestRemoteFileDownload(activeItem)) return;

      closePreview("enterPaste");
      pasteClipboardItem(activeItem.id, eventModifierPressed);
      return;
    }

    if (isSpaceKey(event)) {
      handlePreviewSpaceDown(event);
      return;
    }

    if (
      eventModifierPressed &&
      (event.key === "Backspace" || event.key === "Delete")
    ) {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem) return;
      void handleShortcutDelete(activeItem.id);
      return;
    }

    if (
      eventModifierPressed &&
      event.key.toLowerCase() === "c" &&
      !shouldUseNativeCopy(event)
    ) {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem || shouldInterceptForRemoteDownload(activeItem)) return;
      if (previewItemId === activeItem.id) closePreview("shortcutCopy");
      writeToClipboard(activeItem.id, false);
      return;
    }

    if (eventModifierPressed && event.key.toLowerCase() === "o") {
      const activeItem = getActiveItem();
      if (!activeItem) return;
      const openAction = getOpenClipboardAction(activeItem.availableActions);
      if (!openAction) return;

      event.preventDefault();
      void handleShortcutOpen(activeItem, openAction);
      return;
    }

    if (eventModifierPressed && event.key.toLowerCase() === "d") {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem) return;
      void handleShortcutToggleFavorite(activeItem.id);
      return;
    }

    if (eventModifierPressed && event.key.toLowerCase() === "t") {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem) return;
      void handleTogglePinned(activeItem.id);
      return;
    }

    if (eventModifierPressed && event.key.toLowerCase() === "p") {
      event.preventDefault();
      void toggleClipboardWindowPinned();
      return;
    }

    if (eventModifierPressed && event.key.toLowerCase() === "m") {
      event.preventDefault();
      const activeItem = getActiveItem();
      if (!activeItem) return;
      handleOpenNote(activeItem, "shortcutNote");
      return;
    }

    if (
      event.key !== "ArrowUp" &&
      event.key !== "ArrowDown" &&
      event.key !== "ArrowLeft" &&
      event.key !== "ArrowRight"
    ) {
      if (
        !eventModifierPressed &&
        !event.altKey &&
        event.key.length === 1 &&
        ![" ", "Enter", "Tab", "Escape"].includes(event.key)
      ) {
        cardKeyboardModeRef.current = false;
        pendingCardFocusRef.current = null;
        window.dispatchEvent(
          new CustomEvent(CLIPBOARD_TYPE_TO_SEARCH_EVENT, {
            detail: { key: event.key },
          }),
        );
      }
      return;
    }

    event.preventDefault();
    const next = getNextKeyboardTarget(event);
    if (!next) return;

    setSelectedId(next.item.id);
    virtuosoRef.current?.scrollIntoView({
      behavior: "auto",
      index: next.index,
    });
    focusClipboardCardElement(
      next.item.id,
      cardKeyboardModeRef,
      pendingCardFocusRef,
      itemElementMapRef,
    );
    handleKeyboardPreviewMove(next.item);
  };

  useKeyboardEvent("keydown", handleKeyDown);

  useKeyboardEvent("keyup", (event: KeyboardEvent) => {
    if (!active) return;

    setIsModifierPressed(isMac ? event.metaKey : event.ctrlKey);
  });
}
