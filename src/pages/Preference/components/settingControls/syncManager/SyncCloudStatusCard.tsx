import { Button, Space, Switch } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import type { SyncStatus } from "@/commands";
import { cn } from "@/utils/cn";
import { isAndroid } from "@/utils/is";
import { channelStateClassName } from "./syncManagerHelpers";

interface SyncCloudStatusCardProps {
  busy: boolean;
  disabled: boolean;
  onCloudSwitch: (checked: boolean) => void;
  onOpenDevices: () => void;
  onOpenRecords: () => void;
  onReconnectCloud: () => void;
  reconnectingKey: string | null;
  status: SyncStatus | null;
}

/** 渲染云端同步通道状态、连接路由及设备/云端记录入口。 */
const SyncCloudStatusCard: FC<SyncCloudStatusCardProps> = (props) => {
  const {
    busy,
    disabled,
    onCloudSwitch,
    onOpenDevices,
    onOpenRecords,
    onReconnectCloud,
    reconnectingKey,
    status,
  } = props;
  const { t } = useTranslation("preferences");

  return (
    <div className="rounded-2 border border-ant-border-secondary bg-ant-fill-quaternary p-3">
      <div className="flex items-center gap-2">
        <i
          className={cn(
            "i-lucide:cloud size-4",
            channelStateClassName(status?.cloud.state),
          )}
        />
        <strong className="text-sm">{t("sync.channels.cloud")}</strong>
        <span
          className={cn("text-xs", channelStateClassName(status?.cloud.state))}
        >
          {t(`sync.states.${status?.cloud.state ?? "disabled"}`)}
        </span>
        <Switch
          aria-label={t("sync.cloud.enabled")}
          checked={status?.cloudEnabled ?? false}
          className="ml-auto"
          disabled={disabled || busy || !status?.enabled}
          onChange={onCloudSwitch}
          size="small"
        />
      </div>
      {!isAndroid && status?.cloudEnabled && status.cloudEndpointId ? (
        <div className="mt-2 break-all font-mono text-ant-secondary text-xs">
          {status.cloudEndpointId}
        </div>
      ) : null}
      {!isAndroid && status?.cloudEnabled
        ? status.cloudDirectAddresses.map((address) => {
            return (
              <div
                className="mt-1 break-all font-mono text-ant-secondary text-xs"
                key={address}
              >
                {address}
              </div>
            );
          })
        : null}
      {status?.cloudEnabled && status.cloudConnectedAddress ? (
        <div className="mt-1 break-all font-mono text-ant-secondary text-xs">
          {t("sync.cloud.activeRoute", {
            address: status.cloudConnectedAddress,
            transport: t(
              `sync.transport.${status.cloudTransport ?? "unknown"}`,
            ),
          })}
        </div>
      ) : null}
      {status?.cloudEnabled ? (
        <div className="mt-1 text-ant-secondary text-xs">
          {status.cloudServerVersion
            ? t("sync.cloud.serverVersion", {
                version: status.cloudServerVersion,
              })
            : t("sync.cloud.serverVersionUnknown")}
        </div>
      ) : null}
      {status?.cloudEnabled && status.cloud.lastSuccessAt ? (
        <div className="mt-2 text-ant-secondary text-xs">
          {t("sync.lastSuccess", {
            time: new Date(status.cloud.lastSuccessAt).toLocaleString(),
          })}
        </div>
      ) : null}
      {status?.cloudEnabled && status.cloud.lastError ? (
        <div className="mt-2 text-ant-error text-xs">
          {status.cloud.lastError}
        </div>
      ) : null}
      {status?.cloudEnabled && status.cloud.nextRetryAt ? (
        <div className="mt-2 text-ant-secondary text-xs">
          {t("sync.nextRetry", {
            time: new Date(status.cloud.nextRetryAt).toLocaleString(),
          })}
        </div>
      ) : null}
      {status?.cloudEnabled ? (
        <Space className="mt-2" wrap>
          <Button
            disabled={
              disabled ||
              busy ||
              !status.paired ||
              !status.cloudEndpointId ||
              status.cloud.state === "connecting"
            }
            icon={<i className="i-lucide:refresh-cw size-4" />}
            loading={reconnectingKey === "cloud"}
            onClick={onReconnectCloud}
            size="small"
          >
            {t("sync.actions.reconnectCloud")}
          </Button>
          <Button
            disabled={
              disabled || busy || !status.paired || !status.cloudEndpointId
            }
            icon={<i className="i-lucide:monitor-smartphone size-4" />}
            onClick={onOpenDevices}
            size="small"
          >
            {t("sync.cloud.devices")}
          </Button>
          <Button
            disabled={
              disabled || busy || !status.paired || !status.cloudEndpointId
            }
            icon={<i className="i-lucide:cloud-download size-4" />}
            onClick={onOpenRecords}
            size="small"
          >
            {t("sync.cloud.records")}
          </Button>
        </Space>
      ) : (
        <div className="mt-2 text-ant-secondary text-xs">
          {t("sync.cloud.disabledHint")}
        </div>
      )}
    </div>
  );
};

export default SyncCloudStatusCard;
