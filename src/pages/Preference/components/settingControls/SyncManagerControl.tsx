import { Button, Input, Space } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import CloudDevicesDrawer from "@/pages/Clipboard/components/CloudDevicesDrawer";
import CloudRecordsDrawer from "@/pages/Clipboard/components/CloudRecordsDrawer";
import { isAndroid } from "@/utils/is";
import SyncCloudSettings from "./syncManager/SyncCloudSettings";
import SyncCloudStatusCard from "./syncManager/SyncCloudStatusCard";
import SyncPairingModal from "./syncManager/SyncPairingModal";
import SyncPeerList from "./syncManager/SyncPeerList";
import { useSyncManagerController } from "./syncManager/useSyncManagerController";

interface SyncManagerControlProps {
  disabled: boolean;
}

const SyncManagerControl: FC<SyncManagerControlProps> = (props) => {
  const { disabled } = props;
  const { t } = useTranslation("preferences");
  const controller = useSyncManagerController();
  const { busy, loading, status } = controller;

  return (
    <div className="flex w-full flex-col gap-2">
      <div className="rounded-2 border border-ant-border-secondary bg-ant-fill-quaternary p-3">
        <div className="flex items-start gap-2">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-2 bg-ant-container text-ant-primary">
            <i className="i-lucide:smartphone size-4" />
          </div>
          <div className="min-w-0">
            <div className="font-medium text-sm">
              {t("sync.deviceName.title")}
            </div>
            <div className="text-ant-secondary text-xs">
              {t("sync.deviceName.description")}
            </div>
          </div>
        </div>
        <div className="mt-3 flex w-full gap-2">
          <Input
            aria-label={t("sync.deviceName.title")}
            className="min-w-0 flex-1"
            disabled={disabled || busy}
            onChange={controller.handleDeviceNameChange}
            placeholder={t("sync.deviceName.placeholder")}
            value={controller.deviceName}
          />
          <Button
            className="shrink-0"
            disabled={disabled || busy}
            onClick={controller.handleSaveName}
          >
            {t("sync.actions.saveName")}
          </Button>
        </div>
      </div>

      <div className="grid grid-cols-1 items-start gap-2 md:grid-cols-2">
        <SyncPeerList
          busy={busy}
          disabled={disabled}
          onLanSwitch={controller.handleLanSwitch}
          onReconnect={controller.handleReconnect}
          onReconnectAll={controller.handleReconnectAll}
          onRemovePeerRequest={controller.handleRemovePeerRequest}
          reconnectingKey={controller.reconnectingKey}
          removingKey={controller.removingKey}
          status={status}
        />

        <SyncCloudStatusCard
          busy={busy}
          disabled={disabled}
          onCloudSwitch={controller.handleCloudSwitch}
          onOpenDevices={controller.handleOpenDevices}
          onOpenRecords={controller.handleOpenRecords}
          onReconnectCloud={controller.handleReconnectCloud}
          reconnectingKey={controller.reconnectingKey}
          status={status}
        />
      </div>

      {status?.cloudEnabled ? (
        <SyncCloudSettings
          busy={busy}
          cloudConfigDirty={controller.cloudConfigDirty}
          cloudConfigOpen={controller.cloudConfigOpen}
          cloudDirectAddresses={controller.cloudDirectAddresses}
          cloudEndpointId={controller.cloudEndpointId}
          cloudRelayAuthConfigured={status.cloudRelayAuthConfigured}
          cloudRelayMode={controller.cloudRelayMode}
          cloudRelayToken={controller.cloudRelayToken}
          cloudRelayUrls={controller.cloudRelayUrls}
          disabled={disabled}
          loading={loading}
          onCloudConfigToggle={controller.handleCloudConfigToggle}
          onCloudDirectAddressesChange={
            controller.handleCloudDirectAddressesChange
          }
          onCloudEndpointIdChange={controller.handleCloudEndpointIdChange}
          onCloudRelayEnabledChange={controller.handleCloudRelayEnabledChange}
          onCloudRelayModeChange={controller.handleCloudRelayModeChange}
          onCloudRelayTokenChange={controller.handleCloudRelayTokenChange}
          onCloudRelayUrlsChange={controller.handleCloudRelayUrlsChange}
          onSaveCloudConfig={controller.handleSaveCloudConfig}
        />
      ) : null}

      <Space wrap>
        {status?.paired ? (
          <>
            {!status.enabled ? (
              <Button
                disabled={disabled || busy}
                onClick={controller.handleEnable}
                type="primary"
              >
                {t("sync.actions.enable")}
              </Button>
            ) : null}
            <Button
              disabled={disabled || busy}
              onClick={controller.handleExport}
            >
              {t("sync.actions.pairDevice")}
            </Button>
            <Button
              disabled={disabled || busy}
              onClick={controller.handleOpenJoin}
            >
              {t("sync.actions.connectOther")}
            </Button>
            <Button
              disabled={disabled || busy}
              loading={loading}
              onClick={controller.handleSyncNow}
            >
              {t("sync.actions.syncNow")}
            </Button>
            <Button
              danger
              disabled={disabled || busy}
              onClick={controller.handleLeave}
            >
              {t("sync.actions.leave")}
            </Button>
          </>
        ) : (
          <>
            <Button
              disabled={disabled || busy}
              onClick={controller.handleCreate}
              type="primary"
            >
              {t("sync.actions.create")}
            </Button>
            <Button
              disabled={disabled || busy}
              onClick={controller.handleOpenJoin}
            >
              {t("sync.actions.join")}
            </Button>
          </>
        )}
      </Space>

      <SyncPairingModal
        joinAttempt={controller.joinAttempt}
        joinCode={controller.joinCode}
        joinOpen={controller.joinOpen}
        loading={loading}
        nearbyLoading={controller.nearbyLoading}
        nearbySpaces={controller.nearbySpaces}
        onJoin={controller.handleJoin}
        onJoinCancel={controller.handleJoinCancel}
        onJoinCodeChange={controller.handleJoinCodeChange}
        onOpenScanner={controller.handleOpenScanner}
        onPairingCodeCancel={controller.handlePairingCodeCancel}
        onRefreshNearby={controller.handleRefreshNearby}
        onRequestNearbyJoin={controller.requestNearbyJoin}
        onScanDetected={controller.handleScanDetected}
        onUsePairingCode={controller.handleUsePairingCode}
        pairingCode={controller.pairingCode}
        pairingCodeOpen={controller.pairingCodeOpen}
        qrScannerRef={controller.qrScannerRef}
        scannerOpen={controller.scannerOpen}
        status={status}
      />

      {isAndroid ? (
        <>
          <CloudDevicesDrawer
            onClose={controller.handleCloseDevices}
            open={controller.devicesOpen}
          />
          <CloudRecordsDrawer
            onClose={controller.handleCloseRecords}
            open={controller.recordsOpen}
          />
        </>
      ) : null}
    </div>
  );
};

export default SyncManagerControl;
