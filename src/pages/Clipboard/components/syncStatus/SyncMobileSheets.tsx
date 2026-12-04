import { Button } from "antd";
import type { FC, ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { SyncChannelState, SyncStatus } from "@/commands";
import { MobilePageDrawer } from "@/components/MobilePageShell";
import MobileSheet from "@/components/MobileSheet";
import { cn } from "@/utils/cn";
import CloudDevicesDrawer from "../CloudDevicesDrawer";
import { CloudNetworkDetailsContent } from "../CloudNetworkDetailsPanel";
import CloudRecordsDrawer from "../CloudRecordsDrawer";
import { LanNetworkDetailsContent } from "../LanNetworkDetailsPanel";
import { channelBadgeClassName } from "../SyncChannelVisual";

export type AndroidSecondaryTarget = "cloud-details" | "lan-details" | null;

interface SyncMobileSheetsProps {
  androidSecondary: AndroidSecondaryTarget;
  cloudDetails: ReactNode;
  cloudSpaceKey: string | null;
  cloudState: SyncChannelState;
  detailsTarget: "lan" | "cloud" | null;
  devicesOpen: boolean;
  lanDetails: ReactNode;
  lanState: SyncChannelState;
  onCloseAndroidSecondary: () => void;
  onCloseDetails: () => void;
  onCloseDevices: () => void;
  onCloseRecords: () => void;
  onOpenCloudDetails: () => void;
  onOpenLanDetails: () => void;
  onOpenLanDetailsWindow: () => void;
  onOpenSettings: () => void;
  onReconnect: (deviceId?: string) => Promise<void>;
  onReconnectAll: () => void;
  onReconnectCloud: () => Promise<void>;
  reconnectingKey: string | null;
  recordsOpen: boolean;
  renderedAndroidSecondary: "cloud-details" | "lan-details";
  renderedDetailsTarget: "lan" | "cloud";
  status: SyncStatus | null;
}

/** 渲染 Android 端同步状态底部面板与二级详情抽屉。 */
const SyncMobileSheets: FC<SyncMobileSheetsProps> = (props) => {
  const {
    androidSecondary,
    cloudDetails,
    cloudSpaceKey,
    cloudState,
    detailsTarget,
    devicesOpen,
    lanDetails,
    lanState,
    onCloseAndroidSecondary,
    onCloseDetails,
    onCloseDevices,
    onCloseRecords,
    onOpenCloudDetails,
    onOpenLanDetails,
    onOpenLanDetailsWindow,
    onOpenSettings,
    onReconnect,
    onReconnectAll,
    onReconnectCloud,
    reconnectingKey,
    recordsOpen,
    renderedAndroidSecondary,
    renderedDetailsTarget,
    status,
  } = props;
  const { t } = useTranslation("clipboard");

  return (
    <>
      <MobileSheet
        extra={
          <div className="flex items-center gap-0.5">
            {renderedDetailsTarget === "lan" ? (
              <>
                <Button
                  aria-label={t("syncStatus.lan.reconnectAll")}
                  disabled={
                    !status?.lanEnabled ||
                    !status?.peers.length ||
                    reconnectingKey !== null
                  }
                  icon={<i className="i-lucide:refresh-cw size-4" />}
                  loading={reconnectingKey === "all"}
                  onClick={onReconnectAll}
                  type="text"
                />
                <Button
                  aria-label={t("syncStatus.lan.detailsTitle")}
                  disabled={!status?.lanEnabled || !status?.paired}
                  icon={<i className="i-lucide:info size-4" />}
                  onClick={onOpenLanDetailsWindow}
                  type="text"
                />
              </>
            ) : (
              <Button
                aria-label={t("syncStatus.cloud.reconnect")}
                disabled={
                  !cloudSpaceKey ||
                  cloudState === "connecting" ||
                  reconnectingKey !== null
                }
                icon={<i className="i-lucide:refresh-cw size-4" />}
                loading={reconnectingKey === "cloud"}
                onClick={onReconnectCloud}
                type="text"
              />
            )}
            <Button
              aria-label={t("syncStatus.actions.openSettings")}
              icon={<i className="i-lucide:settings size-4" />}
              onClick={onOpenSettings}
              type="text"
            />
          </div>
        }
        icon={
          <span
            className={cn(
              "flex size-8 items-center justify-center rounded-2.5",
              channelBadgeClassName(
                renderedDetailsTarget === "lan" ? lanState : cloudState,
              ),
            )}
          >
            <i
              className={cn(
                "size-4",
                renderedDetailsTarget === "lan"
                  ? lanState === "disabled"
                    ? "i-lucide:wifi-off"
                    : "i-lucide:wifi"
                  : cloudState === "disabled"
                    ? "i-lucide:cloud-off"
                    : "i-lucide:cloud",
              )}
            />
          </span>
        }
        onClose={onCloseDetails}
        open={detailsTarget !== null}
        subtitle={
          renderedDetailsTarget === "lan"
            ? t(`syncStatus.lan.${lanState}`)
            : t(`syncStatus.cloud.${cloudState}`)
        }
        title={
          renderedDetailsTarget === "lan"
            ? t("syncStatus.lan.title")
            : t("syncStatus.cloud.title")
        }
      >
        <div className="space-y-3">
          <div className="flex items-center gap-1 rounded-3 bg-ant-fill-tertiary p-1">
            <button
              aria-pressed={renderedDetailsTarget === "lan"}
              className={cn(
                "flex flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-2 border-0 py-1.5 text-xs transition-colors",
                {
                  "bg-ant-container font-medium text-ant-text shadow-xs":
                    renderedDetailsTarget === "lan",
                  "bg-transparent text-ant-secondary":
                    renderedDetailsTarget !== "lan",
                },
              )}
              onClick={onOpenLanDetails}
              type="button"
            >
              <i className="i-lucide:wifi size-3.5" />
              <span>{t("syncStatus.lan.title")}</span>
            </button>
            <button
              aria-pressed={renderedDetailsTarget === "cloud"}
              className={cn(
                "flex flex-1 cursor-pointer items-center justify-center gap-1.5 rounded-2 border-0 py-1.5 text-xs transition-colors",
                {
                  "bg-ant-container font-medium text-ant-text shadow-xs":
                    renderedDetailsTarget === "cloud",
                  "bg-transparent text-ant-secondary":
                    renderedDetailsTarget !== "cloud",
                },
              )}
              onClick={onOpenCloudDetails}
              type="button"
            >
              <i className="i-lucide:cloud size-3.5" />
              <span>{t("syncStatus.cloud.title")}</span>
            </button>
          </div>

          {renderedDetailsTarget === "lan" ? lanDetails : cloudDetails}
        </div>
      </MobileSheet>

      <CloudDevicesDrawer onClose={onCloseDevices} open={devicesOpen} />
      <CloudRecordsDrawer onClose={onCloseRecords} open={recordsOpen} />

      <MobilePageDrawer
        extra={
          renderedAndroidSecondary === "lan-details" ? (
            <Button
              aria-label={t("syncStatus.lan.reconnectAll")}
              disabled={
                !status?.lanEnabled ||
                !status?.peers.length ||
                reconnectingKey !== null
              }
              icon={<i className="i-lucide:refresh-cw size-4" />}
              loading={reconnectingKey === "all"}
              onClick={onReconnectAll}
              type="text"
            />
          ) : (
            <Button
              aria-label={t("syncStatus.cloud.reconnect")}
              disabled={
                !cloudSpaceKey ||
                cloudState === "connecting" ||
                reconnectingKey !== null
              }
              icon={<i className="i-lucide:refresh-cw size-4" />}
              loading={reconnectingKey === "cloud"}
              onClick={onReconnectCloud}
              type="text"
            />
          )
        }
        onClose={onCloseAndroidSecondary}
        open={androidSecondary !== null}
        title={
          renderedAndroidSecondary === "lan-details"
            ? t("syncStatus.lan.detailsTitle")
            : t("syncStatus.actions.moreInfo")
        }
      >
        {renderedAndroidSecondary === "lan-details" ? (
          <LanNetworkDetailsContent
            onOpenSettings={onOpenSettings}
            onReconnect={onReconnect}
            reconnectingKey={reconnectingKey}
            status={status}
          />
        ) : (
          <CloudNetworkDetailsContent
            onOpenSettings={onOpenSettings}
            status={status}
          />
        )}
      </MobilePageDrawer>
    </>
  );
};

export default SyncMobileSheets;
