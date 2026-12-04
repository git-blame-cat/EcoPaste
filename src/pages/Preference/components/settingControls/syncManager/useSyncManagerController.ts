import { useMount, useUnmount } from "ahooks";
import type { RadioChangeEvent } from "antd";
import type { ChangeEvent } from "react";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  createSyncGroup,
  discoverNearbySyncSpaces,
  exportSyncPairingCode,
  getSyncStatus,
  inspectSyncPairingCode,
  joinSyncGroup,
  leaveSyncGroup,
  type NearbyJoinAttempt,
  type NearbySyncDevice,
  type NearbySyncSpace,
  reconnectCloud,
  reconnectSyncPeer,
  removeSyncPeer,
  requestNearbySyncJoin,
  type SyncPeerStatus,
  type SyncStatus,
  setCloudRelayAuthToken,
  setSyncDeviceName,
  showWindow,
  syncNow,
} from "@/commands";
import { TAURI_EVENT } from "@/constants/events";
import { WINDOW_LABEL } from "@/constants/windows";
import { useAndroidBack } from "@/hooks/useAndroidBack";
import { useTauriListen } from "@/hooks/useTauriListen";
import { updateSettings } from "@/stores/settings";
import type { CloudRelayMode } from "@/types/settings";
import { getModalApi } from "@/utils/feedback";
import { isAndroid } from "@/utils/is";
import { log } from "@/utils/log";
import type { SyncQrScannerHandle } from "../SyncQrScanner";
import { splitAddressLines } from "./syncManagerHelpers";

/** 封装同步设备管理控件的全部状态、事件监听与业务操作。 */
export function useSyncManagerController() {
  const { t } = useTranslation("preferences");
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [reconnectingKey, setReconnectingKey] = useState<string | null>(null);
  const [removingKey, setRemovingKey] = useState<string | null>(null);
  const [pairingCode, setPairingCode] = useState("");
  const [pairingCodeOpen, setPairingCodeOpen] = useState(false);
  const [joinOpen, setJoinOpen] = useState(false);
  const [scannerOpen, setScannerOpen] = useState(false);
  const [joinCode, setJoinCode] = useState("");
  const [deviceName, setDeviceName] = useState("");
  const [cloudEndpointId, setCloudEndpointId] = useState("");
  const [cloudDirectAddresses, setCloudDirectAddresses] = useState("");
  const [cloudRelayUrls, setCloudRelayUrls] = useState("");
  const [cloudRelayMode, setCloudRelayMode] = useState<CloudRelayMode>("off");
  const [cloudRelayToken, setCloudRelayToken] = useState("");
  const [devicesOpen, setDevicesOpen] = useState(false);
  const [recordsOpen, setRecordsOpen] = useState(false);
  const [nearbySpaces, setNearbySpaces] = useState<NearbySyncSpace[]>([]);
  const [nearbyLoading, setNearbyLoading] = useState(false);
  const [joinAttempt, setJoinAttempt] = useState<NearbyJoinAttempt | null>(
    null,
  );
  const [cloudConfigOpen, setCloudConfigOpen] = useState(false);

  const deviceNameDirtyRef = useRef(false);
  const cloudConfigDirtyRef = useRef(false);
  const cloudRelayTokenDirtyRef = useRef(false);
  const mountedRef = useRef(false);
  const qrScannerRef = useRef<SyncQrScannerHandle | null>(null);
  const joinAttemptRequestIdRef = useRef<string | null>(null);

  async function refresh() {
    try {
      const next = await getSyncStatus();
      if (!mountedRef.current) return;

      setStatus(next);
      if (!deviceNameDirtyRef.current) {
        setDeviceName(next.deviceName);
      }
      if (!cloudConfigDirtyRef.current) {
        setCloudEndpointId(next.cloudEndpointId);
        setCloudDirectAddresses(next.cloudDirectAddresses.join("\n"));
        setCloudRelayUrls(next.cloudRelayUrls.join("\n"));
        setCloudRelayMode(next.cloudRelayMode);
        if (!cloudRelayTokenDirtyRef.current) {
          setCloudRelayToken("");
        }
      }
    } catch (error) {
      log.error("load sync settings status failed", error);
    }
  }

  function clearJoinAttempt() {
    joinAttemptRequestIdRef.current = null;
    setJoinAttempt(null);
  }

  useTauriListen(TAURI_EVENT.SYNC_UPDATED, () => {
    void refresh();
  });

  useTauriListen<NearbyJoinAttempt>(
    TAURI_EVENT.SYNC_JOIN_ATTEMPT_UPDATED,
    (event) => {
      if (joinAttemptRequestIdRef.current !== event.payload.requestId) return;

      if (event.payload.state === "approved") {
        clearJoinAttempt();
        setJoinOpen(false);
        setNearbySpaces([]);
        void refresh();
        return;
      }

      setJoinAttempt(event.payload);
    },
  );

  useMount(() => {
    mountedRef.current = true;
    void refresh();
  });

  useUnmount(() => {
    mountedRef.current = false;
  });

  async function run(action: () => Promise<unknown>) {
    setLoading(true);
    try {
      await action();
      await refresh();
    } catch {
      // 命令层已统一记录并显示错误。
    } finally {
      setLoading(false);
    }
  }

  function closeScanner() {
    qrScannerRef.current?.stop();
    setScannerOpen(false);
  }

  function closeCloudConfig() {
    setCloudConfigOpen(false);
  }

  useAndroidBack(scannerOpen, closeScanner);
  useAndroidBack(cloudConfigOpen, closeCloudConfig);

  async function handleCreate() {
    await run(async () => {
      const code = await createSyncGroup();
      setPairingCode(code);
      setPairingCodeOpen(true);
    });
  }

  async function handleEnable() {
    await run(async () => {
      await updateSettings({ sync: { enabled: true } });
    });
  }

  async function handleExport() {
    await run(async () => {
      const code = await exportSyncPairingCode();
      setPairingCode(code);
      setPairingCodeOpen(true);
    });
  }

  async function joinWithPairingCode(code: string, replaceExisting: boolean) {
    await run(async () => {
      await joinSyncGroup(code, replaceExisting);
      setJoinCode("");
      setJoinOpen(false);
      clearJoinAttempt();
    });
  }

  async function processPairingCode(codeInput: string) {
    const code = codeInput.trim();
    setJoinCode(code);
    closeScanner();
    const preview = await inspectSyncPairingCode(code);
    if (!status?.paired || preview.sameGroup) {
      await joinWithPairingCode(code, false);
      return;
    }

    setJoinOpen(false);
    getModalApi().confirm({
      cancelText: t("sync.conflict.keepLocal"),
      centered: true,
      content: t("sync.conflict.warning", {
        device: preview.inviterDeviceName,
      }),
      okText: t("sync.conflict.joinRemote", {
        device: preview.inviterDeviceName,
      }),
      onCancel: async () => {
        await handleExport();
        clearJoinAttempt();
      },
      onOk: async () => {
        await joinWithPairingCode(code, true);
      },
      title: t("sync.conflict.title"),
    });
  }

  async function handleJoin() {
    try {
      await processPairingCode(joinCode);
    } catch {
      // 命令层已统一记录并显示错误。
    }
  }

  async function joinScannedDevice(code: string) {
    try {
      await processPairingCode(code);
    } catch {
      // 命令层已统一显示错误，保留配对码输入界面供用户重试。
    }
  }

  function handleScanDetected(code: string) {
    void joinScannedDevice(code);
  }

  function handleLeave() {
    getModalApi().confirm({
      cancelText: t("sync.actions.cancel"),
      centered: true,
      content: t("sync.leaveWarning"),
      okButtonProps: { danger: true },
      okText: t("sync.actions.leave"),
      onOk: async () => {
        await run(leaveSyncGroup);
      },
      title: t("sync.leaveTitle"),
    });
  }

  async function handleSaveName() {
    await run(async () => {
      await setSyncDeviceName(deviceName);
      deviceNameDirtyRef.current = false;
    });
  }

  function handleDeviceNameChange(event: ChangeEvent<HTMLInputElement>) {
    deviceNameDirtyRef.current = true;
    setDeviceName(event.target.value);
  }

  function handleSyncNow() {
    void run(syncNow);
  }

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

  function handleReconnectAll() {
    void handleReconnect();
  }

  async function handleReconnectCloud() {
    setReconnectingKey("cloud");
    try {
      setStatus(await reconnectCloud());
    } catch {
      // 命令层已统一记录并显示错误。
    } finally {
      setReconnectingKey(null);
    }
  }

  async function handleRemovePeer(deviceId: string) {
    setRemovingKey(deviceId);
    try {
      setStatus(await removeSyncPeer(deviceId));
    } catch {
      // 命令层已统一记录并显示错误。
    } finally {
      setRemovingKey(null);
    }
  }

  function handleRemovePeerRequest(peer: SyncPeerStatus) {
    getModalApi().confirm({
      cancelText: t("sync.actions.cancel"),
      centered: true,
      content: t("sync.removeWarning", { device: peer.deviceName }),
      okButtonProps: { danger: true },
      okText: t("sync.actions.removeDevice"),
      onOk: async () => {
        await handleRemovePeer(peer.deviceId);
      },
      title: t("sync.removeTitle", { device: peer.deviceName }),
    });
  }

  function handleLanSwitch(checked: boolean) {
    void run(async () => {
      await updateSettings({ sync: { lanEnabled: checked } });
    });
  }

  function handleCloudSwitch(checked: boolean) {
    if (!checked) setCloudConfigOpen(false);
    void run(async () => {
      await updateSettings({ sync: { cloudEnabled: checked } });
    });
  }

  function handleCloudEndpointIdChange(event: ChangeEvent<HTMLInputElement>) {
    cloudConfigDirtyRef.current = true;
    setCloudEndpointId(event.target.value);
  }

  function handleCloudDirectAddressesChange(
    event: ChangeEvent<HTMLTextAreaElement>,
  ) {
    cloudConfigDirtyRef.current = true;
    setCloudDirectAddresses(event.target.value);
  }

  function handleCloudRelayUrlsChange(event: ChangeEvent<HTMLTextAreaElement>) {
    cloudConfigDirtyRef.current = true;
    setCloudRelayUrls(event.target.value);
  }

  function handleCloudRelayEnabledChange(checked: boolean) {
    cloudConfigDirtyRef.current = true;
    setCloudRelayMode(checked ? "public" : "off");
  }

  function handleCloudRelayModeChange(event: RadioChangeEvent) {
    cloudConfigDirtyRef.current = true;
    setCloudRelayMode(event.target.value as CloudRelayMode);
  }

  function handleCloudRelayTokenChange(event: ChangeEvent<HTMLInputElement>) {
    cloudConfigDirtyRef.current = true;
    cloudRelayTokenDirtyRef.current = true;
    setCloudRelayToken(event.target.value);
  }

  async function handleSaveCloudConfig() {
    await run(async () => {
      await updateSettings({
        sync: {
          cloudRelayMode,
          serverDirectAddresses: splitAddressLines(cloudDirectAddresses),
          serverEndpointId: cloudEndpointId.trim(),
          serverRelayUrls: splitAddressLines(cloudRelayUrls),
        },
      });
      if (cloudRelayTokenDirtyRef.current) {
        await setCloudRelayAuthToken(cloudRelayToken.trim() || null);
        cloudRelayTokenDirtyRef.current = false;
        setCloudRelayToken("");
      }
      cloudConfigDirtyRef.current = false;
    });
  }

  function handleOpenRecords() {
    if (!isAndroid) {
      void showWindow(WINDOW_LABEL.CLOUD_RECORDS);
      return;
    }
    setRecordsOpen(true);
  }

  function handleCloseRecords() {
    setRecordsOpen(false);
  }

  function handleOpenDevices() {
    if (!isAndroid) {
      void showWindow(WINDOW_LABEL.CLOUD_DEVICES);
      return;
    }
    setDevicesOpen(true);
  }

  function handleCloseDevices() {
    setDevicesOpen(false);
  }

  function handleCloudConfigToggle() {
    setCloudConfigOpen((open) => {
      return !open;
    });
  }

  async function scanNearby() {
    setNearbyLoading(true);
    try {
      setNearbySpaces(await discoverNearbySyncSpaces());
    } catch {
      setNearbySpaces([]);
    } finally {
      setNearbyLoading(false);
    }
  }

  async function handleRequestNearbyJoin(
    endpointId: string,
    replaceExisting: boolean,
  ) {
    try {
      const attempt = await requestNearbySyncJoin(endpointId, replaceExisting);
      joinAttemptRequestIdRef.current = attempt.requestId;
      setJoinAttempt(attempt);
    } catch {
      // 命令层已统一记录并显示错误。
    }
  }

  function requestNearbyJoin(device: NearbySyncDevice, currentSpace: boolean) {
    if (!status?.paired || currentSpace) {
      void handleRequestNearbyJoin(device.endpointId, false);
      return;
    }

    getModalApi().confirm({
      cancelText: t("sync.conflict.keepLocal"),
      centered: true,
      content: t("sync.conflict.warning", {
        device: device.deviceName,
      }),
      okText: t("sync.conflict.joinRemote", {
        device: device.deviceName,
      }),
      onCancel: async () => {
        await handleExport();
        clearJoinAttempt();
      },
      onOk: async () => {
        await handleRequestNearbyJoin(device.endpointId, true);
      },
      title: t("sync.conflict.title"),
    });
  }

  function handleRefreshNearby() {
    void scanNearby();
  }

  function handleOpenJoin() {
    setScannerOpen(false);
    setNearbySpaces([]);
    setJoinOpen(true);
    void scanNearby();
  }

  function handleOpenScanner() {
    setScannerOpen(true);
  }

  function handleUsePairingCode() {
    closeScanner();
  }

  function handlePairingCodeCancel() {
    setPairingCodeOpen(false);
    setPairingCode("");
  }

  function handleJoinCancel() {
    closeScanner();
    clearJoinAttempt();
    setJoinOpen(false);
    setNearbySpaces([]);
  }

  function handleJoinCodeChange(event: ChangeEvent<HTMLTextAreaElement>) {
    setJoinCode(event.target.value);
  }

  const busy = loading || reconnectingKey !== null || removingKey !== null;

  return {
    busy,
    cloudConfigDirty: cloudConfigDirtyRef.current,
    cloudConfigOpen,
    cloudDirectAddresses,
    cloudEndpointId,
    cloudRelayMode,
    cloudRelayToken,
    cloudRelayUrls,
    deviceName,
    devicesOpen,
    handleCloseDevices,
    handleCloseRecords,
    handleCloudConfigToggle,
    handleCloudDirectAddressesChange,
    handleCloudEndpointIdChange,
    handleCloudRelayEnabledChange,
    handleCloudRelayModeChange,
    handleCloudRelayTokenChange,
    handleCloudRelayUrlsChange,
    handleCloudSwitch,
    handleCreate,
    handleDeviceNameChange,
    handleEnable,
    handleExport,
    handleJoin,
    handleJoinCancel,
    handleJoinCodeChange,
    handleLanSwitch,
    handleLeave,
    handleOpenDevices,
    handleOpenJoin,
    handleOpenRecords,
    handleOpenScanner,
    handlePairingCodeCancel,
    handleReconnect,
    handleReconnectAll,
    handleReconnectCloud,
    handleRefreshNearby,
    handleRemovePeerRequest,
    handleSaveCloudConfig,
    handleSaveName,
    handleScanDetected,
    handleSyncNow,
    handleUsePairingCode,
    joinAttempt,
    joinCode,
    joinOpen,
    loading,
    nearbyLoading,
    nearbySpaces,
    pairingCode,
    pairingCodeOpen,
    qrScannerRef,
    reconnectingKey,
    recordsOpen,
    removingKey,
    requestNearbyJoin,
    scannerOpen,
    status,
  };
}
