import { Button, Progress } from "antd";
import type { FC } from "react";
import { useTranslation } from "react-i18next";
import type { UpdateMetadata } from "@/commands";
import MobilePageShell from "@/components/MobilePageShell";
import { cn } from "@/utils/cn";
import {
  formatVersionTag,
  resolveMobileStatusBadge,
  type UpdateViewState,
} from "../updateHelpers";

interface UpdateMobileViewProps {
  currentVersion: string;
  description: string;
  errorMessage: string;
  onBack: () => void;
  onCancel: () => Promise<void>;
  onCheckAgain: () => Promise<void>;
  onClose: () => Promise<void>;
  onDownload: () => Promise<void>;
  onInstall: () => Promise<void>;
  onOpenReleaseNotes: () => Promise<void>;
  onSkip: () => Promise<void>;
  progressLabel: string;
  progressPercent: number;
  releaseNoteLines: Array<{ id: string; text: string }>;
  showProgress: boolean;
  state: UpdateViewState;
  statusText: string;
  update: UpdateMetadata | null;
}

/** 渲染 Android 端应用内更新页。 */
const UpdateMobileView: FC<UpdateMobileViewProps> = (props) => {
  const {
    currentVersion,
    description,
    errorMessage,
    onBack,
    onCancel,
    onCheckAgain,
    onClose,
    onDownload,
    onInstall,
    onOpenReleaseNotes,
    onSkip,
    progressLabel,
    progressPercent,
    releaseNoteLines,
    showProgress,
    state,
    statusText,
    update,
  } = props;

  const { t } = useTranslation(["update", "common"]);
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
            onClick={onCheckAgain}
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
                onClick={onDownload}
                shape="round"
                size="large"
                type="primary"
              >
                {t("update:actions.download")}
              </Button>
              <div className="grid grid-cols-2 gap-2.5">
                <Button block onClick={onSkip} shape="round">
                  {t("update:actions.skip")}
                </Button>
                <Button block onClick={onClose} shape="round">
                  {t("update:actions.later")}
                </Button>
              </div>
            </>
          ) : null}

          {state === "downloaded" ? (
            <>
              <Button
                block
                onClick={onInstall}
                shape="round"
                size="large"
                type="primary"
              >
                {t("update:actions.openInstaller")}
              </Button>
              <div className="grid grid-cols-2 gap-2.5">
                <Button block onClick={onSkip} shape="round">
                  {t("update:actions.skip")}
                </Button>
                <Button block onClick={onClose} shape="round">
                  {t("update:actions.later")}
                </Button>
              </div>
            </>
          ) : null}

          {state === "checking" || state === "downloading" ? (
            <Button block onClick={onCancel} shape="round" size="large">
              {t("update:actions.cancel")}
            </Button>
          ) : null}

          {state === "idle" ? (
            <Button
              block
              onClick={onCheckAgain}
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
                onClick={onClose}
                shape="round"
                size="large"
                type="primary"
              >
                {t("update:actions.ok")}
              </Button>
              <Button block onClick={onCheckAgain} shape="round">
                {t("update:actions.checkAgain")}
              </Button>
            </>
          ) : null}
        </div>
      }
      onBack={onBack}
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
              onClick={onOpenReleaseNotes}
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
};

export default UpdateMobileView;
