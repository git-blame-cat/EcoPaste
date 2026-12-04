import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useMount, useUnmount } from "ahooks";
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
import { TAURI_EVENT } from "@/constants/events";
import { WINDOW_LABEL } from "@/constants/windows";
import { useTauriListen } from "@/hooks/useTauriListen";
import { useWindowReady } from "@/hooks/useWindowReady";
import { router } from "@/router";
import { isAndroid } from "@/utils/is";
import { log } from "@/utils/log";
import UpdateDesktopView from "./components/UpdateDesktopView";
import UpdateMobileView from "./components/UpdateMobileView";
import {
  formatBytes,
  parseReleaseNoteLines,
  resolveDescription,
  resolveProgressPercent,
  resolveReleaseNotesUrl,
  resolveStatusText,
  resolveUnknownError,
  type UpdateErrorPhase,
  type UpdateViewState,
  type WindowVisibilityPayload,
} from "./updateHelpers";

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

  const applyUpdateStatus = (status: AppUpdateStatus) => {
    setCurrentVersion(status.currentVersion);
    setUpdate(status.update);

    if (!status.update) {
      setState("latest");
      return;
    }

    if (status.update.downloaded) {
      setState("downloaded");
      return;
    }

    setState("available");
  };

  const checkUpdates = async () => {
    if (operationRef.current) return;

    operationRef.current = true;
    setState("checking");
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
      setState("error");
      setErrorMessage(resolveUnknownError(error));
    } finally {
      operationRef.current = false;
    }
  };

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
      setState("error");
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
    setState("downloading");
    setErrorPhase("updating");
    setErrorMessage("");
    setProgress({ downloaded: 0, progress: 0, total: null });

    try {
      const nextUpdate = await downloadUpdate(update.version);
      if (!nextUpdate || downloadCancelledRef.current) {
        setState("available");
        return;
      }

      setUpdate(nextUpdate);
      setState("downloaded");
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
      setState("error");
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
      setState("error");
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
      setState("latest");
    } catch (error) {
      log.warn("skip update failed", error);
      setState("error");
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
    setState("error");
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
    return (
      <UpdateMobileView
        currentVersion={currentVersion}
        description={description}
        errorMessage={errorMessage}
        onBack={handleMobileBack}
        onCancel={cancelUpdateProcess}
        onCheckAgain={checkUpdates}
        onClose={closeWindow}
        onDownload={downloadCurrentUpdate}
        onInstall={installCurrentUpdate}
        onOpenReleaseNotes={openReleaseNotes}
        onSkip={skipCurrentVersion}
        progressLabel={progressLabel}
        progressPercent={progressPercent}
        releaseNoteLines={releaseNoteLines}
        showProgress={showProgress}
        state={state}
        statusText={statusText}
        update={update}
      />
    );
  }

  return (
    <UpdateDesktopView
      description={description}
      errorMessage={errorMessage}
      onCancel={cancelUpdateProcess}
      onCheckAgain={checkUpdates}
      onClose={closeWindow}
      onDownload={downloadCurrentUpdate}
      onInstall={installCurrentUpdate}
      onOpenReleaseNotes={openReleaseNotes}
      onSkip={skipCurrentVersion}
      progressLabel={progressLabel}
      progressPercent={progressPercent}
      showProgress={showProgress}
      showReleaseNotesLink={showReleaseNotesLink}
      state={state}
      statusText={statusText}
    />
  );
};

export default Update;
