import type { TFunction } from "i18next";
import type {
  SyncInboundCatchupSources,
  SyncPeerStatus,
  TransferTask,
} from "@/commands";
import type { ClipboardItem } from "@/types/clipboard";
import { getFileCollectionMeta } from "../cards/fileCollectionMeta";

export const SYNC_STATUS_REFRESH_DEBOUNCE_MS = 150;
export const PANEL_MAX_WIDTH = 360;

export type TransferFilter = "all" | "active" | "finished";

/** 返回传输任务在 Virtuoso 列表中的稳定键。 */
export function getTransferTaskKey(_index: number, task: TransferTask) {
  return task.id;
}

/** 解析传输任务展示标题。 */
export function getTransferItemTitle(
  task: TransferTask,
  item: ClipboardItem | null | undefined,
  t: TFunction<"clipboard">,
) {
  if (task.fileName) return task.fileName;
  if (!item) return t("transferCenter.item");
  if (item.kind === "files") {
    const entries = item.fileEntries ?? [];
    const { count } = getFileCollectionMeta(item.content, item.fileTypes);
    if (count === 1) return entries[0]?.name ?? t("groups.files");
    if (count > 1) {
      return t("transferCenter.itemCount", { count });
    }
  }
  if (item.kind === "text" && item.summary) return item.summary;

  return t(`groups.${item.kind}`);
}

/** 格式化入站补齐来源设备列表。 */
export function formatInboundCatchupSources(
  sources: SyncInboundCatchupSources | undefined,
  t: TFunction<"clipboard">,
) {
  if (!sources) return null;

  const labels = [...sources.peers];
  if (sources.cloud) {
    labels.push(t("transferCenter.route.cloud"));
  }
  if (labels.length === 0) return null;

  return t("transferCenter.backfill.fromSource", {
    source: labels.join(t("transferCenter.backfill.sourceSeparator")),
  });
}

/** 解析传输任务的路由显示名称。 */
export function getTransferRouteLabel(
  task: TransferTask,
  peers: SyncPeerStatus[],
  t: TFunction<"clipboard">,
) {
  if (task.target === "import") return t("transferCenter.route.local");
  if (task.route === "cloud") return t("transferCenter.route.cloud");

  const deviceId = task.target.startsWith("peer:")
    ? task.target.slice("peer:".length)
    : task.target;
  const deviceName = peers.find((peer) => {
    return peer.deviceId === deviceId;
  })?.deviceName;
  if (!deviceName) return t("transferCenter.route.lan");

  return t("transferCenter.route.lanDevice", { device: deviceName });
}

/** 格式化传输耗时为分秒文本。 */
export function formatDuration(milliseconds: number) {
  const totalSeconds = Math.floor(milliseconds / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return minutes > 0 ? `${minutes}m ${seconds}s` : `${seconds}s`;
}
