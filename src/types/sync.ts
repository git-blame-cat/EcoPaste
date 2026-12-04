export interface SyncBackfillProgress {
  completed: number;
  total: number;
}

export interface SyncInboundCatchupSources {
  cloud: boolean;
  peers: string[];
}

export interface SyncInboundCatchupProgress {
  metadataCompleted: number;
  metadataTotal: number;
  metadataSources: SyncInboundCatchupSources;
  attachmentCompleted: number;
  attachmentTotal: number;
  attachmentSources: SyncInboundCatchupSources;
}

export interface SyncPeerCatchupStatus {
  deviceId: string;
  deviceName: string;
  servedItems: number;
  remainingItems: number;
  servedAttachments: number;
  activeTransfers: number;
}

export interface SyncStatus {
  enabled: boolean;
  lanEnabled: boolean;
  cloudEnabled: boolean;
  cloudRelayMode: "off" | "public" | "custom";
  cloudRelayAuthConfigured: boolean;
  paired: boolean;
  deviceId: string;
  deviceName: string;
  groupId: string | null;
  endpointId: string;
  cloudEndpointId: string;
  cloudDirectAddresses: string[];
  cloudRelayUrls: string[];
  pendingEvents: number;
  pendingManualItems: number;
  peerCount: number;
  lastSuccessAt: string | null;
  lan: SyncChannelStatus;
  cloud: SyncChannelStatus;
  cloudWatch: SyncChannelStatus;
  cloudConnectedAddress: string | null;
  cloudTransport: string | null;
  cloudServerVersion: string | null;
  backfill: SyncBackfillProgress | null;
  inboundCatchup: SyncInboundCatchupProgress | null;
  servingCatchups: SyncPeerCatchupStatus[];
  peers: SyncPeerStatus[];
}

export type TransferDirection = "upload" | "download" | "serve";
export type TransferRoute = "lan" | "cloud";
export type TransferPhase =
  | "queued"
  | "preparing"
  | "connecting"
  | "transferring"
  | "confirming"
  | "available"
  | "completed"
  | "failed"
  | "canceled";

export interface TransferTask {
  id: string;
  revision: number;
  startedAtMs: number;
  operationId: string;
  itemId: string;
  direction: TransferDirection;
  route: TransferRoute;
  target: string;
  fileName: string | null;
  phase: TransferPhase;
  transferredBytes: number;
  totalBytes: number;
  speedBytesPerSecond: number;
  elapsedMs: number;
  etaSeconds: number | null;
  error: string | null;
  cancellable: boolean;
}

export interface CloudRecord {
  cursor: number;
  eventId: string;
  deviceName: string;
  kind: string;
  preview: string;
  imagePath: string | null;
  fileCount: number;
  totalSize: number;
  createdAt: string;
  isSensitive: boolean;
}

export interface CloudRecordPage {
  records: CloudRecord[];
  nextBeforeCursor: number | null;
  total: number;
}

export interface CloudDeviceStatus {
  deviceId: string;
  deviceName: string;
  platform: string;
  appVersion: string;
  online: boolean;
  current: boolean;
  lastSeenAt: string;
}

export interface CloudHubStatus {
  usedBytes: number;
  maxBytes: number;
  eventCount: number;
  blobCount: number;
  oldestEventAt: string | null;
  retentionDays: number;
  maxEvents: number;
}

export interface CloudDeviceDirectory {
  devices: CloudDeviceStatus[];
  hubStatus: CloudHubStatus | null;
}

export type SyncChannelState =
  | "disabled"
  | "idle"
  | "connecting"
  | "online"
  | "degraded"
  | "error";

export interface SyncChannelStatus {
  state: SyncChannelState;
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  lastError: string | null;
  nextRetryAt: string | null;
}

export interface SyncPeerStatus {
  deviceId: string;
  deviceName: string;
  platform: string;
  endpointId: string;
  directAddresses: string[];
  relayUrls: string[];
  state: SyncChannelState;
  connectedAddress: string | null;
  transport: string | null;
  lastSeenAt: string | null;
  lastAttemptAt: string | null;
  lastSuccessAt: string | null;
  lastError: string | null;
}

export type SyncContentAvailability =
  | "none"
  | "metadataOnly"
  | "partial"
  | "complete";

export type SyncLocalContentState =
  | "managed"
  | "external"
  | "externalMissing"
  | "missing";

export type SyncItemActivity = "idle" | "queued" | "error";

export type SyncItemAction = "none" | "upload" | "download" | "retry";
export type SyncItemOrigin = "local" | "remote";

export interface SyncItemChannelStatus {
  availability: SyncContentAvailability;
  activity: SyncItemActivity;
  action: SyncItemAction;
  deliveredTargets: number;
  contentTargets: number;
  totalTargets: number;
  lastError: string | null;
}

export interface SyncItemStatus {
  itemId: string;
  origin: SyncItemOrigin;
  localState: SyncLocalContentState;
  lan: SyncItemChannelStatus;
  cloud: SyncItemChannelStatus;
}

export type SyncTarget = "lan" | "cloud";

export interface SyncPairingPreview {
  inviterDeviceName: string;
  sameGroup: boolean;
}

export interface NearbySyncDevice {
  deviceName: string;
  platform: string;
  endpointId: string;
  directAddresses: string[];
  relayUrls: string[];
  lastSeenAt: string;
}

export interface NearbySyncSpace {
  spaceId: string;
  sameGroup: boolean;
  devices: NearbySyncDevice[];
}

export type NearbyJoinState =
  | "pending"
  | "approved"
  | "rejected"
  | "expired"
  | "error";

export interface NearbyJoinAttempt {
  requestId: string;
  targetDeviceName: string;
  comparisonCode: string;
  state: NearbyJoinState;
  expiresAt: string;
  lastError: string | null;
}

export interface IncomingJoinRequest {
  requestId: string;
  deviceId: string;
  deviceName: string;
  platform: string;
  endpointId: string;
  comparisonCode: string;
  previouslyRemoved: boolean;
  expiresAt: string;
}
