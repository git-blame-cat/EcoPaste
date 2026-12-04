import { Progress } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import type {
  SyncBackfillProgress,
  SyncInboundCatchupProgress,
  SyncPeerCatchupStatus,
} from "@/commands";
import { formatInboundCatchupSources } from "./transferCenterHelpers";

interface TransferCatchupCardProps {
  backfill: SyncBackfillProgress | null;
  inboundCatchup: SyncInboundCatchupProgress | null;
  servingCatchups: SyncPeerCatchupStatus[];
}

/** 渲染历史补齐与入站/出站同步追赶进度卡片。 */
const TransferCatchupCard: FC<TransferCatchupCardProps> = (props) => {
  const { backfill, inboundCatchup, servingCatchups } = props;
  const { t } = useTranslation("clipboard");

  const hasCatchup =
    backfill !== null || inboundCatchup !== null || servingCatchups.length > 0;
  if (!hasCatchup) return null;

  const outboundPercent =
    backfill && backfill.total > 0
      ? Math.min(100, Math.round((backfill.completed / backfill.total) * 100))
      : 0;
  const inboundMetadataPercent =
    inboundCatchup && inboundCatchup.metadataTotal > 0
      ? Math.min(
          100,
          Math.round(
            (inboundCatchup.metadataCompleted / inboundCatchup.metadataTotal) *
              100,
          ),
        )
      : 0;
  const inboundAttachmentPercent =
    inboundCatchup && inboundCatchup.attachmentTotal > 0
      ? Math.min(
          100,
          Math.round(
            (inboundCatchup.attachmentCompleted /
              inboundCatchup.attachmentTotal) *
              100,
          ),
        )
      : 0;
  const metadataSourceText = inboundCatchup
    ? formatInboundCatchupSources(inboundCatchup.metadataSources, t)
    : null;
  const attachmentSourceText = inboundCatchup
    ? formatInboundCatchupSources(inboundCatchup.attachmentSources, t)
    : null;

  return (
    <div className="flex shrink-0 flex-col gap-2 rounded-2.5 border border-ant-border bg-ant-container p-2.5">
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <i className="i-lucide:history size-3.5 shrink-0 text-ant-info" />
          <span className="truncate font-medium text-xs">
            {t("transferCenter.backfill.title")}
          </span>
        </div>
        <span className="truncate text-ant-secondary text-xs">
          {t("transferCenter.backfill.description")}
        </span>
      </div>

      {backfill && (
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span className="flex items-center gap-1 text-ant-text">
              <i className="i-lucide:arrow-up-right size-3 text-ant-info" />
              {t("transferCenter.backfill.outbound")}
            </span>
            <span className="text-ant-secondary tabular-nums">
              {backfill.completed} / {backfill.total}
            </span>
          </div>
          <Progress percent={outboundPercent} showInfo={false} size="small" />
        </div>
      )}

      {inboundCatchup && inboundCatchup.metadataTotal > 0 && (
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span className="flex min-w-0 items-center gap-1 text-ant-text">
              <i className="i-lucide:arrow-down-left size-3 shrink-0 text-ant-info" />
              <span className="shrink-0">
                {t("transferCenter.backfill.inbound")}
              </span>
              {metadataSourceText && (
                <span className="truncate text-ant-secondary">
                  · {metadataSourceText}
                </span>
              )}
            </span>
            <span className="shrink-0 text-ant-secondary tabular-nums">
              {t("transferCenter.backfill.inboundMetadata", {
                percent: inboundMetadataPercent,
              })}
            </span>
          </div>
          <Progress
            percent={inboundMetadataPercent}
            showInfo={false}
            size="small"
          />
        </div>
      )}

      {inboundCatchup && inboundCatchup.attachmentTotal > 0 && (
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span className="flex min-w-0 items-center gap-1 text-ant-text">
              <i className="i-lucide:download size-3 shrink-0 text-ant-info" />
              <span className="shrink-0">
                {t("transferCenter.backfill.attachments")}
              </span>
              {attachmentSourceText && (
                <span className="truncate text-ant-secondary">
                  · {attachmentSourceText}
                </span>
              )}
            </span>
            <span className="shrink-0 text-ant-secondary tabular-nums">
              {t("transferCenter.backfill.inboundAttachments", {
                completed: inboundCatchup.attachmentCompleted,
                total:
                  inboundCatchup.metadataTotal > 0
                    ? `${inboundCatchup.attachmentTotal}+`
                    : `${inboundCatchup.attachmentTotal}`,
              })}
            </span>
          </div>
          <Progress
            percent={inboundAttachmentPercent}
            showInfo={false}
            size="small"
          />
        </div>
      )}

      {servingCatchups.map((serving) => {
        const totalItems = serving.servedItems + serving.remainingItems;
        const servingPercent =
          totalItems > 0
            ? Math.min(
                100,
                Math.round((serving.servedItems / totalItems) * 100),
              )
            : 100;
        const baseSummary =
          serving.remainingItems > 0
            ? t("transferCenter.backfill.servingProgress", {
                served: serving.servedItems,
                total: totalItems,
              })
            : t("transferCenter.backfill.servingDone", {
                served: serving.servedItems,
              });
        const summaryParts = [baseSummary];
        if (serving.servedAttachments > 0) {
          summaryParts.push(
            t("transferCenter.backfill.servingMedia", {
              count: serving.servedAttachments,
            }),
          );
        }
        if (serving.activeTransfers > 0) {
          summaryParts.push(
            t("transferCenter.backfill.servingActive", {
              transfers: serving.activeTransfers,
            }),
          );
        }

        return (
          <div className="flex flex-col gap-1" key={serving.deviceId}>
            <div className="flex items-center justify-between gap-2 text-xs">
              <span className="flex min-w-0 items-center gap-1 text-ant-text">
                <i className="i-lucide:arrow-left-right size-3 shrink-0 text-ant-info" />
                <span className="truncate">
                  {t("transferCenter.backfill.serving", {
                    device: serving.deviceName,
                  })}
                </span>
              </span>
              <span className="shrink-0 text-ant-secondary tabular-nums">
                {summaryParts.join(" · ")}
              </span>
            </div>
            <Progress percent={servingPercent} showInfo={false} size="small" />
          </div>
        );
      })}
    </div>
  );
};

export default TransferCatchupCard;
