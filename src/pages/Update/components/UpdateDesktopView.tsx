import { Button, Progress } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import { isAndroid } from "@/utils/is";
import type { UpdateViewState } from "../updateHelpers";

interface UpdateDesktopViewProps {
  description: string;
  errorMessage: string;
  onCancel: () => Promise<void>;
  onCheckAgain: () => Promise<void>;
  onClose: () => Promise<void>;
  onDownload: () => Promise<void>;
  onInstall: () => Promise<void>;
  onOpenReleaseNotes: () => Promise<void>;
  onSkip: () => Promise<void>;
  progressLabel: string;
  progressPercent: number;
  showProgress: boolean;
  showReleaseNotesLink: boolean;
  state: UpdateViewState;
  statusText: string;
}

/** 渲染桌面端独立更新窗口内容。 */
const UpdateDesktopView: FC<UpdateDesktopViewProps> = (props) => {
  const {
    description,
    errorMessage,
    onCancel,
    onCheckAgain,
    onClose,
    onDownload,
    onInstall,
    onOpenReleaseNotes,
    onSkip,
    progressLabel,
    progressPercent,
    showProgress,
    showReleaseNotesLink,
    state,
    statusText,
  } = props;

  const { t } = useTranslation(["update", "common"]);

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
                  onClick={onOpenReleaseNotes}
                  type="link"
                >
                  {t("update:actions.releaseNotes")}
                </Button>
                <Button
                  className="h-auto p-0 text-sm"
                  onClick={onCheckAgain}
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
            <Button onClick={onSkip} shape="round">
              {t("update:actions.skip")}
            </Button>
          ) : null}

          <span className="mr-auto" />

          {state === "available" || (isAndroid && state === "downloaded") ? (
            <Button onClick={onClose} shape="round">
              {t("update:actions.later")}
            </Button>
          ) : null}

          {state === "checking" || state === "downloading" ? (
            <Button onClick={onCancel} shape="round">
              {t("update:actions.cancel")}
            </Button>
          ) : null}

          {state === "idle" || state === "latest" || state === "error" ? (
            <Button onClick={onCheckAgain} shape="round">
              {t("update:actions.checkAgain")}
            </Button>
          ) : null}

          {state === "latest" || state === "error" ? (
            <Button onClick={onClose} shape="round" type="primary">
              {t("update:actions.ok")}
            </Button>
          ) : null}

          {state === "available" ? (
            <Button onClick={onDownload} shape="round" type="primary">
              {t("update:actions.download")}
            </Button>
          ) : null}

          {state === "downloaded" ? (
            <Button onClick={onInstall} shape="round" type="primary">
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

export default UpdateDesktopView;
