import type { FC } from "react";
import { useTranslation } from "react-i18next";
import Popover from "@/components/Popover";
import { isAndroid } from "@/utils/is";
import HeaderActionPopoverPanel from "./HeaderActionPopoverPanel";
import SyncCloudDetails from "./SyncCloudDetails";
import SyncLanDetails from "./SyncLanDetails";
import SyncMobileSheets from "./syncStatus/SyncMobileSheets";
import SyncStatusButton from "./syncStatus/SyncStatusButton";
import { useSyncStatusController } from "./syncStatus/useSyncStatusController";

const PANEL_MAX_WIDTH = 360;

interface SyncStatusIconsProps {
  compact?: boolean;
}

const SyncStatusIcons: FC<SyncStatusIconsProps> = (props) => {
  const { compact = false } = props;
  const { t } = useTranslation("clipboard");
  const controller = useSyncStatusController();
  const { activeDirectory, detailsTarget, reconnectingKey, status } =
    controller;

  const lanState = status?.lan.state ?? "disabled";
  const cloudState = status?.cloud.state ?? "disabled";
  const buttonClassName = compact ? "size-8" : "size-7";
  const lanLabel = t(`syncStatus.lan.${lanState}`);
  const cloudLabel = t(`syncStatus.cloud.${cloudState}`);

  const lanDetails = (
    <SyncLanDetails
      onOpenDetails={controller.handleOpenLanDetailsWindow}
      onOpenSettings={controller.handleOpenSettings}
      onReconnect={controller.handleReconnect}
      reconnectingKey={reconnectingKey}
      showHeader={!isAndroid}
      status={status}
    />
  );

  const cloudDetails = (
    <SyncCloudDetails
      directory={activeDirectory?.directory ?? null}
      directoryError={activeDirectory?.error ?? false}
      directoryLoading={activeDirectory?.loading ?? false}
      onOpenDetails={controller.handleOpenCloudDetailsWindow}
      onOpenDevices={controller.handleOpenDevices}
      onOpenRecords={controller.handleOpenRecords}
      onOpenSettings={controller.handleOpenSettings}
      onReconnect={controller.handleReconnectCloud}
      onRefreshDirectory={controller.handleRefreshCloudDirectory}
      reconnecting={reconnectingKey === "cloud"}
      showHeader={!isAndroid}
      status={status}
    />
  );

  return (
    <>
      <div className="flex shrink-0 items-center gap-1">
        {isAndroid ? (
          <>
            <SyncStatusButton
              buttonClassName={buttonClassName}
              icon={
                lanState === "disabled" ? "i-lucide:wifi-off" : "i-lucide:wifi"
              }
              iconClassName="size-4 -translate-y-[0.5px]"
              label={lanLabel}
              onClick={controller.handleOpenLanDetails}
              state={lanState}
            />
            <SyncStatusButton
              buttonClassName={buttonClassName}
              icon={
                cloudState === "disabled"
                  ? "i-lucide:cloud-off"
                  : "i-lucide:cloud"
              }
              iconClassName="size-4"
              label={cloudLabel}
              onClick={controller.handleOpenCloudDetails}
              state={cloudState}
            />
          </>
        ) : (
          <>
            <Popover
              content={
                <HeaderActionPopoverPanel maxWidth={PANEL_MAX_WIDTH}>
                  {lanDetails}
                </HeaderActionPopoverPanel>
              }
              onOpenChange={controller.handleLanDetailsOpenChange}
              open={detailsTarget === "lan"}
              placement="bottomRight"
              tooltip={{ mouseEnterDelay: 0.3, title: lanLabel }}
              trigger="click"
            >
              <SyncStatusButton
                buttonClassName={buttonClassName}
                icon={
                  lanState === "disabled"
                    ? "i-lucide:wifi-off"
                    : "i-lucide:wifi"
                }
                iconClassName="size-4 -translate-y-[0.5px]"
                label={lanLabel}
                state={lanState}
              />
            </Popover>

            <Popover
              content={
                <HeaderActionPopoverPanel maxWidth={PANEL_MAX_WIDTH}>
                  {cloudDetails}
                </HeaderActionPopoverPanel>
              }
              onOpenChange={controller.handleCloudDetailsOpenChange}
              open={detailsTarget === "cloud"}
              placement="bottomRight"
              tooltip={{ mouseEnterDelay: 0.3, title: cloudLabel }}
              trigger="click"
            >
              <SyncStatusButton
                buttonClassName={buttonClassName}
                icon={
                  cloudState === "disabled"
                    ? "i-lucide:cloud-off"
                    : "i-lucide:cloud"
                }
                iconClassName="size-4"
                label={cloudLabel}
                state={cloudState}
              />
            </Popover>
          </>
        )}
      </div>

      {isAndroid ? (
        <SyncMobileSheets
          androidSecondary={controller.androidSecondary}
          cloudDetails={cloudDetails}
          cloudSpaceKey={controller.cloudSpaceKey}
          cloudState={cloudState}
          detailsTarget={detailsTarget}
          devicesOpen={controller.devicesOpen}
          lanDetails={lanDetails}
          lanState={lanState}
          onCloseAndroidSecondary={controller.handleCloseAndroidSecondary}
          onCloseDetails={controller.handleCloseDetails}
          onCloseDevices={controller.handleCloseDevices}
          onCloseRecords={controller.handleCloseRecords}
          onOpenCloudDetails={controller.handleOpenCloudDetails}
          onOpenLanDetails={controller.handleOpenLanDetails}
          onOpenLanDetailsWindow={controller.handleOpenLanDetailsWindow}
          onOpenSettings={controller.handleOpenSettings}
          onReconnect={controller.handleReconnect}
          onReconnectAll={controller.handleReconnectAll}
          onReconnectCloud={controller.handleReconnectCloud}
          reconnectingKey={reconnectingKey}
          recordsOpen={controller.recordsOpen}
          renderedAndroidSecondary={controller.renderedAndroidSecondary}
          renderedDetailsTarget={controller.renderedDetailsTarget}
          status={status}
        />
      ) : null}
    </>
  );
};

export default SyncStatusIcons;
