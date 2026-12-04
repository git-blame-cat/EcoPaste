import { Button, Input, Radio, type RadioChangeEvent, Switch } from "antd";
import type { ChangeEvent, FC } from "react";
import { useTranslation } from "react-i18next";
import type { CloudRelayMode } from "@/types/settings";
import { cn } from "@/utils/cn";

interface SyncCloudSettingsProps {
  busy: boolean;
  cloudConfigDirty: boolean;
  cloudConfigOpen: boolean;
  cloudDirectAddresses: string;
  cloudEndpointId: string;
  cloudRelayAuthConfigured: boolean;
  cloudRelayMode: CloudRelayMode;
  cloudRelayToken: string;
  cloudRelayUrls: string;
  disabled: boolean;
  loading: boolean;
  onCloudConfigToggle: () => void;
  onCloudDirectAddressesChange: (
    event: ChangeEvent<HTMLTextAreaElement>,
  ) => void;
  onCloudEndpointIdChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onCloudRelayEnabledChange: (checked: boolean) => void;
  onCloudRelayModeChange: (event: RadioChangeEvent) => void;
  onCloudRelayTokenChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onCloudRelayUrlsChange: (event: ChangeEvent<HTMLTextAreaElement>) => void;
  onSaveCloudConfig: () => Promise<void>;
}

/** 渲染可折叠的云端节点直连地址与 Relay 配置表单。 */
const SyncCloudSettings: FC<SyncCloudSettingsProps> = (props) => {
  const {
    busy,
    cloudConfigDirty,
    cloudConfigOpen,
    cloudDirectAddresses,
    cloudEndpointId,
    cloudRelayAuthConfigured,
    cloudRelayMode,
    cloudRelayToken,
    cloudRelayUrls,
    disabled,
    loading,
    onCloudConfigToggle,
    onCloudDirectAddressesChange,
    onCloudEndpointIdChange,
    onCloudRelayEnabledChange,
    onCloudRelayModeChange,
    onCloudRelayTokenChange,
    onCloudRelayUrlsChange,
    onSaveCloudConfig,
  } = props;
  const { t } = useTranslation("preferences");

  const handleSave = () => {
    void onSaveCloudConfig();
  };

  return (
    <div className="overflow-hidden rounded-2 border border-ant-border-secondary bg-ant-container">
      <button
        aria-expanded={cloudConfigOpen}
        className="flex w-full items-center gap-2 border-0 bg-transparent p-3 text-left text-ant-text"
        onClick={onCloudConfigToggle}
        type="button"
      >
        <div className="flex size-8 items-center justify-center rounded-2 bg-ant-fill-quaternary text-ant-info">
          <i className="i-lucide:cloud-cog size-4" />
        </div>
        <div className="min-w-0">
          <div className="font-medium text-sm">{t("sync.cloud.title")}</div>
          <div className="text-ant-secondary text-xs">
            {t("sync.cloud.description")}
          </div>
        </div>
        <i
          className={cn(
            "i-lucide:chevron-down ml-auto size-4 transition-transform",
            {
              "rotate-180": cloudConfigOpen,
            },
          )}
        />
      </button>
      {cloudConfigOpen ? (
        <div className="border-ant-border-secondary border-t p-3">
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            <label
              className="flex flex-col gap-1 md:col-span-2"
              htmlFor="sync-cloud-endpoint-id"
            >
              <span className="text-ant-secondary text-xs">
                {t("sync.cloud.endpointId")}
              </span>
              <Input
                disabled={disabled || busy}
                id="sync-cloud-endpoint-id"
                onChange={onCloudEndpointIdChange}
                placeholder={t("settings.sync.serverEndpointId.placeholder")}
                value={cloudEndpointId}
              />
            </label>
            <label
              className="flex flex-col gap-1"
              htmlFor="sync-cloud-direct-addresses"
            >
              <span className="text-ant-secondary text-xs">
                {t("sync.cloud.directAddresses")}
              </span>
              <Input.TextArea
                autoSize={{ maxRows: 5, minRows: 3 }}
                disabled={disabled || busy}
                id="sync-cloud-direct-addresses"
                onChange={onCloudDirectAddressesChange}
                placeholder={t(
                  "settings.sync.serverDirectAddresses.placeholder",
                )}
                value={cloudDirectAddresses}
              />
            </label>
            <div className="flex flex-col gap-2 rounded-2 border border-ant-border-secondary p-3 md:col-span-2">
              <div className="flex items-center justify-between gap-3">
                <div>
                  <div className="font-medium text-sm">
                    {t("sync.cloud.relay.title")}
                  </div>
                  <div className="text-ant-secondary text-xs">
                    {t("sync.cloud.relay.description")}
                  </div>
                </div>
                <Switch
                  aria-label={t("sync.cloud.relay.enabled")}
                  checked={cloudRelayMode !== "off"}
                  disabled={disabled || busy}
                  onChange={onCloudRelayEnabledChange}
                  size="small"
                />
              </div>
              {cloudRelayMode !== "off" ? (
                <Radio.Group
                  disabled={disabled || busy}
                  onChange={onCloudRelayModeChange}
                  options={[
                    {
                      label: t("sync.cloud.relay.public"),
                      value: "public",
                    },
                    {
                      label: t("sync.cloud.relay.custom"),
                      value: "custom",
                    },
                  ]}
                  value={cloudRelayMode}
                />
              ) : null}
              {cloudRelayMode === "public" ? (
                <div className="text-ant-secondary text-xs">
                  {t("sync.cloud.relay.publicHint")}
                </div>
              ) : null}
              {cloudRelayMode === "custom" ? (
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                  <label
                    className="flex flex-col gap-1"
                    htmlFor="sync-cloud-relay-urls"
                  >
                    <span className="text-ant-secondary text-xs">
                      {t("sync.cloud.relayUrls")}
                    </span>
                    <Input.TextArea
                      autoSize={{ maxRows: 5, minRows: 3 }}
                      disabled={disabled || busy}
                      id="sync-cloud-relay-urls"
                      onChange={onCloudRelayUrlsChange}
                      placeholder={t(
                        "settings.sync.serverRelayUrls.placeholder",
                      )}
                      value={cloudRelayUrls}
                    />
                  </label>
                  <label
                    className="flex flex-col gap-1"
                    htmlFor="sync-cloud-relay-token"
                  >
                    <span className="text-ant-secondary text-xs">
                      {t("sync.cloud.relay.token")}
                    </span>
                    <Input.Password
                      autoComplete="off"
                      disabled={disabled || busy}
                      id="sync-cloud-relay-token"
                      onChange={onCloudRelayTokenChange}
                      placeholder={
                        cloudRelayAuthConfigured
                          ? t("sync.cloud.relay.tokenConfigured")
                          : t("sync.cloud.relay.tokenPlaceholder")
                      }
                      value={cloudRelayToken}
                    />
                    <span className="text-ant-secondary text-xs">
                      {t("sync.cloud.relay.tokenHint")}
                    </span>
                  </label>
                </div>
              ) : null}
            </div>
          </div>
          <div className="mt-3 flex items-center justify-between gap-3">
            <span className="text-ant-secondary text-xs">
              {t("sync.cloud.domainHint")}
            </span>
            <Button
              disabled={disabled || busy || !cloudConfigDirty}
              loading={loading}
              onClick={handleSave}
              type="primary"
            >
              {t("sync.cloud.save")}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
};

export default SyncCloudSettings;
