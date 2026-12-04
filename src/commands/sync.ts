import { TAURI_COMMAND } from "@/constants/commands";
import type {
  CloudDeviceDirectory,
  CloudRecordPage,
  IncomingJoinRequest,
  NearbyJoinAttempt,
  NearbySyncSpace,
  SyncItemStatus,
  SyncPairingPreview,
  SyncStatus,
  SyncTarget,
  TransferRoute,
  TransferTask,
} from "@/types/sync";
import { createCoalescedRequest } from "@/utils/coalescedRequest";
import { call } from "./invoke";

export const getSyncStatus = createCoalescedRequest(async () => {
  return call<SyncStatus>(
    TAURI_COMMAND.GET_SYNC_STATUS,
    "commands:labels.loadSyncStatus",
  );
});

export const setCloudRelayAuthToken = async (token: string | null) => {
  return call<SyncStatus>(
    TAURI_COMMAND.SET_CLOUD_RELAY_AUTH_TOKEN,
    "commands:labels.setCloudRelayAuthToken",
    { token },
  );
};

export const listCloudRecords = async (beforeCursor?: number, limit = 30) => {
  return call<CloudRecordPage>(
    TAURI_COMMAND.LIST_CLOUD_RECORDS,
    "commands:labels.loadCloudRecords",
    { beforeCursor, limit },
  );
};

export const listCloudDevices = async (options?: { silent?: boolean }) => {
  return call<CloudDeviceDirectory>(
    TAURI_COMMAND.LIST_CLOUD_DEVICES,
    "commands:labels.loadCloudDevices",
    void 0,
    options?.silent,
  );
};

export const createSyncGroup = async () => {
  return call<string>(
    TAURI_COMMAND.CREATE_SYNC_GROUP,
    "commands:labels.createSyncGroup",
  );
};

export const exportSyncPairingCode = async () => {
  return call<string>(
    TAURI_COMMAND.EXPORT_SYNC_PAIRING_CODE,
    "commands:labels.exportSyncPairingCode",
  );
};

export const inspectSyncPairingCode = async (pairingCode: string) => {
  return call<SyncPairingPreview>(
    TAURI_COMMAND.INSPECT_SYNC_PAIRING_CODE,
    "commands:labels.inspectSyncPairingCode",
    { pairingCode },
  );
};

export const joinSyncGroup = async (
  pairingCode: string,
  replaceExisting = false,
) => {
  return call<SyncStatus>(
    TAURI_COMMAND.JOIN_SYNC_GROUP,
    "commands:labels.joinSyncGroup",
    { pairingCode, replaceExisting },
  );
};

export const leaveSyncGroup = async () => {
  return call<SyncStatus>(
    TAURI_COMMAND.LEAVE_SYNC_GROUP,
    "commands:labels.leaveSyncGroup",
  );
};

export const setSyncDeviceName = async (name: string) => {
  return call<SyncStatus>(
    TAURI_COMMAND.SET_SYNC_DEVICE_NAME,
    "commands:labels.setSyncDeviceName",
    { name },
  );
};

export const syncNow = async () => {
  return call<SyncStatus>(TAURI_COMMAND.SYNC_NOW, "commands:labels.syncNow");
};

export const reconnectSyncPeer = async (deviceId?: string) => {
  return call<SyncStatus>(
    TAURI_COMMAND.RECONNECT_SYNC_PEER,
    "commands:labels.reconnectSyncPeer",
    { deviceId },
  );
};

export const reconnectCloud = async () => {
  return call<SyncStatus>(
    TAURI_COMMAND.RECONNECT_CLOUD,
    "commands:labels.reconnectCloud",
  );
};

export const removeSyncPeer = async (deviceId: string) => {
  return call<SyncStatus>(
    TAURI_COMMAND.REMOVE_SYNC_PEER,
    "commands:labels.removeSyncPeer",
    { deviceId },
  );
};

export const discoverNearbySyncSpaces = async () => {
  return call<NearbySyncSpace[]>(
    TAURI_COMMAND.DISCOVER_NEARBY_SYNC_SPACES,
    "commands:labels.discoverNearbySyncSpaces",
  );
};

export const requestNearbySyncJoin = async (
  endpointId: string,
  replaceExisting = false,
) => {
  return call<NearbyJoinAttempt>(
    TAURI_COMMAND.REQUEST_NEARBY_SYNC_JOIN,
    "commands:labels.requestNearbySyncJoin",
    { endpointId, replaceExisting },
  );
};

export const getNearbySyncJoinAttempt = async (requestId: string) => {
  return call<NearbyJoinAttempt | null>(
    TAURI_COMMAND.GET_NEARBY_SYNC_JOIN_ATTEMPT,
    "commands:labels.loadNearbySyncJoinAttempt",
    { requestId },
  );
};

export const listIncomingSyncJoinRequests = async () => {
  return call<IncomingJoinRequest[]>(
    TAURI_COMMAND.LIST_INCOMING_SYNC_JOIN_REQUESTS,
    "commands:labels.loadIncomingSyncJoinRequests",
  );
};

export const respondIncomingSyncJoinRequest = async (
  requestId: string,
  approved: boolean,
) => {
  return call<void>(
    TAURI_COMMAND.RESPOND_INCOMING_SYNC_JOIN_REQUEST,
    "commands:labels.respondIncomingSyncJoinRequest",
    { approved, requestId },
  );
};

export const getSyncItemStatuses = async (itemIds: string[]) => {
  return call<SyncItemStatus[]>(
    TAURI_COMMAND.GET_SYNC_ITEM_STATUSES,
    "commands:labels.loadSyncItemStatuses",
    { itemIds },
  );
};

export const listSyncTransfers = async () => {
  return call<TransferTask[]>(
    TAURI_COMMAND.LIST_SYNC_TRANSFERS,
    "commands:labels.listSyncTransfers",
  );
};

export const clearFinishedSyncTransfers = async () => {
  return call<void>(
    TAURI_COMMAND.CLEAR_FINISHED_SYNC_TRANSFERS,
    "commands:labels.clearFinishedSyncTransfers",
  );
};

export const cancelSyncTransfer = async (taskId: string) => {
  return call<boolean>(
    TAURI_COMMAND.CANCEL_SYNC_TRANSFER,
    "commands:labels.cancelSyncTransfer",
    { taskId },
  );
};

export const downloadRemoteFiles = async (
  itemId: string,
  route?: TransferRoute,
) => {
  return call<TransferTask | null>(
    TAURI_COMMAND.DOWNLOAD_REMOTE_FILES,
    "commands:labels.downloadRemoteFiles",
    { itemId, route: route ?? null },
  );
};

export const syncItemNow = async (itemId: string, target: SyncTarget) => {
  return call<SyncItemStatus>(
    TAURI_COMMAND.SYNC_ITEM_NOW,
    "commands:labels.syncItemNow",
    { itemId, target },
  );
};

export const uploadSyncItem = async (itemId: string) => {
  return call<SyncStatus>(
    TAURI_COMMAND.UPLOAD_SYNC_ITEM,
    "commands:labels.uploadSyncItem",
    { itemId },
  );
};
