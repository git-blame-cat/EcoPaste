import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useMount, useUnmount } from "ahooks";
import { Button, Progress } from "antd";
import type { FC } from "react";
import { useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  type AppUpdateStatus,
  cancelUpdateDownload,
  checkForUpdates,
  downloadUpdate,
  getUpdateStatus,
  hideWindow,
  installUpdate,
  openExternalUrl,
  skipUpdateVersion,
  type UpdateDownloadProgress,
  type UpdateMetadata,
} from "@/commands";
import MobilePageShell from "@/components/MobilePageShell";
import { TAURI_EVENT } from "@/constants/events";
import { UPDATE_RELEASES_URL } from "@/constants/urls";
import { WINDOW_LABEL } from "@/constants/windows";
import { useTauriListen } from "@/hooks/useTauriListen";
import { useWindowReady } from "@/hooks/useWindowReady";
import { router } from "@/router";
import { cn } from "@/utils/cn";
import { isAndroid } from "@/utils/is";
import { log } from "@/utils/log";

type UpdateViewState =
  | "idle"
  | "checking"
  | "available"
  | "latest"
  | "downloading"
  | "downloaded"
  | "error";

type UpdateErrorPhase = "checking" | "updating";

interface WindowVisibilityPayload {
  label: string;
  visible: boolean;
}

const PROGRESS_INDETERMINATE_PERCENT = 82;

/**
 * 独立软件更新窗口。Rust updater 负责检查、签名校验和安装，React 只渲染状态。
 */
const Update: FC = () => {
  useWindowReady();
  const { t } = useTranslation(["update", "common"]);
  const [state, setState] = useState<UpdateViewState>("idle");
  const [currentVersion, setCurrentVersion] = useState("");
  const [update, setUpdate] = useState<UpdateMetadata | null>(null);
  const [progress, setProgress] = useState<UpdateDownloadProgress>({
    downloaded: 0,
    progress: null,
    total: null,
  });
  const operationRef = useRef(false);
  const downloadCancelledRef = useRef(false);
  const stateRef = useRef<UpdateViewState>(state);
  stateRef.current = state;
  const [errorPhase, setErrorPhase] = useState<UpdateErrorPhase>("checking");
  const [errorMessage, setErrorMessage] = useState("");
  const statusText = resolveStatusText(t, state, errorPhase);
  const description = resolveDescription(
    t,
    state,
    currentVersion,
    update,
    errorPhase,
  );
  const progressPercent = resolveProgressPercent(state, progress.progress);
  const showReleaseNotesLink =
    update !== null && (state === "available" || state === "downloaded");
  const showProgress = state === "checking" || state === "downloading";

  const progressLabel = useMemo(() => {
    if (state !== "downloading") return "";
    if (!progress.total) return "";

    return `${formatBytes(progress.downloaded)} / ${formatBytes(progress.total)}`;
  }, [progress.downloaded, progress.total, state]);

  const checkUpdates = async () => {
    if (operationRef.current) return;

    operationRef.current = true;
    setUpdateState("checking");
    setErrorPhase("checking");
    setErrorMessage("");
    setUpdate(null);
    setProgress({ downloaded: 0, progress: null, total: null });

    try {
      const status = await checkForUpdates();
      applyUpdateStatus(status);
    } catch (error) {
      log.warn("check for updates failed", error);
      setErrorPhase("checking");
      setUpdateState("error");
      setErrorMessage(resolveUnknownError(error));
    } finally {
      operationRef.current = false;
    }
  };

  /**
   * 重新展示时恢复 Rust 中的更新状态，避免清空已下载包或重复启动下载。
   */
  const restoreUpdateStatus = async () => {
    if (operationRef.current) return;

    operationRef.current = true;

    try {
      const status = await getUpdateStatus();
      setCurrentVersion(status.currentVersion);

      if (status.update) {
        applyUpdateStatus(status);
        return;
      }
    } catch (error) {
      log.warn("restore update status failed", error);
      setErrorPhase("checking");
      setUpdateState("error");
      setErrorMessage(resolveUnknownError(error));
      return;
    } finally {
      operationRef.current = false;
    }

    await checkUpdates();
  };

  const downloadCurrentUpdate = async () => {
    if (!update || operationRef.current) return;

    operationRef.current = true;
    downloadCancelledRef.current = false;
    setUpdateState("downloading");
    setErrorPhase("updating");
    setErrorMessage("");
    setProgress({ downloaded: 0, progress: 0, total: null });

    try {
      const nextUpdate = await downloadUpdate(update.version);
      if (!nextUpdate || downloadCancelledRef.current) {
        setUpdateState("available");
        return;
      }

      setUpdate(nextUpdate);
      setUpdateState("downloaded");
      setProgress({
        downloaded: progress.total ?? progress.downloaded,
        progress: 1,
        total: progress.total,
      });

      if (isAndroid) {
        await installUpdate(nextUpdate.version);
      }
    } catch (error) {
      if (downloadCancelledRef.current) {
        return;
      }
      log.warn("download update failed", error);
      setErrorPhase("updating");
      setUpdateState("error");
      setErrorMessage(resolveUnknownError(error));
    } finally {
      operationRef.current = false;
    }
  };

  const installCurrentUpdate = async () => {
    if (!update || operationRef.current) return;

    operationRef.current = true;
    try {
      await installUpdate(update.version);
    } catch (error) {
      log.warn("install update failed", error);
      setErrorPhase("updating");
      setUpdateState("error");
      setErrorMessage(resolveUnknownError(error));
    } finally {
      operationRef.current = false;
    }
  };

  const skipCurrentVersion = async () => {
    if (!update || operationRef.current) return;

    operationRef.current = true;

    try {
      const status = await skipUpdateVersion(update.version);
      setUpdate(status.update);
      setUpdateState("latest");
    } catch (error) {
      log.warn("skip update failed", error);
      setUpdateState("error");
      setErrorMessage(resolveUnknownError(error));
    } finally {
      operationRef.current = false;
    }
  };

  const closeWindow = async () => {
    if (isAndroid) {
      await router.navigate(-1);
      return;
    }

    await hideWindow(getCurrentWebviewWindow().label);
  };

  /**
   * 取消当前检查或下载操作；Android 下载中会同步中止后台 APK 拉取。
   */
  const cancelUpdateProcess = async () => {
    if (isAndroid && stateRef.current === "downloading") {
      downloadCancelledRef.current = true;
      try {
        await cancelUpdateDownload();
      } catch (error) {
        log.warn("cancel Android update download failed", error);
      }
    }

    await closeWindow();
  };

  const openReleaseNotes = async () => {
    if (!update) return;

    try {
      await openExternalUrl(resolveReleaseNotesUrl(update.version));
    } catch (error) {
      log.warn("open update release notes failed", error);
    }
  };

  const setUpdateState = (nextState: UpdateViewState) => {
    setState(nextState);
  };

  /**
   * 同步 Rust 更新状态，确保缓存下载完成后仍显示安装入口。
   */
  const applyUpdateStatus = (status: AppUpdateStatus) => {
    setCurrentVersion(status.currentVersion);
    setUpdate(status.update);

    if (!status.update) {
      setUpdateState("latest");
      return;
    }

    if (status.update.downloaded) {
      setUpdateState("downloaded");
      return;
    }

    setUpdateState("available");
  };

  useMount(async () => {
    await restoreUpdateStatus();
  });

  useUnmount(() => {
    if (
      isAndroid &&
      stateRef.current === "downloading" &&
      !downloadCancelledRef.current
    ) {
      downloadCancelledRef.current = true;
      void cancelUpdateDownload();
    }
  });

  useTauriListen<WindowVisibilityPayload>(
    TAURI_EVENT.WINDOW_VISIBILITY,
    (event) => {
      if (event.payload.label !== WINDOW_LABEL.UPDATE) return;
      if (!event.payload.visible) return;

      void restoreUpdateStatus();
    },
  );

  useTauriListen<UpdateDownloadProgress>(
    TAURI_EVENT.UPDATE_PROGRESS,
    (event) => {
      setProgress(event.payload);
    },
  );

  useTauriListen<AppUpdateStatus>(TAURI_EVENT.UPDATE_STATUS, (event) => {
    applyUpdateStatus(event.payload);
  });

  useTauriListen<string>(TAURI_EVENT.UPDATE_ERROR, (event) => {
    setErrorPhase("updating");
    setUpdateState("error");
    setErrorMessage(event.payload);
  });

  const handleMobileBack = () => {
    if (stateRef.current === "downloading") {
      void cancelUpdateProcess();
      return;
    }

    void closeWindow();
  };

  const releaseNoteLines = useMemo(() => {
    return parseReleaseNoteLines(update?.body);
  }, [update?.body]);

  if (isAndroid) {
    const canCheckAgain = state !== "checking" && state !== "downloading";
    const statusBadge = resolveMobileStatusBadge(state);
    const releaseNotesHeading = t("update:releaseNotes.title").replace(
      /[:：]\s*$/,
      "",
    );

    return (
      <MobilePageShell
        bindAndroidBack
        contentClassName="space-y-3.5"
        extra={
          canCheckAgain ? (
            <Button
              aria-label={t("update:actions.checkAgain")}
              icon={<i className="i-lucide:refresh-cw size-4" />}
              onClick={checkUpdates}
              type="text"
            />
          ) : null
        }
        footer={
          <div className="space-y-2.5">
            {state === "available" ? (
              <>
                <Button
                  block
                  onClick={downloadCurrentUpdate}
                  shape="round"
                  size="large"
                  type="primary"
                >
                  {t("update:actions.download")}
                </Button>
                <div className="grid grid-cols-2 gap-2.5">
                  <Button block onClick={skipCurrentVersion} shape="round">
                    {t("update:actions.skip")}
                  </Button>
                  <Button block onClick={closeWindow} shape="round">
                    {t("update:actions.later")}
                  </Button>
                </div>
              </>
            ) : null}

            {state === "downloaded" ? (
              <>
                <Button
                  block
                  onClick={installCurrentUpdate}
                  shape="round"
                  size="large"
                  type="primary"
                >
                  {t("update:actions.openInstaller")}
                </Button>
                <div className="grid grid-cols-2 gap-2.5">
                  <Button block onClick={skipCurrentVersion} shape="round">
                    {t("update:actions.skip")}
                  </Button>
                  <Button block onClick={closeWindow} shape="round">
                    {t("update:actions.later")}
                  </Button>
                </div>
              </>
            ) : null}

            {state === "checking" || state === "downloading" ? (
              <Button
                block
                onClick={cancelUpdateProcess}
                shape="round"
                size="large"
              >
                {t("update:actions.cancel")}
              </Button>
            ) : null}

            {state === "idle" ? (
              <Button
                block
                onClick={checkUpdates}
                shape="round"
                size="large"
                type="primary"
              >
                {t("update:actions.checkAgain")}
              </Button>
            ) : null}

            {state === "latest" || state === "error" ? (
              <>
                <Button
                  block
                  onClick={closeWindow}
                  shape="round"
                  size="large"
                  type="primary"
                >
                  {t("update:actions.ok")}
                </Button>
                <Button block onClick={checkUpdates} shape="round">
                  {t("update:actions.checkAgain")}
                </Button>
              </>
            ) : null}
          </div>
        }
        onBack={handleMobileBack}
        title={t("update:title.idle")}
      >
        <section className="rounded-4 border border-ant-border-secondary bg-ant-container p-5 text-center">
          <div className="relative mx-auto inline-flex">
            <img
              alt=""
              className="size-15 shrink-0 rounded-4 border border-ant-border-secondary bg-ant-fill-quaternary object-contain p-1.5 shadow-sm"
              src="/logo.png"
            />
            {statusBadge ? (
              <span
                className={cn(
                  "absolute -right-1 -bottom-1 flex size-6 items-center justify-center rounded-full border-2 border-ant-container shadow-sm",
                  statusBadge.className,
                )}
              >
                <i className={cn("size-3.5", statusBadge.icon)} />
              </span>
            ) : null}
          </div>

          <h1 className="m-0 mt-3.5 font-semibold text-ant-text text-lg leading-snug">
            {statusText}
          </h1>

          {currentVersion || update ? (
            <div className="mt-2 inline-flex flex-wrap items-center justify-center gap-1.5 rounded-full bg-ant-fill-quaternary px-3 py-1 font-mono text-xs">
              {currentVersion ? (
                <span className="text-ant-secondary">
                  {formatVersionTag(currentVersion)}
                </span>
              ) : null}
              {currentVersion && update ? (
                <i className="i-lucide:arrow-right size-3 text-ant-tertiary" />
              ) : null}
              {update ? (
                <span className="font-semibold text-ant-primary">
                  {formatVersionTag(update.version)}
                </span>
              ) : null}
            </div>
          ) : null}

          <p className="m-0 mt-3 break-words text-ant-secondary text-sm leading-relaxed">
            {description}
          </p>

          {showProgress ? (
            <div className="mt-4 text-left">
              <Progress
                percent={progressPercent}
                showInfo={false}
                size={["100%", 8]}
                status={state === "checking" ? "active" : "normal"}
              />
              {state === "downloading" ? (
                <div className="mt-1.5 flex items-center justify-between gap-2 text-ant-secondary text-xs">
                  <span>{progressLabel}</span>
                  <span className="font-mono">{progressPercent}%</span>
                </div>
              ) : null}
            </div>
          ) : null}

          {state === "error" && errorMessage ? (
            <div className="mt-3.5 break-words rounded-3 border border-ant-error-border bg-ant-error-bg px-3.5 py-2.5 text-left text-ant-error text-xs leading-relaxed">
              {errorMessage}
            </div>
          ) : null}
        </section>

        {update ? (
          <section className="rounded-4 border border-ant-border-secondary bg-ant-container p-4">
            <div className="flex items-center justify-between gap-2 border-ant-border-secondary border-b pb-2.5">
              <span className="font-semibold text-ant-text text-sm">
                {releaseNotesHeading}
              </span>
              <Button
                className="h-auto p-0 text-xs"
                icon={<i className="i-lucide:external-link size-3.5" />}
                iconPlacement="end"
                onClick={openReleaseNotes}
                type="link"
              >
                {t("update:actions.releaseNotes")}
              </Button>
            </div>

            {releaseNoteLines.length > 0 ? (
              <ul className="m-0 mt-3 list-none space-y-2 p-0">
                {releaseNoteLines.map((entry) => {
                  return (
                    <li
                      className="flex items-start gap-2 text-ant-secondary text-sm leading-relaxed"
                      key={entry.id}
                    >
                      <span className="mt-2 size-1.5 shrink-0 rounded-full bg-ant-primary" />
                      <span className="min-w-0 flex-1 break-words">
                        {entry.text}
                      </span>
                    </li>
                  );
                })}
              </ul>
            ) : (
              <p className="m-0 mt-3 text-ant-secondary text-sm leading-relaxed">
                {t("update:releaseNotes.empty")}
              </p>
            )}
          </section>
        ) : null}
      </MobilePageShell>
    );
  }

  return (
    <div className="relative flex h-screen overflow-x-hidden bg-ant-container text-ant-text">
      <div className="absolute inset-x-0 top-0 h-10" data-tauri-drag-region />
      <main className="flex min-h-0 min-w-0 flex-1 flex-col px-7 pt-12 pb-5">
        <div className="grid min-h-0 grid-cols-[4.5rem_minmax(0,1fr)] gap-5">
          <div className="flex justify-center">
            <img
              alt=""
              className="size-14 shrink-0 rounded-3 object-contain shadow-sm"
              src="/logo.png"
            />
          </div>

          <div className="min-w-0">
            <h1 className="m-0 font-semibold text-ant-text text-base leading-snug">
              {statusText}
            </h1>
            <p className="mt-2 mb-0 text-ant-secondary text-sm leading-5">
              {description}
            </p>

            {showReleaseNotesLink ? (
              <div className="mt-1 flex items-center gap-3">
                <Button
                  className="h-auto p-0 text-sm"
                  onClick={openReleaseNotes}
                  type="link"
                >
                  {t("update:actions.releaseNotes")}
                </Button>
                <Button
                  className="h-auto p-0 text-sm"
                  onClick={checkUpdates}
                  type="link"
                >
                  {t("update:actions.checkAgain")}
                </Button>
              </div>
            ) : null}

            {state === "error" && errorMessage ? (
              <p className="mt-2 mb-0 text-ant-error text-sm leading-5">
                {errorMessage}
              </p>
            ) : null}

            {showProgress ? (
              <div className="mt-4">
                <Progress
                  percent={progressPercent}
                  showInfo={false}
                  size={["100%", 10]}
                  status={state === "checking" ? "active" : "normal"}
                />
                {progressLabel ? (
                  <p className="mt-2 mb-0 text-ant-secondary text-xs">
                    {progressLabel}
                  </p>
                ) : null}
              </div>
            ) : null}
          </div>
        </div>

        <footer className="mt-auto flex shrink-0 items-center gap-3 pt-4">
          {state === "available" || (isAndroid && state === "downloaded") ? (
            <Button onClick={skipCurrentVersion} shape="round">
              {t("update:actions.skip")}
            </Button>
          ) : null}

          <span className="mr-auto" />

          {state === "available" || (isAndroid && state === "downloaded") ? (
            <Button onClick={closeWindow} shape="round">
              {t("update:actions.later")}
            </Button>
          ) : null}

          {state === "checking" || state === "downloading" ? (
            <Button onClick={cancelUpdateProcess} shape="round">
              {t("update:actions.cancel")}
            </Button>
          ) : null}

          {state === "idle" || state === "latest" || state === "error" ? (
            <Button onClick={checkUpdates} shape="round">
              {t("update:actions.checkAgain")}
            </Button>
          ) : null}

          {state === "latest" || state === "error" ? (
            <Button onClick={closeWindow} shape="round" type="primary">
              {t("update:actions.ok")}
            </Button>
          ) : null}

          {state === "available" ? (
            <Button
              onClick={downloadCurrentUpdate}
              shape="round"
              type="primary"
            >
              {t("update:actions.download")}
            </Button>
          ) : null}

          {state === "downloaded" ? (
            <Button onClick={installCurrentUpdate} shape="round" type="primary">
              {t(
                isAndroid
                  ? "update:actions.openInstaller"
                  : "update:actions.install",
              )}
            </Button>
          ) : null}
        </footer>
      </main>
    </div>
  );
};

function resolveStatusText(
  t: ReturnType<typeof useTranslation<["update", "common"]>>["t"],
  state: UpdateViewState,
  errorPhase: UpdateErrorPhase,
) {
  if (state === "error") {
    return t(
      errorPhase === "checking"
        ? "update:status.checkError"
        : "update:status.updateError",
    );
  }

  return t(`update:status.${state}`);
}

function resolveDescription(
  t: ReturnType<typeof useTranslation<["update", "common"]>>["t"],
  state: UpdateViewState,
  currentVersion: string,
  update: UpdateMetadata | null,
  errorPhase: UpdateErrorPhase,
) {
  if (state === "available" && update) {
    return t("update:description.available", {
      currentVersion,
      version: update.version,
    });
  }

  if (state === "checking") return t("update:description.checking");
  if (state === "downloading") {
    return t("update:description.downloading", {
      version: update?.version ?? "",
    });
  }
  if (state === "downloaded") {
    return t(
      isAndroid
        ? "update:description.downloadedAndroid"
        : "update:description.downloaded",
    );
  }
  if (state === "error") {
    return t(
      errorPhase === "checking"
        ? "update:description.checkError"
        : "update:description.updateError",
    );
  }
  if (state === "latest") {
    return t("update:description.latest", { currentVersion });
  }

  return t("update:description.idle");
}

function resolveProgressPercent(
  state: UpdateViewState,
  progress: number | null,
) {
  if (state === "checking") return PROGRESS_INDETERMINATE_PERCENT;
  if (state !== "downloading") return 0;
  if (progress === null) return 12;

  return Math.round(progress * 100);
}

function resolveReleaseNotesUrl(version: string) {
  const tag = version.startsWith("v") ? version : `v${version}`;

  return `${UPDATE_RELEASES_URL}/tag/${tag}`;
}

function formatVersionTag(version: string) {
  return version.startsWith("v") ? version : `v${version}`;
}

/**
 * 解析发布说明正文为适合移动端列表展示的精简条目。
 */
function parseReleaseNoteLines(body: string | null | undefined) {
  if (!body) return [];

  const result: Array<{ id: string; text: string }> = [];
  const occurrences = new Map<string, number>();

  for (const rawLine of body.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (!trimmed) continue;
    if (/^#+\s*/.test(trimmed)) continue;

    const cleaned = trimmed.replace(/^[-*•]\s+/, "").trim();
    if (!cleaned) continue;

    const count = (occurrences.get(cleaned) ?? 0) + 1;
    occurrences.set(cleaned, count);
    result.push({
      id: count === 1 ? cleaned : `${cleaned}#${count}`,
      text: cleaned,
    });
  }

  return result;
}

function resolveMobileStatusBadge(state: UpdateViewState) {
  if (state === "downloaded" || state === "latest") {
    return {
      className: "bg-ant-success text-ant-light-solid",
      icon: "i-lucide:check",
    };
  }

  if (state === "checking") {
    return {
      className: "bg-ant-primary text-ant-light-solid",
      icon: "i-lucide:loader-2 animate-spin",
    };
  }

  if (state === "available" || state === "downloading") {
    return {
      className: "bg-ant-primary text-ant-light-solid",
      icon: "i-lucide:download",
    };
  }

  if (state === "error") {
    return {
      className: "bg-ant-error text-ant-light-solid",
      icon: "i-lucide:alert-circle",
    };
  }

  return null;
}

function formatBytes(value: number) {
  if (value < 1024) return `${value} B`;

  const kb = value / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;

  return `${(kb / 1024).toFixed(1)} MB`;
}

function resolveUnknownError(error: unknown) {
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    typeof error.message === "string"
  ) {
    return error.message;
  }

  return String(error);
}

export default Update;
