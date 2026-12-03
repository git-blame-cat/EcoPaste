import { useInterval, useMount } from "ahooks";
import { Button, Switch, Tag } from "antd";
import type { TFunction } from "i18next";
import type { FC, ReactNode } from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSnapshot } from "valtio";
import {
  type AndroidMode,
  type AndroidPermissionsStatus,
  authorizeAndroidRoot,
  requestAndroidPermission,
  setAndroidMode,
} from "@/commands/android";
import { MobilePageDrawer } from "@/components/MobilePageShell";
import Modal from "@/components/Modal";
import {
  androidState,
  refreshAndroidPermissionsStatus,
} from "@/stores/android";
import { settingsState, updateSettings } from "@/stores/settings";
import { cn } from "@/utils/cn";
import { getMessageApi } from "@/utils/feedback";
import { isAndroid, isMobile } from "@/utils/is";

interface AndroidPermissionsModalProps {
  open: boolean;
  onClose?: () => void;
  onFinish?: () => void;
}

const INITIAL_STATUS: AndroidPermissionsStatus = {
  batteryIgnored: false,
  clipboardMonitorRunning: false,
  foregroundCaptureRunning: false,
  gestureMonitorRunning: false,
  mode: "basic",
  modeSelected: false,
  notificationGranted: false,
  overlayGranted: false,
  overlayServiceRunning: false,
  rootStatus: "unknown",
  storageGranted: false,
};

export const AndroidPermissionsModal: FC<AndroidPermissionsModalProps> = (
  props,
) => {
  const { open, onClose, onFinish } = props;
  const { t } = useTranslation("common");
  const androidSnapshot = useSnapshot(androidState);
  const { android } = useSnapshot(settingsState);
  const status = androidSnapshot.status ?? INITIAL_STATUS;
  const [activeAction, setActiveAction] = useState<
    AndroidMode | "root" | "keepAlive" | null
  >(null);
  const fetchingRef = useRef(false);
  const mobile = isAndroid || isMobile();

  const fetchStatus = useCallback(async () => {
    if (!isAndroid || fetchingRef.current) return;

    fetchingRef.current = true;
    try {
      await refreshAndroidPermissionsStatus();
    } finally {
      fetchingRef.current = false;
    }
  }, []);

  useMount(() => {
    void fetchStatus();
  });

  useInterval(
    () => {
      if (open) {
        void fetchStatus();
      }
    },
    open ? 1_500 : void 0,
  );

  useEffect(() => {
    if (!open) return;

    const handleResume = () => {
      if (document.visibilityState === "visible") {
        void fetchStatus();
      }
    };
    handleResume();
    window.addEventListener("focus", handleResume);
    document.addEventListener("visibilitychange", handleResume);

    return () => {
      window.removeEventListener("focus", handleResume);
      document.removeEventListener("visibilitychange", handleResume);
    };
  }, [fetchStatus, open]);

  const handleRequest = async (
    kind: "overlay" | "battery" | "notification" | "storage",
  ) => {
    await requestAndroidPermission(kind);
    void fetchStatus();
  };

  const handleAuthorizeRoot = async () => {
    setActiveAction("root");
    try {
      const result = await authorizeAndroidRoot();
      if (!result.success) {
        getMessageApi().error(
          result.message || t("androidPermissions.messages.rootFailed"),
        );
        return;
      }

      getMessageApi().success(t("androidPermissions.messages.rootReady"));
      await fetchStatus();
    } catch {
      getMessageApi().error(t("androidPermissions.messages.rootFailed"));
    } finally {
      setActiveAction(null);
    }
  };

  /** 同步设置真相源后切换原生运行模式；失败时恢复手势开关。 */
  const handleSelectMode = async (mode: AndroidMode) => {
    const previousGestureEnabled = settingsState.android.gesture.enabled;
    const gestureEnabled = mode === "full";
    let gestureSettingUpdated = false;
    setActiveAction(mode);

    try {
      await updateSettings({
        android: {
          gesture: {
            enabled: gestureEnabled,
          },
        },
      });
      gestureSettingUpdated = true;
      const result = await setAndroidMode(mode);
      if (!result.success) {
        await updateSettings({
          android: {
            gesture: {
              enabled: previousGestureEnabled,
            },
          },
        });
        gestureSettingUpdated = false;
        getMessageApi().error(
          result.message || t("androidPermissions.messages.modeFailed"),
        );
        return;
      }
      gestureSettingUpdated = false;

      await fetchStatus();
      getMessageApi().success(
        t(
          mode === "full"
            ? "androidPermissions.messages.fullEnabled"
            : "androidPermissions.messages.basicEnabled",
        ),
      );
      onFinish?.();
      onClose?.();
    } catch {
      if (gestureSettingUpdated) {
        try {
          await updateSettings({
            android: {
              gesture: {
                enabled: previousGestureEnabled,
              },
            },
          });
        } catch {
          // 设置命令会显示具体错误；这里仍需结束本次模式切换。
        }
      }
      getMessageApi().error(t("androidPermissions.messages.modeFailed"));
    } finally {
      setActiveAction(null);
    }
  };

  /** 通过 Rust 持久化并通知原生服务原地切换前台状态。 */
  const handleKeepAliveChange = async (checked: boolean) => {
    setActiveAction("keepAlive");
    try {
      await updateSettings({ android: { backgroundKeepAlive: checked } });
      await fetchStatus();
    } catch {
      // 设置命令统一显示保存失败的具体原因。
    } finally {
      setActiveAction(null);
    }
  };

  const handleCancel = () => {
    onClose?.();
  };

  const rootAuthorized = status.rootStatus === "authorized";
  const fullModeReady =
    status.modeSelected &&
    status.mode === "full" &&
    status.overlayGranted &&
    status.clipboardMonitorRunning &&
    status.gestureMonitorRunning;
  const basicModeActive = status.modeSelected && status.mode === "basic";
  const busy = activeAction !== null;
  const permissionCardClass = cn(
    "flex rounded-4 border border-ant-border-secondary bg-ant-container p-3.5",
    mobile
      ? "flex-col items-stretch gap-2"
      : "items-center justify-between gap-3",
  );
  const permissionActionClass = cn(mobile && "self-end");
  const modalTitle = (
    <div className="flex items-center gap-2 font-semibold text-ant-text text-base">
      <i
        aria-hidden="true"
        className="i-lucide:smartphone text-ant-primary text-lg"
      />
      <span>{t("androidPermissions.title")}</span>
    </div>
  );
  const handleRefresh = () => {
    void fetchStatus();
  };

  const handleEnableBasicMode = () => {
    void handleSelectMode("basic");
  };

  const handleEnableFullMode = () => {
    void handleSelectMode("full");
  };

  const handleAuthorizeRootClick = () => {
    void handleAuthorizeRoot();
  };

  const handleRequestOverlay = () => {
    void handleRequest("overlay");
  };

  const handleRequestStorage = () => {
    void handleRequest("storage");
  };

  const handleRequestBattery = () => {
    void handleRequest("battery");
  };

  const handleRequestNotification = () => {
    void handleRequest("notification");
  };

  const modalFooter = (
    <div
      className={cn(
        "flex gap-2.5",
        mobile ? "flex-col items-stretch" : "items-center justify-end",
      )}
    >
      {mobile ? (
        <>
          <Button
            block
            disabled={
              busy || !rootAuthorized || !status.overlayGranted || fullModeReady
            }
            loading={activeAction === "full"}
            onClick={handleEnableFullMode}
            shape="round"
            size="large"
            type="primary"
          >
            {fullModeReady
              ? t("androidPermissions.actions.fullActive")
              : t("androidPermissions.actions.enableFull")}
          </Button>
          <Button
            block
            disabled={busy || basicModeActive}
            loading={activeAction === "basic"}
            onClick={handleEnableBasicMode}
            shape="round"
          >
            {basicModeActive
              ? t("androidPermissions.actions.basicActive")
              : t("androidPermissions.actions.useBasic")}
          </Button>
        </>
      ) : (
        <>
          <Button
            disabled={busy || basicModeActive}
            loading={activeAction === "basic"}
            onClick={handleEnableBasicMode}
          >
            {basicModeActive
              ? t("androidPermissions.actions.basicActive")
              : t("androidPermissions.actions.useBasic")}
          </Button>
          <Button
            disabled={
              busy || !rootAuthorized || !status.overlayGranted || fullModeReady
            }
            loading={activeAction === "full"}
            onClick={handleEnableFullMode}
            type="primary"
          >
            {fullModeReady
              ? t("androidPermissions.actions.fullActive")
              : t("androidPermissions.actions.enableFull")}
          </Button>
        </>
      )}
    </div>
  );

  const permissionsBody = (
    <div
      className={cn(
        "flex select-none flex-col text-xs",
        mobile ? "gap-4" : "gap-4 pt-2",
      )}
    >
      <p className="m-0 text-ant-secondary text-sm leading-relaxed">
        {t("androidPermissions.description")}
      </p>

      <div className="grid gap-2.5 sm:grid-cols-2">
        <ModeCard
          description={t("androidPermissions.modes.full.description")}
          icon="i-lucide:zap"
          selected={status.modeSelected && status.mode === "full"}
          title={t("androidPermissions.modes.full.title")}
        />
        <ModeCard
          description={t("androidPermissions.modes.basic.description")}
          icon="i-lucide:panel-top"
          selected={status.modeSelected && status.mode === "basic"}
          title={t("androidPermissions.modes.basic.title")}
        />
      </div>

      <section className="flex flex-col gap-2.5">
        <div className="flex items-center justify-between gap-2">
          <span className="font-semibold text-ant-secondary text-xs uppercase tracking-wide">
            {t("androidPermissions.sections.required")}
          </span>
          {!isAndroid ? (
            <Button onClick={handleRefresh} size="small" type="text">
              {t("androidPermissions.actions.refresh")}
            </Button>
          ) : null}
        </div>

        <div className={permissionCardClass}>
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-1.5 font-medium text-ant-text text-sm">
              <span>{t("androidPermissions.permissions.root.title")}</span>
              <Tag color={rootAuthorized ? "success" : "warning"}>
                {t(`androidPermissions.rootStatus.${status.rootStatus}`)}
              </Tag>
            </div>
            <span className="text-ant-secondary text-xs leading-relaxed">
              {t("androidPermissions.permissions.root.description")}
            </span>
          </div>
          <Button
            className={permissionActionClass}
            disabled={rootAuthorized || busy}
            loading={activeAction === "root"}
            onClick={handleAuthorizeRootClick}
            shape={mobile ? "round" : "default"}
            size="small"
            type={rootAuthorized ? "default" : "primary"}
          >
            {rootAuthorized
              ? t("androidPermissions.actions.ready")
              : t("androidPermissions.actions.authorizeRoot")}
          </Button>
        </div>

        <div className={permissionCardClass}>
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-1.5 font-medium text-ant-text text-sm">
              <span>{t("androidPermissions.permissions.overlay.title")}</span>
              <Tag color={status.overlayGranted ? "success" : "warning"}>
                {status.overlayGranted
                  ? t("androidPermissions.status.enabled")
                  : t("androidPermissions.status.pending")}
              </Tag>
            </div>
            <span className="text-ant-secondary text-xs leading-relaxed">
              {t("androidPermissions.permissions.overlay.description")}
            </span>
          </div>
          <Button
            className={permissionActionClass}
            disabled={status.overlayGranted || busy}
            onClick={handleRequestOverlay}
            shape={mobile ? "round" : "default"}
            size="small"
            type={status.overlayGranted ? "default" : "primary"}
          >
            {status.overlayGranted
              ? t("androidPermissions.actions.ready")
              : t("androidPermissions.actions.openSettings")}
          </Button>
        </div>
      </section>

      {status.modeSelected ? (
        <section className="rounded-4 border border-ant-border-secondary bg-ant-container p-3.5">
          <div className="mb-2 font-semibold text-ant-secondary text-xs uppercase tracking-wide">
            {t("androidPermissions.sections.runtime")}
          </div>
          {status.mode === "full" ? (
            <>
              <RuntimeRow
                label={t("androidPermissions.runtime.capture")}
                running={status.clipboardMonitorRunning}
                t={t}
              />
              <RuntimeRow
                label={t("androidPermissions.runtime.gesture")}
                running={status.gestureMonitorRunning}
                t={t}
              />
            </>
          ) : (
            <RuntimeRow
              label={t("androidPermissions.runtime.foregroundCapture")}
              running={status.foregroundCaptureRunning}
              t={t}
            />
          )}
        </section>
      ) : null}

      <section className="flex flex-col gap-2.5">
        <span className="font-semibold text-ant-secondary text-xs uppercase tracking-wide">
          {t("androidPermissions.sections.recommended")}
        </span>

        <div className="flex items-center justify-between gap-3 rounded-4 border border-ant-border-secondary bg-ant-container p-3.5">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <span className="font-medium text-ant-text text-sm">
              {t("androidPermissions.keepAlive.title")}
            </span>
            <span className="text-ant-secondary text-xs leading-relaxed">
              {t("androidPermissions.keepAlive.description")}
            </span>
          </div>
          <Switch
            aria-label={t("androidPermissions.keepAlive.title")}
            checked={android.backgroundKeepAlive}
            disabled={busy}
            loading={activeAction === "keepAlive"}
            onChange={handleKeepAliveChange}
          />
        </div>

        <PermissionCard
          action={
            <Button
              disabled={status.storageGranted || busy}
              onClick={handleRequestStorage}
              shape={mobile ? "round" : "default"}
              size="small"
            >
              {status.storageGranted
                ? t("androidPermissions.actions.ready")
                : t("androidPermissions.actions.openSettings")}
            </Button>
          }
          description={t("androidPermissions.permissions.storage.description")}
          ready={status.storageGranted}
          title={t("androidPermissions.permissions.storage.title")}
        />

        <PermissionCard
          action={
            <Button
              disabled={status.batteryIgnored || busy}
              onClick={handleRequestBattery}
              shape={mobile ? "round" : "default"}
              size="small"
            >
              {status.batteryIgnored
                ? t("androidPermissions.actions.ready")
                : t("androidPermissions.actions.openSettings")}
            </Button>
          }
          description={t("androidPermissions.permissions.battery.description")}
          ready={status.batteryIgnored}
          title={t("androidPermissions.permissions.battery.title")}
        />

        <PermissionCard
          action={
            <Button
              disabled={status.notificationGranted || busy}
              onClick={handleRequestNotification}
              shape={mobile ? "round" : "default"}
              size="small"
            >
              {status.notificationGranted
                ? t("androidPermissions.actions.ready")
                : t("androidPermissions.actions.openSettings")}
            </Button>
          }
          description={t(
            "androidPermissions.permissions.notification.description",
          )}
          ready={status.notificationGranted}
          title={t("androidPermissions.permissions.notification.title")}
        />
      </section>
    </div>
  );

  if (isAndroid) {
    return (
      <MobilePageDrawer
        extra={
          <Button
            aria-label={t("androidPermissions.actions.refresh")}
            icon={<i className="i-lucide:refresh-cw size-4" />}
            onClick={handleRefresh}
            type="text"
          />
        }
        footer={modalFooter}
        onClose={handleCancel}
        open={open}
        title={t("androidPermissions.title")}
      >
        {permissionsBody}
      </MobilePageDrawer>
    );
  }

  return (
    <Modal
      centered
      closable={mobile}
      footer={modalFooter}
      onCancel={handleCancel}
      open={open}
      title={modalTitle}
      width={520}
    >
      {permissionsBody}
    </Modal>
  );
};

interface ModeCardProps {
  description: string;
  icon: string;
  selected: boolean;
  title: string;
}

const ModeCard: FC<ModeCardProps> = (props) => {
  const { description, icon, selected, title } = props;
  const { t } = useTranslation("common");

  return (
    <div
      className={cn(
        "rounded-4 border p-3.5",
        selected
          ? "border-ant-primary bg-ant-primary-bg"
          : "border-ant-border-secondary bg-ant-container",
      )}
    >
      <div className="flex items-center gap-2">
        <i
          aria-hidden="true"
          className={cn(icon, "text-ant-primary text-lg")}
        />
        <span className="font-medium text-ant-text">{title}</span>
        {selected && (
          <Tag className="m-0" color="blue">
            {t("androidPermissions.status.current")}
          </Tag>
        )}
      </div>
      <p className="mt-2 mb-0 text-ant-secondary text-xs leading-relaxed">
        {description}
      </p>
    </div>
  );
};

interface PermissionCardProps {
  action: ReactNode;
  description: string;
  ready: boolean;
  title: string;
}

const PermissionCard: FC<PermissionCardProps> = (props) => {
  const { action, description, ready, title } = props;
  const { t } = useTranslation("common");

  return (
    <div className="flex flex-col items-stretch gap-2 rounded-4 border border-ant-border-secondary bg-ant-container p-3.5 sm:flex-row sm:items-center sm:justify-between">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-1.5 font-medium text-ant-text">
          <span>{title}</span>
          <Tag color={ready ? "success" : "default"}>
            {ready
              ? t("androidPermissions.status.enabled")
              : t("androidPermissions.status.recommended")}
          </Tag>
        </div>
        <span className="text-ant-secondary text-xs">{description}</span>
      </div>
      <div className="self-end">{action}</div>
    </div>
  );
};

interface RuntimeRowProps {
  label: string;
  running: boolean;
  t: TFunction<"common">;
}

const RuntimeRow: FC<RuntimeRowProps> = (props) => {
  const { label, running, t } = props;

  return (
    <div className="flex items-center justify-between gap-3 py-1">
      <span className="text-ant-secondary">{label}</span>
      <Tag color={running ? "success" : "default"}>
        {running
          ? t("androidPermissions.status.running")
          : t("androidPermissions.status.stopped")}
      </Tag>
    </div>
  );
};
