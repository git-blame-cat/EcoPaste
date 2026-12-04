import { Button, Switch } from "antd";
import type { FC } from "react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { SyncPeerStatus, SyncStatus } from "@/commands";
import { useAndroidBack } from "@/hooks/useAndroidBack";
import { cn } from "@/utils/cn";
import { channelStateClassName } from "./syncManagerHelpers";

interface SyncPeerSettingProps {
  disabled: boolean;
  onReconnect: (deviceId?: string) => Promise<void>;
  onRemove: (peer: SyncPeerStatus) => void;
  peer: SyncPeerStatus;
  reconnectDisabled: boolean;
  reconnecting: boolean;
  removing: boolean;
}

const SyncPeerSetting: FC<SyncPeerSettingProps> = (props) => {
  const {
    disabled,
    onReconnect,
    onRemove,
    peer,
    reconnectDisabled,
    reconnecting,
    removing,
  } = props;
  const { t } = useTranslation("preferences");
  const [candidateAddressesOpen, setCandidateAddressesOpen] = useState(false);
  const isOnline = peer.state === "online";
  const connectedAddress = isOnline ? peer.connectedAddress : null;
  const candidateAddresses = peer.directAddresses.filter(
    (address, index, addresses) => {
      return (
        address !== connectedAddress && addresses.indexOf(address) === index
      );
    },
  );
  const reconnectLabel = t("sync.actions.reconnectDevice", {
    device: peer.deviceName,
  });
  const removeLabel = t("sync.actions.removeDeviceNamed", {
    device: peer.deviceName,
  });

  function handleReconnect() {
    void onReconnect(peer.deviceId);
  }

  function handleRemove() {
    onRemove(peer);
  }

  function handleCandidateAddressesToggle() {
    setCandidateAddressesOpen((open) => {
      return !open;
    });
  }

  function closeCandidateAddresses() {
    setCandidateAddressesOpen(false);
  }

  useAndroidBack(candidateAddressesOpen, closeCandidateAddresses);

  return (
    <div className="text-xs">
      <div className="flex items-center gap-1 font-medium">
        <span className="min-w-0 truncate">
          {peer.deviceName} · {t(`sync.states.${peer.state}`)}
        </span>
        <Button
          aria-label={reconnectLabel}
          className="ml-auto shrink-0"
          disabled={
            disabled || reconnectDisabled || peer.state === "connecting"
          }
          icon={<i className="i-lucide:refresh-cw size-3.5" />}
          loading={reconnecting}
          onClick={handleReconnect}
          size="small"
          title={reconnectLabel}
          type="text"
        />
        <Button
          aria-label={removeLabel}
          className="shrink-0"
          danger
          disabled={disabled}
          icon={<i className="i-lucide:trash-2 size-3.5" />}
          loading={removing}
          onClick={handleRemove}
          size="small"
          title={removeLabel}
          type="text"
        />
      </div>
      <div className="text-ant-secondary">
        {peer.platform}
        {isOnline && peer.transport
          ? ` · ${t(`sync.transport.${peer.transport}`)}`
          : ""}
      </div>
      {connectedAddress ? (
        <div className="break-all font-mono text-ant-secondary">
          {connectedAddress}
        </div>
      ) : null}
      {!isOnline && candidateAddresses.length > 0 ? (
        <>
          <button
            aria-expanded={candidateAddressesOpen}
            className="flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-ant-secondary text-xs hover:text-ant-text"
            onClick={handleCandidateAddressesToggle}
            type="button"
          >
            <i
              className={cn(
                "i-lucide:chevron-right size-3 transition-transform",
                candidateAddressesOpen && "rotate-90",
              )}
            />
            <span>
              {t("sync.candidateAddresses", {
                count: candidateAddresses.length,
              })}
            </span>
          </button>
          {candidateAddressesOpen
            ? candidateAddresses.map((address) => {
                return (
                  <div
                    className="break-all font-mono text-ant-secondary"
                    key={address}
                  >
                    {address}
                  </div>
                );
              })
            : null}
        </>
      ) : null}
      {peer.lastSeenAt ? (
        <div className="text-ant-secondary">
          {t("sync.lastSeen", {
            time: new Date(peer.lastSeenAt).toLocaleString(),
          })}
        </div>
      ) : null}
      {peer.lastError ? (
        <div className="text-ant-error">{peer.lastError}</div>
      ) : null}
    </div>
  );
};

interface SyncPeerListProps {
  busy: boolean;
  disabled: boolean;
  onLanSwitch: (checked: boolean) => void;
  onReconnect: (deviceId?: string) => Promise<void>;
  onReconnectAll: () => void;
  onRemovePeerRequest: (peer: SyncPeerStatus) => void;
  reconnectingKey: string | null;
  removingKey: string | null;
  status: SyncStatus | null;
}

/** 渲染局域网同步通道开关与已配对设备状态列表。 */
const SyncPeerList: FC<SyncPeerListProps> = (props) => {
  const {
    busy,
    disabled,
    onLanSwitch,
    onReconnect,
    onReconnectAll,
    onRemovePeerRequest,
    reconnectingKey,
    removingKey,
    status,
  } = props;
  const { t } = useTranslation("preferences");

  return (
    <div className="rounded-2 border border-ant-border-secondary bg-ant-fill-quaternary p-3">
      <div className="flex items-center gap-2">
        <i
          className={cn(
            "i-lucide:wifi size-4",
            channelStateClassName(status?.lan.state),
          )}
        />
        <strong className="text-sm">{t("sync.channels.lan")}</strong>
        <span
          className={cn("text-xs", channelStateClassName(status?.lan.state))}
        >
          {t(`sync.states.${status?.lan.state ?? "disabled"}`)}
        </span>
        <Switch
          aria-label={t("sync.lan.enabled")}
          checked={status?.lanEnabled ?? false}
          className="ml-auto"
          disabled={disabled || busy || !status?.enabled}
          onChange={onLanSwitch}
          size="small"
        />
        <Button
          aria-label={t("sync.actions.reconnectAll")}
          disabled={
            disabled || busy || !status?.lanEnabled || !status?.peers.length
          }
          icon={<i className="i-lucide:refresh-cw size-3.5" />}
          loading={reconnectingKey === "all"}
          onClick={onReconnectAll}
          size="small"
          title={t("sync.actions.reconnectAll")}
          type="text"
        />
      </div>
      <div className="mt-2 flex flex-col gap-2">
        {status?.peers.length ? (
          status.peers.map((peer) => {
            return (
              <SyncPeerSetting
                disabled={disabled || busy}
                key={peer.deviceId}
                onReconnect={onReconnect}
                onRemove={onRemovePeerRequest}
                peer={peer}
                reconnectDisabled={!status.lanEnabled}
                reconnecting={reconnectingKey === peer.deviceId}
                removing={removingKey === peer.deviceId}
              />
            );
          })
        ) : (
          <span className="text-ant-secondary text-xs">
            {t("sync.noPeers")}
          </span>
        )}
      </div>
    </div>
  );
};

export default SyncPeerList;
