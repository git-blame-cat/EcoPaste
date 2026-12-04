import { Button } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import { Virtuoso } from "react-virtuoso";
import type { TransferTask } from "@/commands";
import MobileSheet from "@/components/MobileSheet";
import Popover from "@/components/Popover";
import Tooltip from "@/components/Tooltip";
import { cn } from "@/utils/cn";
import { isAndroid } from "@/utils/is";
import HeaderActionPopoverPanel from "./HeaderActionPopoverPanel";
import TransferCatchupCard from "./transferCenter/TransferCatchupCard";
import TransferFilterTabs, {
  type TransferFilterTabItem,
} from "./transferCenter/TransferFilterTabs";
import TransferTaskRow from "./transferCenter/TransferTaskRow";
import {
  getTransferTaskKey,
  PANEL_MAX_WIDTH,
} from "./transferCenter/transferCenterHelpers";
import { useTransferCenterData } from "./transferCenter/useTransferCenterData";

interface TransferCenterProps {
  compact?: boolean;
}

const TransferCenter: FC<TransferCenterProps> = (props) => {
  const { compact = false } = props;
  const { t } = useTranslation("clipboard");
  const {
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
  } = useTransferCenterData();

  function renderTransferTask(index: number, task: TransferTask) {
    return (
      <TransferTaskRow
        activeCount={activeCount}
        filter={filter}
        finishedCount={finishedCount}
        groups={groups}
        index={index}
        item={itemsById.get(task.itemId)}
        onCancel={handleCancel}
        onLocate={handleLocate}
        onLocateKeyDown={handleLocateKeyDown}
        onRetry={handleRetry}
        peers={peers}
        task={task}
      />
    );
  }

  const hasCatchupActivity =
    backfill !== null || inboundCatchup !== null || servingCatchups.length > 0;
  const hasIndicatorActivity = activeCount > 0 || hasCatchupActivity;

  const filterTabs: TransferFilterTabItem[] = [
    {
      count: sorted.length,
      key: "all",
      label: t("transferCenter.filter.all"),
    },
    {
      count: activeCount,
      key: "active",
      label: t("transferCenter.filter.active"),
    },
    {
      count: finishedCount,
      key: "finished",
      label: t("transferCenter.filter.finished"),
    },
  ];

  const emptyMessage =
    filter === "active"
      ? t("transferCenter.emptyActive")
      : filter === "finished"
        ? t("transferCenter.emptyFinished")
        : t("transferCenter.empty");

  const catchupSection = (
    <TransferCatchupCard
      backfill={backfill}
      inboundCatchup={inboundCatchup}
      servingCatchups={servingCatchups}
    />
  );

  const clearButton = (
    <Button
      aria-label={t("transferCenter.clearFinished")}
      disabled={finishedCount === 0}
      icon={<i className="i-lucide:trash-2 size-4" />}
      loading={clearing}
      onClick={handleClearFinished}
      shape="circle"
      size="small"
      type="text"
    />
  );

  const content = (
    <HeaderActionPopoverPanel className="gap-2" maxWidth={PANEL_MAX_WIDTH}>
      <div className="flex shrink-0 items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <span className="font-medium text-ant-text text-sm">
            {t("transferCenter.title")}
          </span>
          {activeCount > 0 && (
            <span className="rounded-full bg-ant-info-bg px-1.5 py-0.5 text-ant-info text-xs tabular-nums">
              {activeCount}
            </span>
          )}
          {failedCount > 0 && (
            <span className="rounded-full bg-ant-error-bg px-1.5 py-0.5 text-ant-error text-xs tabular-nums">
              {failedCount}
            </span>
          )}
        </div>

        <Tooltip title={t("transferCenter.clearFinished")}>
          {clearButton}
        </Tooltip>
      </div>

      {catchupSection}

      {sorted.length > 0 && (
        <TransferFilterTabs
          filter={filter}
          onSelectFilter={handleSelectFilter}
          tabs={filterTabs}
        />
      )}

      {filteredTasks.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-1.5 text-center text-ant-secondary text-sm">
          <i className="i-lucide:inbox size-6 text-ant-tertiary" />
          <span>{emptyMessage}</span>
        </div>
      ) : (
        <Virtuoso
          className="min-h-0 flex-1"
          computeItemKey={getTransferTaskKey}
          data={filteredTasks}
          itemContent={renderTransferTask}
        />
      )}
    </HeaderActionPopoverPanel>
  );

  function handleOpenMobileSheet() {
    handleOpenChange(true);
  }

  function handleCloseMobileSheet() {
    handleOpenChange(false);
  }

  const triggerButton = (
    <button
      aria-label={t("transferCenter.title")}
      className={cn(
        "group relative flex cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 transition-colors hover:bg-ant-fill-tertiary",
        compact ? "size-8" : "size-7",
      )}
      onClick={isAndroid ? handleOpenMobileSheet : void 0}
      type="button"
    >
      <i
        className={cn(
          "i-lucide:arrow-up-down size-3.75 transition-colors",
          hasIndicatorActivity
            ? "text-ant-info"
            : "text-ant-tertiary group-hover:text-ant-text",
        )}
      />
      {(activeCount > 0 || hasCatchupActivity) && (
        <span className="absolute top-1 right-1 size-1.5 rounded-full bg-ant-info" />
      )}
    </button>
  );

  if (isAndroid) {
    return (
      <>
        {triggerButton}

        <MobileSheet
          extra={clearButton}
          height="78dvh"
          icon={
            <span
              className={cn(
                "flex size-8 items-center justify-center rounded-2.5",
                hasIndicatorActivity
                  ? "bg-ant-info-bg text-ant-info"
                  : "bg-ant-fill-quaternary text-ant-secondary",
              )}
            >
              <i className="i-lucide:arrow-up-down size-4" />
            </span>
          }
          onClose={handleCloseMobileSheet}
          open={open}
          scrollable={false}
          subtitle={
            activeCount > 0 || failedCount > 0 ? (
              <span className="inline-flex items-center gap-1.5">
                {activeCount > 0 ? (
                  <span className="text-ant-info tabular-nums">
                    {t("transferCenter.filter.active")} {activeCount}
                  </span>
                ) : null}
                {failedCount > 0 ? (
                  <span className="text-ant-error tabular-nums">
                    {t("transferCenter.status.failed")} {failedCount}
                  </span>
                ) : null}
              </span>
            ) : (
              void 0
            )
          }
          title={t("transferCenter.title")}
        >
          <div className="flex min-h-0 flex-1 flex-col">
            {hasCatchupActivity || sorted.length > 0 ? (
              <div className="shrink-0 space-y-2.5 px-4 pt-3 pb-2">
                {catchupSection}

                {sorted.length > 0 ? (
                  <TransferFilterTabs
                    filter={filter}
                    mobile
                    onSelectFilter={handleSelectFilter}
                    tabs={filterTabs}
                  />
                ) : null}
              </div>
            ) : null}

            <div className="mobile-safe-area-bottom min-h-0 flex-1 px-4 pt-1 pb-3">
              {filteredTasks.length === 0 ? (
                <div className="flex h-full flex-col items-center justify-center gap-2 text-center text-ant-secondary text-sm">
                  <span className="flex size-12 items-center justify-center rounded-full bg-ant-fill-quaternary text-ant-tertiary">
                    <i className="i-lucide:inbox size-6" />
                  </span>
                  <span>{emptyMessage}</span>
                </div>
              ) : (
                <Virtuoso
                  className="h-full"
                  computeItemKey={getTransferTaskKey}
                  data={filteredTasks}
                  itemContent={renderTransferTask}
                />
              )}
            </div>
          </div>
        </MobileSheet>
      </>
    );
  }

  return (
    <Popover
      content={content}
      onOpenChange={handleOpenChange}
      open={open}
      placement="bottomRight"
      trigger="click"
    >
      {triggerButton}
    </Popover>
  );
};

export default TransferCenter;
