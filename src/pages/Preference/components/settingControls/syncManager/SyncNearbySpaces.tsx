import { Button } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import type {
  NearbyJoinAttempt,
  NearbySyncDevice,
  NearbySyncSpace,
  SyncStatus,
} from "@/commands";
import { cn } from "@/utils/cn";

interface NearbyDeviceSettingProps {
  currentSpace: boolean;
  device: NearbySyncDevice;
  disabled: boolean;
  onRequest: (device: NearbySyncDevice, currentSpace: boolean) => void;
}

const NearbyDeviceSetting: FC<NearbyDeviceSettingProps> = (props) => {
  const { currentSpace, device, disabled, onRequest } = props;
  const { t } = useTranslation("preferences");

  function handleRequest() {
    onRequest(device, currentSpace);
  }

  return (
    <div className="flex items-center gap-2">
      <i className="i-lucide:monitor-smartphone size-4 text-ant-primary" />
      <div className="min-w-0 flex-1">
        <div className="truncate text-sm">{device.deviceName}</div>
        <div className="text-ant-secondary text-xs">
          {device.platform}
          {currentSpace ? ` · ${t("sync.nearby.currentSpace")}` : ""}
        </div>
      </div>
      <Button
        disabled={disabled}
        onClick={handleRequest}
        size="small"
        type="primary"
      >
        {t("sync.nearby.requestJoin")}
      </Button>
    </div>
  );
};

interface SyncNearbySpacesProps {
  joinAttempt: NearbyJoinAttempt | null;
  mobile?: boolean;
  nearbyLoading: boolean;
  nearbySpaces: NearbySyncSpace[];
  onRefresh: () => void;
  onRequestJoin: (device: NearbySyncDevice, currentSpace: boolean) => void;
  status: SyncStatus | null;
}

/** 渲染局域网自动发现空间列表与六位比对码状态卡片。 */
const SyncNearbySpaces: FC<SyncNearbySpacesProps> = (props) => {
  const {
    joinAttempt,
    mobile = false,
    nearbyLoading,
    nearbySpaces,
    onRefresh,
    onRequestJoin,
    status,
  } = props;
  const { t } = useTranslation("preferences");

  return (
    <>
      <div
        className={cn(
          "border border-ant-border-secondary bg-ant-fill-quaternary",
          mobile ? "rounded-4 p-3.5" : "rounded-2 p-3",
        )}
      >
        <div className="flex items-center gap-2">
          <div className={mobile ? "min-w-0 flex-1" : void 0}>
            <div className="font-medium text-sm">{t("sync.nearby.title")}</div>
            <div className="text-ant-secondary text-xs">
              {t("sync.nearby.description")}
            </div>
          </div>
          <Button
            className="ml-auto shrink-0"
            icon={<i className="i-lucide:refresh-cw size-4" />}
            loading={nearbyLoading}
            onClick={onRefresh}
            size="small"
            type="text"
          />
        </div>
        <div className="mt-3 flex flex-col gap-2">
          {nearbySpaces.length ? (
            nearbySpaces.map((space) => {
              return (
                <div
                  className={cn(
                    "bg-ant-container",
                    mobile ? "rounded-3 p-2.5" : "rounded-2 p-2",
                  )}
                  key={space.spaceId}
                >
                  {space.devices.map((device) => {
                    return (
                      <NearbyDeviceSetting
                        currentSpace={space.sameGroup}
                        device={device}
                        disabled={
                          status?.peers.some((peer) => {
                            return peer.endpointId === device.endpointId;
                          }) || joinAttempt?.state === "pending"
                        }
                        key={device.endpointId}
                        onRequest={onRequestJoin}
                      />
                    );
                  })}
                </div>
              );
            })
          ) : (
            <div className="py-2 text-center text-ant-secondary text-xs">
              {nearbyLoading
                ? t("sync.nearby.scanning")
                : t("sync.nearby.empty")}
            </div>
          )}
        </div>
      </div>

      {joinAttempt ? (
        <div
          className={cn(
            "border border-ant-border-secondary text-center",
            mobile ? "rounded-4 bg-ant-container p-3.5" : "rounded-2 p-3",
          )}
        >
          <div className="text-ant-secondary text-xs">
            {t("sync.nearby.comparisonCodeHint", {
              device: joinAttempt.targetDeviceName,
            })}
          </div>
          <div className="mt-1 font-mono font-semibold text-2xl tracking-widest">
            {joinAttempt.comparisonCode}
          </div>
          <div className="mt-2 text-ant-secondary text-xs">
            {t(`sync.nearby.states.${joinAttempt.state}`)}
          </div>
          {joinAttempt.lastError ? (
            <div className="mt-1 text-ant-error text-xs">
              {joinAttempt.lastError}
            </div>
          ) : null}
        </div>
      ) : null}
    </>
  );
};

export default SyncNearbySpaces;
