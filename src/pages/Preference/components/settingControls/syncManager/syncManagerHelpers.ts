import type { SyncStatus } from "@/commands";

/** 根据同步通道状态映射对应的语义颜色类名。 */
export function channelStateClassName(state?: SyncStatus["lan"]["state"]) {
  switch (state) {
    case "online":
      return "text-ant-success";
    case "connecting":
      return "text-ant-info";
    case "degraded":
      return "text-ant-warning";
    case "error":
      return "text-ant-error";
    default:
      return "text-ant-tertiary";
  }
}

/** 按换行拆分并过滤空地址行。 */
export function splitAddressLines(value: string) {
  return value
    .split(/\r?\n/u)
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return line.length > 0;
    });
}
