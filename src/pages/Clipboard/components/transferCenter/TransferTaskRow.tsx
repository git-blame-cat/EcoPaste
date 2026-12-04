import { Progress } from "antd";
import type { FC, KeyboardEvent, MouseEvent } from "react";
import { useTranslation } from "react-i18next";
import type { SyncPeerStatus, TransferTask } from "@/commands";
import Tooltip from "@/components/Tooltip";
import { formatBytes } from "@/pages/Preference/utils/storageUsage";
import type { ClipboardGroupRecord, ClipboardItem } from "@/types/clipboard";
import { cn } from "@/utils/cn";
import {
  isTransferActive,
  isTransferFailed,
  transferDirectionIconClass,
  transferRouteIconClass,
} from "../../utils/transferTasks";
import {
  formatDuration,
  getTransferItemTitle,
  getTransferRouteLabel,
  type TransferFilter,
} from "./transferCenterHelpers";

interface TransferTaskRowProps {
  activeCount: number;
  filter: TransferFilter;
  finishedCount: number;
  groups: ClipboardGroupRecord[];
  index: number;
  item: ClipboardItem | null | undefined;
  onCancel: (event: MouseEvent<HTMLButtonElement>) => void;
  onLocate: (event: MouseEvent<HTMLDivElement>) => void;
  onLocateKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
  onRetry: (event: MouseEvent<HTMLButtonElement>) => void;
  peers: SyncPeerStatus[];
  task: TransferTask;
}

/** 渲染单条文件/记录传输任务卡片及可选分段标题。 */
const TransferTaskRow: FC<TransferTaskRowProps> = (props) => {
  const {
    activeCount,
    filter,
    finishedCount,
    groups,
    index,
    item,
    onCancel,
    onLocate,
    onLocateKeyDown,
    onRetry,
    peers,
    task,
  } = props;

  const { t, i18n } = useTranslation("clipboard");

  const active = isTransferActive(task);
  const failed = isTransferFailed(task);
  const canceled = task.phase === "canceled";
  const alreadyAvailable = task.phase === "available";
  const showSectionHeader =
    filter === "all" &&
    ((index === 0 && activeCount > 0) ||
      (index === activeCount && finishedCount > 0));
  const sectionLabel =
    index === 0 && activeCount > 0
      ? t("transferCenter.active")
      : t("transferCenter.recent");
  const sectionCount =
    index === 0 && activeCount > 0 ? activeCount : finishedCount;

  const itemTitle = getTransferItemTitle(task, item, t);
  const groupName = item?.groupId
    ? groups.find((group) => {
        return group.id === item.groupId && !group.isHidden;
      })?.name
    : null;
  const location = item ? (groupName ?? t(`groups.${item.kind}`)) : null;
  const phase =
    task.target === "import"
      ? t(`transferCenter.import.${task.phase}`)
      : t(`transferCenter.${task.direction}.${task.phase}`);
  const route = getTransferRouteLabel(task, peers, t);
  const startedAt = new Date(task.startedAtMs);
  const percent = task.totalBytes
    ? Math.min(100, Math.round((task.transferredBytes / task.totalBytes) * 100))
    : 0;

  return (
    <div className="pb-2">
      {showSectionHeader && (
        <div
          className={cn("mb-1.5 flex items-center justify-between px-1", {
            "mt-1": index > 0,
          })}
        >
          <span className="font-medium text-ant-secondary text-xs">
            {sectionLabel}
          </span>
          <span className="rounded-full bg-ant-fill-tertiary px-1.5 py-0.5 text-ant-secondary text-xs tabular-nums">
            {sectionCount}
          </span>
        </div>
      )}
      {/* biome-ignore lint/a11y/useSemanticElements: 卡片内含取消和重试动作，外层使用 role="button" 避开嵌套 button。 */}
      <div
        className="group cursor-pointer rounded-2.5 border border-ant-border bg-ant-container p-2.5 transition-colors hover:border-ant-primary/40 hover:bg-ant-fill-tertiary"
        data-item-id={task.itemId}
        onClick={onLocate}
        onKeyDown={onLocateKeyDown}
        role="button"
        tabIndex={0}
      >
        <div className="flex items-start gap-2">
          <div
            className={cn(
              "relative flex size-8 shrink-0 items-center justify-center rounded-2",
              {
                "bg-ant-error-bg text-ant-error": failed,
                "bg-ant-fill-secondary text-ant-secondary": canceled,
                "bg-ant-info-bg text-ant-info": active,
                "bg-ant-success-bg text-ant-success":
                  !active && !failed && !canceled,
              },
            )}
          >
            <i className={cn("size-4", transferDirectionIconClass(task))} />
            <i
              className={cn(
                "absolute -right-0.5 -bottom-0.5 size-3 rounded-full bg-ant-container p-0.5",
                transferRouteIconClass(task),
              )}
            />
          </div>

          <div className="min-w-0 flex-1">
            <div className="flex items-center justify-between gap-2">
              <span className="min-w-0 flex-1 truncate font-medium text-ant-text text-sm">
                {itemTitle}
              </span>
              <div className="flex shrink-0 items-center gap-1.5">
                <Tooltip title={t("transferCenter.locateHint")}>
                  <i className="i-lucide:locate-fixed size-3.5 text-ant-tertiary opacity-0 transition-opacity group-hover:opacity-100" />
                </Tooltip>
                {active && task.cancellable ? (
                  <button
                    className="cursor-pointer rounded-1.5 border-0 bg-ant-fill-secondary px-1.5 py-0.5 text-ant-text text-xs transition-colors hover:bg-ant-fill"
                    data-task-id={task.id}
                    onClick={onCancel}
                    type="button"
                  >
                    {t("remoteFile.cancel")}
                  </button>
                ) : (failed || canceled) &&
                  task.target !== "import" &&
                  task.direction !== "serve" &&
                  (task.direction !== "download" || item?.kind === "files") ? (
                  <button
                    className="cursor-pointer rounded-1.5 border-0 bg-ant-primary-bg px-1.5 py-0.5 text-ant-primary text-xs transition-colors hover:opacity-85"
                    data-task-id={task.id}
                    onClick={onRetry}
                    type="button"
                  >
                    {t("transferCenter.retry")}
                  </button>
                ) : null}
              </div>
            </div>

            <div className="mt-0.5 flex items-center justify-between gap-2 text-ant-secondary text-xs">
              <span className="min-w-0 truncate">
                {location ? `${location} · ` : ""}
                {route}
              </span>
              <span
                className={cn("shrink-0", {
                  "text-ant-error": failed,
                  "text-ant-info": active,
                  "text-ant-success": !active && !failed && !canceled,
                })}
              >
                {phase}
              </span>
            </div>

            {active && (
              <>
                <Progress
                  className="mt-1"
                  percent={percent}
                  showInfo={false}
                  size="small"
                />
                <div className="flex items-center justify-between gap-2 text-ant-secondary text-xs tabular-nums">
                  <span>
                    {formatBytes(task.transferredBytes)}
                    {task.totalBytes > 0 &&
                      ` / ${formatBytes(task.totalBytes)}`}
                  </span>
                  <span className="truncate">
                    {formatBytes(task.speedBytesPerSecond)}/s ·{" "}
                    {formatDuration(task.elapsedMs)}
                    {task.etaSeconds !== null
                      ? ` · ${t("remoteFile.eta", {
                          seconds: task.etaSeconds,
                        })}`
                      : ""}
                  </span>
                </div>
              </>
            )}

            {task.error && (
              <div
                className="mt-1 truncate rounded-1 bg-ant-error-bg px-1.5 py-0.5 text-ant-error text-xs"
                title={task.error}
              >
                {task.error}
              </div>
            )}

            {!active && (
              <div className="mt-1 flex items-center justify-between gap-2 text-ant-secondary text-xs tabular-nums">
                <span>
                  {alreadyAvailable || !failed
                    ? formatBytes(task.totalBytes)
                    : `${formatBytes(task.transferredBytes)} / ${formatBytes(task.totalBytes)}`}
                </span>
                <span
                  className="shrink-0"
                  title={t("transferCenter.startedAt", {
                    time: startedAt.toLocaleString(i18n.resolvedLanguage),
                  })}
                >
                  {startedAt.toLocaleString(i18n.resolvedLanguage, {
                    day: "2-digit",
                    hour: "2-digit",
                    hour12: false,
                    minute: "2-digit",
                    month: "2-digit",
                    second: "2-digit",
                  })}
                </span>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};

export default TransferTaskRow;
