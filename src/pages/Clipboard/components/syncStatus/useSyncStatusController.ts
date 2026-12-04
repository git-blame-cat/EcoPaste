import { useMount, useUnmount } from "ahooks";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type CloudDeviceDirectory,
  getSyncStatus,
  listCloudDevices,
  reconnectCloud,
  reconnectSyncPeer,
  type SyncStatus,
  showWindow,
} from "@/commands";
import { TAURI_EVENT } from "@/constants/events";
import { WINDOW_LABEL } from "@/constants/windows";
import { useTauriListen } from "@/hooks/useTauriListen";
import { useWindowLifecycle } from "@/hooks/useWindowLifecycle";
import { router } from "@/router";
import {
  isCurrentWindowDormant,
  isCurrentWindowVisible,
} from "@/stores/windowLifecycle";
import { isAndroid } from "@/utils/is";
import { log } from "@/utils/log";
import { createSyncStatusRefresh } from "../SyncStatusIcons.logic";
import type { AndroidSecondaryTarget } from "./SyncMobileSheets";

const HIDDEN_WARM_REFRESH_DEBOUNCE_MS = 120;

interface CloudDirectoryState {
  directory: CloudDeviceDirectory | null;
  error: boolean;
  key: string | null;
  loading: boolean;
}

/** 管理同步状态图标的状态拉取、云端设备目录与详情弹窗开关。 */
export function useSyncStatusController() {
  const lifecycle = useWindowLifecycle();
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [devicesOpen, setDevicesOpen] = useState(false);
  const [recordsOpen, setRecordsOpen] = useState(false);
  const [androidSecondary, setAndroidSecondary] =
    useState<AndroidSecondaryTarget>(null);
  const lastAndroidSecondaryRef = useRef<"cloud-details" | "lan-details">(
    "lan-details",
  );
  if (androidSecondary !== null) {
    lastAndroidSecondaryRef.current = androidSecondary;
  }
  const [detailsTarget, setDetailsTarget] = useState<"lan" | "cloud" | null>(
    null,
  );
  const lastDetailsTargetRef = useRef<"lan" | "cloud">("lan");
  if (detailsTarget !== null) {
    lastDetailsTargetRef.current = detailsTarget;
  }
  const [reconnectingKey, setReconnectingKey] = useState<string | null>(null);
  const [cloudDirectoryState, setCloudDirectoryState] =
    useState<CloudDirectoryState>({
      directory: null,
      error: false,
      key: null,
      loading: false,
    });

  const warmRefreshTimerRef = useRef<number | null>(null);
  const dirtyWhileDormantRef = useRef(false);
  const hasLoadedStatusRef = useRef(false);
  const mountedRef = useRef(false);
  const refreshRef = useRef<null | (() => Promise<void> | undefined)>(null);
  const directoryGenerationRef = useRef(0);

  if (!refreshRef.current) {
    refreshRef.current = createSyncStatusRefresh({
      isActive: () => {
        return mountedRef.current && !isCurrentWindowDormant();
      },
      onError: (error) => {
        log.error("load clipboard sync status failed", error);
      },
      read: getSyncStatus,
      write: (nextStatus) => {
        hasLoadedStatusRef.current = true;
        setStatus(nextStatus);
      },
    });
  }
  const refresh = refreshRef.current;

  const cloudSpaceKey =
    status?.enabled &&
    status.cloudEnabled &&
    status.paired &&
    status.cloudEndpointId
      ? `${status.groupId ?? ""}:${status.cloudEndpointId}`
      : null;

  const clearWarmRefreshTimer = useCallback(() => {
    if (warmRefreshTimerRef.current === null) return;

    window.clearTimeout(warmRefreshTimerRef.current);
    warmRefreshTimerRef.current = null;
  }, []);

  const loadCloudDirectory = useCallback(async () => {
    if (!cloudSpaceKey || !mountedRef.current) return;

    const targetKey = cloudSpaceKey;
    const generation = directoryGenerationRef.current + 1;
    directoryGenerationRef.current = generation;
    setCloudDirectoryState((current) => {
      return {
        directory: current.key === targetKey ? current.directory : null,
        error: false,
        key: targetKey,
        loading: true,
      };
    });
    try {
      const directory = await listCloudDevices({ silent: true });
      if (
        !mountedRef.current ||
        directoryGenerationRef.current !== generation
      ) {
        return;
      }
      setCloudDirectoryState({
        directory,
        error: false,
        key: targetKey,
        loading: false,
      });
    } catch {
      if (
        !mountedRef.current ||
        directoryGenerationRef.current !== generation
      ) {
        return;
      }
      setCloudDirectoryState((current) => {
        return {
          directory: current.key === targetKey ? current.directory : null,
          error: true,
          key: targetKey,
          loading: false,
        };
      });
    }
  }, [cloudSpaceKey]);

  function handleSyncUpdated() {
    if (!mountedRef.current) return;
    if (isCurrentWindowDormant()) {
      dirtyWhileDormantRef.current = true;
      clearWarmRefreshTimer();
      return;
    }
    if (isCurrentWindowVisible()) {
      dirtyWhileDormantRef.current = false;
      clearWarmRefreshTimer();
      void refresh();
      return;
    }

    clearWarmRefreshTimer();
    warmRefreshTimerRef.current = window.setTimeout(() => {
      warmRefreshTimerRef.current = null;
      if (!mountedRef.current || isCurrentWindowDormant()) {
        dirtyWhileDormantRef.current = true;
        return;
      }
      void refresh();
    }, HIDDEN_WARM_REFRESH_DEBOUNCE_MS);
  }

  useTauriListen(TAURI_EVENT.SYNC_UPDATED, handleSyncUpdated);

  useMount(() => {
    mountedRef.current = true;
    if (isCurrentWindowDormant()) {
      dirtyWhileDormantRef.current = true;
      return;
    }
    void refresh();
  });

  useUnmount(() => {
    mountedRef.current = false;
    directoryGenerationRef.current += 1;
    clearWarmRefreshTimer();
  });

  useEffect(() => {
    if (!lifecycle.initialized) return;

    if (!lifecycle.visible) {
      setDetailsTarget(null);
      setDevicesOpen(false);
      setRecordsOpen(false);
      setAndroidSecondary(null);
      if (lifecycle.phase === "dormant") {
        clearWarmRefreshTimer();
      }
      return;
    }

    clearWarmRefreshTimer();
    if (dirtyWhileDormantRef.current || !hasLoadedStatusRef.current) {
      dirtyWhileDormantRef.current = false;
      void refresh();
    }
  }, [
    clearWarmRefreshTimer,
    lifecycle.initialized,
    lifecycle.phase,
    lifecycle.visible,
    refresh,
  ]);

  useEffect(() => {
    if (detailsTarget !== "cloud" || !cloudSpaceKey) return;

    void loadCloudDirectory();
  }, [cloudSpaceKey, detailsTarget, loadCloudDirectory]);

  async function handleReconnect(deviceId?: string) {
    setReconnectingKey(deviceId ?? "all");
    try {
      setStatus(await reconnectSyncPeer(deviceId));
    } catch {
      // 命令层已统一记录并显示错误。
    } finally {
      setReconnectingKey(null);
    }
  }

  async function handleReconnectCloud() {
    setReconnectingKey("cloud");
    try {
      setStatus(await reconnectCloud());
      if (cloudSpaceKey) {
        void loadCloudDirectory();
      }
    } catch {
      // 命令层已统一记录并显示错误。
    } finally {
      setReconnectingKey(null);
    }
  }

  function handleRefreshCloudDirectory() {
    void loadCloudDirectory();
  }

  function openSecondaryWindow(label: string) {
    setDetailsTarget(null);
    void showWindow(label);
  }

  function handleOpenRecords() {
    if (!isAndroid) {
      openSecondaryWindow(WINDOW_LABEL.CLOUD_RECORDS);
      return;
    }
    setRecordsOpen(true);
  }

  function handleOpenDevices() {
    if (!isAndroid) {
      openSecondaryWindow(WINDOW_LABEL.CLOUD_DEVICES);
      return;
    }
    setDevicesOpen(true);
  }

  function handleOpenCloudDetailsWindow() {
    if (!isAndroid) {
      openSecondaryWindow(WINDOW_LABEL.CLOUD_DETAILS);
      return;
    }
    setAndroidSecondary("cloud-details");
  }

  function handleOpenLanDetailsWindow() {
    if (!isAndroid) {
      openSecondaryWindow(WINDOW_LABEL.LAN_DETAILS);
      return;
    }
    setAndroidSecondary("lan-details");
  }

  function handleOpenSettings() {
    setDetailsTarget(null);
    setAndroidSecondary(null);
    if (isAndroid) {
      void router.navigate("/preference");
      return;
    }
    void showWindow(WINDOW_LABEL.PREFERENCE);
  }

  function handleCloseDevices() {
    setDevicesOpen(false);
  }

  function handleCloseRecords() {
    setRecordsOpen(false);
  }

  function handleCloseAndroidSecondary() {
    setAndroidSecondary(null);
  }

  function handleOpenLanDetails() {
    setDetailsTarget("lan");
  }

  function handleOpenCloudDetails() {
    setDetailsTarget("cloud");
  }

  function handleLanDetailsOpenChange(open: boolean) {
    setDetailsTarget((current) => {
      if (open) return "lan";

      return current === "lan" ? null : current;
    });
  }

  function handleCloudDetailsOpenChange(open: boolean) {
    setDetailsTarget((current) => {
      if (open) return "cloud";

      return current === "cloud" ? null : current;
    });
  }

  function handleCloseDetails() {
    setDetailsTarget(null);
  }

  function handleReconnectAll() {
    void handleReconnect();
  }

  const activeDirectory =
    cloudSpaceKey && cloudDirectoryState.key === cloudSpaceKey
      ? cloudDirectoryState
      : null;

  return {
    activeDirectory,
    androidSecondary,
    cloudSpaceKey,
    detailsTarget,
    devicesOpen,
    handleCloseAndroidSecondary,
    handleCloseDetails,
    handleCloseDevices,
    handleCloseRecords,
    handleCloudDetailsOpenChange,
    handleLanDetailsOpenChange,
    handleOpenCloudDetails,
    handleOpenCloudDetailsWindow,
    handleOpenDevices,
    handleOpenLanDetails,
    handleOpenLanDetailsWindow,
    handleOpenRecords,
    handleOpenSettings,
    handleReconnect,
    handleReconnectAll,
    handleReconnectCloud,
    handleRefreshCloudDirectory,
    reconnectingKey,
    recordsOpen,
    renderedAndroidSecondary:
      androidSecondary ?? lastAndroidSecondaryRef.current,
    renderedDetailsTarget: detailsTarget ?? lastDetailsTargetRef.current,
    status,
  };
}
