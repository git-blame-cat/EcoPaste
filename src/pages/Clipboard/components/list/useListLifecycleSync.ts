import { useMount, useUnmount } from "ahooks";
import type { RefObject } from "react";
import { useEffect, useRef } from "react";
import type { VirtuosoHandle } from "react-virtuoso";
import { getClipboardItem, getClipboardItemIndex } from "@/commands";
import { TAURI_EVENT } from "@/constants/events";
import {
  parseWindowOpenGroupId,
  WINDOW_OPEN_SELECTION_ALL,
  WINDOW_OPEN_SELECTION_PRESERVE,
} from "@/constants/windowOpenSelection";
import type { useClipboardItems } from "@/hooks/useClipboardItems";
import { useTauriListen } from "@/hooks/useTauriListen";
import { useWindowLifecycle } from "@/hooks/useWindowLifecycle";
import {
  type ClipboardItemLocationRequest,
  clipboardItemLocationState,
  consumeClipboardItemLocation,
} from "@/stores/clipboardItemLocation";
import { clipboardStatsState } from "@/stores/clipboardStats";
import { clipboardViewState } from "@/stores/clipboardView";
import { settingsState } from "@/stores/settings";
import {
  isCurrentWindowDormant,
  isCurrentWindowVisible,
  windowLifecycleState,
} from "@/stores/windowLifecycle";
import type {
  ClipboardGroupRecord,
  ClipboardItem,
  ClipboardItemSort,
  ClipboardKind,
  ClipboardRange,
} from "@/types/clipboard";
import { isAndroid } from "@/utils/is";
import { recordStartupTiming } from "@/utils/startupTiming";
import { listClipboardGroupsShared } from "../../dataRequests";
import {
  type ClipboardUpdatedPayload,
  focusClipboardCardElement,
  HIDDEN_RANGE_REFRESH_DEBOUNCE_MS,
  type SourceAppUpdatedPayload,
  shouldRefreshCurrentGroup,
} from "./listHelpers";

interface UseListLifecycleSyncInput {
  active: boolean;
  cardKeyboardModeRef: RefObject<boolean>;
  category: ClipboardKind | null;
  closePreview: (reason: string) => void;
  fileMaxCount: number;
  groupId: string | null;
  isAtTopRef: RefObject<boolean>;
  itemElementMapRef: RefObject<Map<string, HTMLDivElement>>;
  items: ReturnType<typeof useClipboardItems>;
  keyword: string;
  onMounted: () => void;
  pendingCardFocusRef: RefObject<string | null>;
  pendingScrollAlignRef: RefObject<{ index: number; itemId: string } | null>;
  range: ClipboardRange;
  redactSecrets: boolean;
  setCustomGroups: (groups: ClipboardGroupRecord[]) => void;
  setSelectedId: (id: string | null) => void;
  sort: ClipboardItemSort;
  virtuosoRef: RefObject<VirtuosoHandle | null>;
}

/** 管理剪贴板列表的数据监听、隐藏期补刷、显隐重置、跨弹窗定位与分组同步。 */
export function useListLifecycleSync(input: UseListLifecycleSyncInput) {
  const {
    active,
    cardKeyboardModeRef,
    category,
    closePreview,
    fileMaxCount,
    groupId,
    isAtTopRef,
    itemElementMapRef,
    items,
    keyword,
    onMounted,
    pendingCardFocusRef,
    pendingScrollAlignRef,
    range,
    redactSecrets,
    setCustomGroups,
    setSelectedId,
    sort,
    virtuosoRef,
  } = input;

  const {
    invalidate,
    loadRange,
    loadedInitial,
    loadedItems,
    loading,
    patchSourceApp,
    queryReady,
    reload,
    reloadCurrentRange,
    total,
    upsertItem,
  } = items;

  const lifecycle = useWindowLifecycle();
  const locatingRequestRef = useRef<number | null>(null);
  const startupPresentedRef = useRef(false);
  const closePreviewRef = useRef(closePreview);
  const displaySettingsMountedRef = useRef(false);
  const keywordRef = useRef("");
  const reloadCurrentRangeRef = useRef<() => void>(() => {});
  const requestReloadAtTopRef = useRef<() => void>(() => {});
  const deferredReloadRef = useRef(false);
  const hiddenRangeRefreshTimerRef = useRef<number | null>(null);
  const hiddenRangeRefreshInFlightRef = useRef(false);
  const hiddenRangeRefreshPendingRef = useRef(false);
  const previousVisibleRef = useRef<boolean | null>(
    isAndroid ? windowLifecycleState.visible : null,
  );
  const lastAppliedGenerationRef = useRef(
    isAndroid ? windowLifecycleState.generation : 0,
  );

  closePreviewRef.current = closePreview;
  reloadCurrentRangeRef.current = reloadCurrentRange;

  function clearHiddenRangeRefreshTimer() {
    if (hiddenRangeRefreshTimerRef.current === null) return;

    window.clearTimeout(hiddenRangeRefreshTimerRef.current);
    hiddenRangeRefreshTimerRef.current = null;
  }

  function requestReloadAtTop() {
    if (!isAtTopRef.current) {
      invalidate();
      deferredReloadRef.current = true;
      return;
    }

    deferredReloadRef.current = false;
    reload();
  }

  requestReloadAtTopRef.current = requestReloadAtTop;

  function consumeDeferredReloadAtTop() {
    if (!deferredReloadRef.current) return;

    requestReloadAtTop();
  }

  async function flushHiddenRangeRefresh() {
    if (!hiddenRangeRefreshPendingRef.current) return;
    if (hiddenRangeRefreshInFlightRef.current) return;

    clearHiddenRangeRefreshTimer();
    hiddenRangeRefreshPendingRef.current = false;
    hiddenRangeRefreshInFlightRef.current = true;
    deferredReloadRef.current = false;
    try {
      await reloadCurrentRange();
    } finally {
      hiddenRangeRefreshInFlightRef.current = false;
      if (hiddenRangeRefreshPendingRef.current) {
        if (isCurrentWindowVisible()) {
          void flushHiddenRangeRefresh();
        } else {
          scheduleHiddenRangeRefresh();
        }
      }
    }
  }

  function scheduleHiddenRangeRefresh() {
    hiddenRangeRefreshPendingRef.current = true;
    clearHiddenRangeRefreshTimer();
    if (isCurrentWindowDormant()) return;

    hiddenRangeRefreshTimerRef.current = window.setTimeout(() => {
      hiddenRangeRefreshTimerRef.current = null;
      if (isCurrentWindowDormant()) return;

      void flushHiddenRangeRefresh();
    }, HIDDEN_RANGE_REFRESH_DEBOUNCE_MS);
  }

  useEffect(() => {
    if (!active || !loadedInitial || startupPresentedRef.current) return;

    let paintFrame = 0;
    const frame = requestAnimationFrame(() => {
      paintFrame = requestAnimationFrame(() => {
        recordStartupTiming("clipboard-painted", {
          loadedItems: loadedItems.size,
          total,
        });
        startupPresentedRef.current = true;
      });
    });
    return () => {
      cancelAnimationFrame(frame);
      cancelAnimationFrame(paintFrame);
    };
  }, [active, loadedInitial, loadedItems.size, total]);

  async function locateRequestedItem(request: ClipboardItemLocationRequest) {
    locatingRequestRef.current = request.requestId;
    let shouldConsume = false;
    try {
      const index = await getClipboardItemIndex(request.itemId, {
        favorite: request.range === "favorite" ? true : void 0,
        groupId: request.groupId ?? void 0,
        kind: request.category ?? void 0,
        sort,
      });
      if (clipboardItemLocationState.request?.requestId !== request.requestId)
        return;
      if (
        clipboardViewState.groupId !== request.groupId ||
        clipboardViewState.category !== request.category ||
        clipboardViewState.range !== request.range ||
        clipboardViewState.keyword !== ""
      ) {
        return;
      }

      shouldConsume = true;
      if (index === null) return;

      setSelectedId(request.itemId);
      loadRange(Math.max(0, index - 5), index + 5);
      pendingScrollAlignRef.current = { index, itemId: request.itemId };
      virtuosoRef.current?.scrollToIndex({
        align: "center",
        behavior: "auto",
        index,
      });
      focusClipboardCardElement(
        request.itemId,
        cardKeyboardModeRef,
        pendingCardFocusRef,
        itemElementMapRef,
      );

      const mountedNode = itemElementMapRef.current.get(request.itemId);
      if (mountedNode) {
        pendingScrollAlignRef.current = null;
        window.requestAnimationFrame(() => {
          if (itemElementMapRef.current.get(request.itemId) !== mountedNode) {
            return;
          }
          virtuosoRef.current?.scrollToIndex({
            align: "center",
            behavior: "auto",
            index,
          });
          mountedNode.focus({ preventScroll: true });
        });
      }
    } catch {
      shouldConsume = true;
    } finally {
      if (shouldConsume) {
        consumeClipboardItemLocation(request.requestId);
      }
      if (locatingRequestRef.current === request.requestId) {
        locatingRequestRef.current = null;
      }
    }
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: 请求内容由共享状态携带，需等待目标查询真实提交后再定位。
  useEffect(() => {
    const request = clipboardItemLocationState.request;
    if (!active || !queryReady || loading || !request) return;
    if (locatingRequestRef.current === request.requestId) return;
    if (
      request.groupId !== groupId ||
      request.category !== category ||
      request.range !== range ||
      keyword !== ""
    ) {
      return;
    }

    void locateRequestedItem(request);
  }, [active, category, groupId, keyword, loading, queryReady, range, sort]);

  useEffect(() => {
    if (active && loadedInitial) clipboardStatsState.total = total;
  }, [active, loadedInitial, total]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 所有查询维度变化都必须重置列表交互状态，实际重载由 useClipboardItems 负责
  useEffect(() => {
    setSelectedId(null);
    if (keywordRef.current !== keyword) keywordRef.current = keyword;
    deferredReloadRef.current = false;
    closePreviewRef.current("filterChange");
  }, [category, groupId, keyword, range]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 仅按影响列表 payload 的展示设置触发重拉，函数引用用 ref 读取最新值
  useEffect(() => {
    if (!displaySettingsMountedRef.current) {
      displaySettingsMountedRef.current = true;
      return;
    }

    closePreviewRef.current("displaySettingChange");
    reloadCurrentRangeRef.current();
  }, [fileMaxCount, redactSecrets]);

  const loadGroups = async () => {
    const groups = await listClipboardGroupsShared();
    setCustomGroups(groups);
  };

  useMount(() => {
    onMounted();
    void loadGroups();
  });

  useUnmount(() => {
    hiddenRangeRefreshPendingRef.current = false;
    clearHiddenRangeRefreshTimer();
  });

  useEffect(() => {
    if (!isAndroid || !active) return;

    const handleMobileFocus = () => {
      requestReloadAtTopRef.current();
    };
    const handleMobileVisibilityChange = () => {
      if (!document.hidden) handleMobileFocus();
    };

    window.addEventListener("focus", handleMobileFocus);
    document.addEventListener("visibilitychange", handleMobileVisibilityChange);
    return () => {
      window.removeEventListener("focus", handleMobileFocus);
      document.removeEventListener(
        "visibilitychange",
        handleMobileVisibilityChange,
      );
    };
  }, [active]);

  useTauriListen(TAURI_EVENT.CLIPBOARD_GROUPS_UPDATED, () => {
    void loadGroups();
  });

  async function refreshClipboardItem(payload: ClipboardUpdatedPayload) {
    if (!payload.id) return;

    try {
      const item = await getClipboardItem(payload.id);
      if (!item) {
        requestReloadAtTop();
        return;
      }

      upsertItem(item, { existing: payload.deduplicated === true });
    } catch {
      requestReloadAtTop();
    }
  }

  useTauriListen<ClipboardUpdatedPayload>(
    TAURI_EVENT.CLIPBOARD_UPDATED,
    (event) => {
      const payload = event.payload;
      if (
        payload.cleanup === void 0 &&
        !payload.imported &&
        !payload.reconciled &&
        !shouldRefreshCurrentGroup(range, category, groupId, payload.kind)
      ) {
        return;
      }

      if (!isCurrentWindowVisible() || !active) {
        scheduleHiddenRangeRefresh();
        return;
      }

      if (payload.cleanup !== void 0) {
        closePreview("cleanup");
        setSelectedId(null);
        deferredReloadRef.current = false;
        if (active && clipboardStatsState.total !== null) {
          clipboardStatsState.total = Math.max(
            clipboardStatsState.total - payload.cleanup,
            0,
          );
        }
        requestReloadAtTop();
        return;
      }

      if (payload.imported) {
        closePreview("backupImport");
        setSelectedId(null);
        requestReloadAtTop();
        return;
      }

      if (payload.reconciled) {
        requestReloadAtTop();
        return;
      }

      if (!isAtTopRef.current) {
        invalidate();
        deferredReloadRef.current = true;
        return;
      }

      if (!payload.id || keyword.trim()) {
        requestReloadAtTop();
        return;
      }

      void refreshClipboardItem(payload);
    },
  );

  async function refreshSourceApp(appId: string, itemId: string) {
    try {
      const item = await getClipboardItem(itemId);
      if (item) patchSourceApp(appId, item);
    } catch {
      // 单条来源应用补丁失败不影响当前列表，下次正常列表查询会自动校正。
    }
  }

  useTauriListen<SourceAppUpdatedPayload>(
    TAURI_EVENT.SOURCE_APP_UPDATED,
    (event) => {
      if (!isCurrentWindowVisible()) {
        scheduleHiddenRangeRefresh();
        return;
      }

      if (!event.payload?.appId) {
        void reloadCurrentRangeRef.current();
        return;
      }

      const sourceItem = [...loadedItems.values()].find(
        (item: ClipboardItem) => {
          return item.sourceAppId === event.payload.appId;
        },
      );
      if (!sourceItem) return;

      void refreshSourceApp(event.payload.appId, sourceItem.id);
    },
  );

  function applyWindowOpenReset() {
    const {
      scrollToTopOnOpen,
      selectCategoryOnOpen,
      selectGroupOnOpen,
      selectRangeOnOpen,
    } = settingsState.clipboard.window;
    const shouldResetSelection =
      selectRangeOnOpen !== WINDOW_OPEN_SELECTION_PRESERVE ||
      selectCategoryOnOpen !== WINDOW_OPEN_SELECTION_PRESERVE ||
      selectGroupOnOpen !== WINDOW_OPEN_SELECTION_PRESERVE;
    if (!scrollToTopOnOpen && !shouldResetSelection) return;

    closePreviewRef.current("windowOpenReset");

    if (selectRangeOnOpen !== WINDOW_OPEN_SELECTION_PRESERVE) {
      clipboardViewState.range = selectRangeOnOpen;
    }

    if (selectCategoryOnOpen === WINDOW_OPEN_SELECTION_ALL) {
      clipboardViewState.category = null;
    } else if (selectCategoryOnOpen !== WINDOW_OPEN_SELECTION_PRESERVE) {
      clipboardViewState.category = selectCategoryOnOpen;
    }

    const openGroupId = parseWindowOpenGroupId(selectGroupOnOpen);
    if (selectGroupOnOpen === WINDOW_OPEN_SELECTION_ALL) {
      clipboardViewState.groupId = null;
    } else if (openGroupId) {
      clipboardViewState.groupId = openGroupId;
    }

    if (!scrollToTopOnOpen) return;

    setSelectedId(null);
    virtuosoRef.current?.scrollToIndex({ behavior: "auto", index: 0 });
    consumeDeferredReloadAtTop();
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: 生命周期代次和显隐由共享状态推进，打开重置通过 ref 读取最新列表回调。
  useEffect(() => {
    if (!lifecycle.initialized) return;

    if (lifecycle.phase === "dormant") {
      clearHiddenRangeRefreshTimer();
    }

    if (!lifecycle.visible) {
      if (previousVisibleRef.current !== false) {
        cardKeyboardModeRef.current = false;
        pendingCardFocusRef.current = null;
        if (deferredReloadRef.current) {
          scheduleHiddenRangeRefresh();
        }
      }
      previousVisibleRef.current = false;
      return;
    }

    const opened =
      previousVisibleRef.current === false ||
      lastAppliedGenerationRef.current !== lifecycle.generation;
    previousVisibleRef.current = true;
    lastAppliedGenerationRef.current = lifecycle.generation;
    if (!opened) return;

    void flushHiddenRangeRefresh();
    if (!isAndroid && active) {
      applyWindowOpenReset();
    }
  }, [
    active,
    lifecycle.generation,
    lifecycle.initialized,
    lifecycle.phase,
    lifecycle.visible,
  ]);

  return {
    consumeDeferredReloadAtTop,
  };
}
