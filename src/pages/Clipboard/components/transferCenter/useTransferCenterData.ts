import { useMount, useUnmount } from "ahooks";
import { App } from "antd";
import type { KeyboardEvent, MouseEvent } from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  cancelSyncTransfer,
  clearFinishedSyncTransfers,
  downloadRemoteFiles,
  getClipboardItem,
  getSyncStatus,
  type SyncBackfillProgress,
  type SyncInboundCatchupProgress,
  type SyncPeerCatchupStatus,
  type SyncPeerStatus,
  syncItemNow,
  type TransferTask,
} from "@/commands";
import { TAURI_EVENT } from "@/constants/events";
import {
  refreshSyncTransferActivity,
  useSyncTransferTasks,
} from "@/hooks/useSyncTransferActivity";
import { useTauriListen } from "@/hooks/useTauriListen";
import { useWindowLifecycle } from "@/hooks/useWindowLifecycle";
import { requestClipboardItemLocation } from "@/stores/clipboardItemLocation";
import { clipboardViewState } from "@/stores/clipboardView";
import { isCurrentWindowDormant } from "@/stores/windowLifecycle";
import type { ClipboardGroupRecord, ClipboardItem } from "@/types/clipboard";
import { listClipboardGroupsShared } from "../../dataRequests";
import {
  isTransferActive,
  isTransferFailed,
  sortTransferTasksForDisplay,
} from "../../utils/transferTasks";
import {
  SYNC_STATUS_REFRESH_DEBOUNCE_MS,
  type TransferFilter,
} from "./transferCenterHelpers";

/** 管理传输中心面板的数据加载、状态订阅、任务操作与记录定位。 */
export function useTransferCenterData() {
  const { message } = App.useApp();
  const { t } = useTranslation("clipboard");
  const lifecycle = useWindowLifecycle();
  const transferTasks = useSyncTransferTasks();

  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState<TransferFilter>("all");
  const [clearing, setClearing] = useState(false);
  const [groups, setGroups] = useState<ClipboardGroupRecord[]>([]);
  const [peers, setPeers] = useState<SyncPeerStatus[]>([]);
  const [backfill, setBackfill] = useState<SyncBackfillProgress | null>(null);
  const [inboundCatchup, setInboundCatchup] =
    useState<SyncInboundCatchupProgress | null>(null);
  const [servingCatchups, setServingCatchups] = useState<
    SyncPeerCatchupStatus[]
  >([]);
  const [itemsById, setItemsById] = useState(() => {
    return new Map<string, ClipboardItem | null>();
  });

  const itemsByIdRef = useRef(itemsById);
  const pendingItemIdsRef = useRef(new Set<string>());
  const mountedRef = useRef(false);
  const statusTimerRef = useRef<number | null>(null);
  const statusDirtyRef = useRef(false);
  const statusLoadedRef = useRef(false);

  function cacheItems(entries: Array<readonly [string, ClipboardItem | null]>) {
    if (!mountedRef.current || entries.length === 0) return;

    const next = new Map(itemsByIdRef.current);
    for (const [itemId, item] of entries) next.set(itemId, item);
    itemsByIdRef.current = next;
    setItemsById(next);
  }

  async function loadItemContexts(itemIds: string[]) {
    const missingIds = [...new Set(itemIds)].filter((itemId) => {
      return (
        !itemsByIdRef.current.has(itemId) &&
        !pendingItemIdsRef.current.has(itemId)
      );
    });
    if (missingIds.length === 0) return;

    for (const itemId of missingIds) pendingItemIdsRef.current.add(itemId);
    const entries = await Promise.all(
      missingIds.map(async (itemId) => {
        try {
          return [itemId, await getClipboardItem(itemId)] as const;
        } catch {
          return [itemId, null] as const;
        } finally {
          pendingItemIdsRef.current.delete(itemId);
        }
      }),
    );
    cacheItems(entries);
  }

  async function loadGroups() {
    try {
      const records = await listClipboardGroupsShared();
      if (mountedRef.current) setGroups(records);
    } catch {
      // 命令层已统一显示错误。
    }
  }

  const clearStatusTimer = useCallback(() => {
    if (statusTimerRef.current === null) return;

    window.clearTimeout(statusTimerRef.current);
    statusTimerRef.current = null;
  }, []);

  const loadSyncStatus = useCallback(async () => {
    try {
      const status = await getSyncStatus();
      if (!mountedRef.current) return;

      statusLoadedRef.current = true;
      setPeers(status.peers);
      setBackfill(status.backfill);
      setInboundCatchup(status.inboundCatchup);
      setServingCatchups(status.servingCatchups);
    } catch {
      // 命令层已统一显示错误。
    }
  }, []);

  const scheduleSyncStatusRefresh = useCallback(() => {
    if (!mountedRef.current) return;
    if (isCurrentWindowDormant()) {
      statusDirtyRef.current = true;
      clearStatusTimer();
      return;
    }

    clearStatusTimer();
    statusTimerRef.current = window.setTimeout(() => {
      statusTimerRef.current = null;
      if (!mountedRef.current || isCurrentWindowDormant()) {
        statusDirtyRef.current = true;
        return;
      }
      void loadSyncStatus();
    }, SYNC_STATUS_REFRESH_DEBOUNCE_MS);
  }, [clearStatusTimer, loadSyncStatus]);

  useMount(() => {
    mountedRef.current = true;
    if (isCurrentWindowDormant()) {
      statusDirtyRef.current = true;
      return;
    }
    void loadSyncStatus();
  });

  useUnmount(() => {
    mountedRef.current = false;
    clearStatusTimer();
  });

  useTauriListen(TAURI_EVENT.CLIPBOARD_GROUPS_UPDATED, () => {
    if (open) void loadGroups();
  });

  useTauriListen(TAURI_EVENT.SYNC_UPDATED, () => {
    scheduleSyncStatusRefresh();
  });

  useEffect(() => {
    if (!lifecycle.initialized) return;
    if (!lifecycle.visible) {
      setOpen(false);
      if (lifecycle.phase === "dormant") clearStatusTimer();
      return;
    }

    if (statusDirtyRef.current || !statusLoadedRef.current) {
      statusDirtyRef.current = false;
      clearStatusTimer();
      void loadSyncStatus();
    }
  }, [
    clearStatusTimer,
    lifecycle.initialized,
    lifecycle.phase,
    lifecycle.visible,
    loadSyncStatus,
  ]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 每次打开读取当前详情，关闭期间不查询展示数据。
  useEffect(() => {
    if (!open) return;

    void loadGroups();
    void loadSyncStatus();
  }, [open, loadSyncStatus]);

  const sorted = useMemo(() => {
    return sortTransferTasksForDisplay(
      transferTasks.filter((task) => {
        return task.target !== "import" || task.phase !== "completed";
      }),
    );
  }, [transferTasks]);

  const activeCount = useMemo(() => {
    return sorted.filter((task) => {
      return isTransferActive(task);
    }).length;
  }, [sorted]);

  const failedCount = useMemo(() => {
    return sorted.filter((task) => {
      return isTransferFailed(task);
    }).length;
  }, [sorted]);

  const finishedCount = sorted.length - activeCount;

  const filteredTasks = useMemo(() => {
    if (filter === "active") {
      return sorted.filter((task) => {
        return isTransferActive(task);
      });
    }
    if (filter === "finished") {
      return sorted.filter((task) => {
        return !isTransferActive(task);
      });
    }
    return sorted;
  }, [filter, sorted]);

  const visibleItemIdsKey = useMemo(() => {
    return filteredTasks
      .map((task) => {
        return task.itemId;
      })
      .join("\0");
  }, [filteredTasks]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 仅在弹窗打开且展示集合变化时补载上下文，进度心跳不重复查询数据库。
  useEffect(() => {
    if (!open) return;

    void loadItemContexts(
      filteredTasks.map((task) => {
        return task.itemId;
      }),
    );
  }, [open, visibleItemIdsKey]);

  async function handleCancel(event: MouseEvent<HTMLButtonElement>) {
    event.stopPropagation();
    const taskId = event.currentTarget.dataset.taskId;
    const task = sorted.find((candidate: TransferTask) => {
      return candidate.id === taskId;
    });
    if (!task) return;

    try {
      await cancelSyncTransfer(task.id);
    } catch {
      // 命令层已统一显示错误。
    }
  }

  async function handleRetry(event: MouseEvent<HTMLButtonElement>) {
    event.stopPropagation();
    const taskId = event.currentTarget.dataset.taskId;
    const task = sorted.find((candidate: TransferTask) => {
      return candidate.id === taskId;
    });
    if (!task || task.direction === "serve") return;

    try {
      if (task.direction === "download") {
        await downloadRemoteFiles(task.itemId);
        return;
      }
      await syncItemNow(task.itemId, task.route);
    } catch {
      // 命令层已统一显示错误。
    }
  }

  async function locateItem(itemId: string) {
    try {
      const item = await getClipboardItem(itemId);
      cacheItems([[itemId, item]]);
      if (!item) {
        void message.info(t("transferCenter.itemMissing"));
        return;
      }

      const visibleGroupId = groups.some((group) => {
        return group.id === item.groupId && !group.isHidden;
      })
        ? item.groupId
        : null;

      const canKeepCurrentView =
        clipboardViewState.keyword === "" &&
        clipboardViewState.range === "all" &&
        (clipboardViewState.groupId === null
          ? clipboardViewState.category === null ||
            clipboardViewState.category === item.kind
          : clipboardViewState.groupId === visibleGroupId);

      const nextGroupId = canKeepCurrentView
        ? clipboardViewState.groupId
        : visibleGroupId;
      const nextCategory = canKeepCurrentView
        ? clipboardViewState.category
        : visibleGroupId
          ? null
          : item.kind;

      clipboardViewState.keyword = "";
      clipboardViewState.range = "all";
      clipboardViewState.groupId = nextGroupId;
      clipboardViewState.category = nextCategory;

      requestClipboardItemLocation({
        category: nextCategory,
        groupId: nextGroupId,
        itemId,
        range: "all",
      });
      setOpen(false);
    } catch {
      // 命令层已统一显示错误。
    }
  }

  function handleLocate(event: MouseEvent<HTMLDivElement>) {
    const itemId = event.currentTarget.dataset.itemId;
    if (itemId) void locateItem(itemId);
  }

  function handleLocateKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.target !== event.currentTarget) return;
    if (event.key !== "Enter" && event.key !== " ") return;

    event.preventDefault();
    const itemId = event.currentTarget.dataset.itemId;
    if (itemId) void locateItem(itemId);
  }

  function handleOpenChange(nextOpen: boolean) {
    setOpen(nextOpen);
    if (nextOpen) void refreshSyncTransferActivity();
  }

  function handleSelectFilter(event: MouseEvent<HTMLButtonElement>) {
    const nextFilter = event.currentTarget.dataset.filter as
      | TransferFilter
      | undefined;
    if (nextFilter) setFilter(nextFilter);
  }

  async function handleClearFinished(event: MouseEvent<HTMLElement>) {
    event.stopPropagation();
    if (clearing) return;

    setClearing(true);
    try {
      await clearFinishedSyncTransfers();
      await refreshSyncTransferActivity();
    } catch {
      // 命令层已统一显示错误。
    } finally {
      setClearing(false);
    }
  }

  return {
    activeCount,
    backfill,
    clearing,
    failedCount,
    filter,
    filteredTasks,
    finishedCount,
    groups,
    handleCancel,
    handleClearFinished,
    handleLocate,
    handleLocateKeyDown,
    handleOpenChange,
    handleRetry,
    handleSelectFilter,
    inboundCatchup,
    itemsById,
    open,
    peers,
    servingCatchups,
    sorted,
  };
}
