import type { useTranslation } from "react-i18next";
import type { UpdateMetadata } from "@/commands";
import { UPDATE_RELEASES_URL } from "@/constants/urls";
import { isAndroid } from "@/utils/is";

export type UpdateViewState =
  | "idle"
  | "checking"
  | "available"
  | "latest"
  | "downloading"
  | "downloaded"
  | "error";

export type UpdateErrorPhase = "checking" | "updating";

export interface WindowVisibilityPayload {
  label: string;
  visible: boolean;
}

const PROGRESS_INDETERMINATE_PERCENT = 82;

type UpdateTranslator = ReturnType<
  typeof useTranslation<["update", "common"]>
>["t"];

export function resolveStatusText(
  t: UpdateTranslator,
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

export function resolveDescription(
  t: UpdateTranslator,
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

export function resolveProgressPercent(
  state: UpdateViewState,
  progress: number | null,
) {
  if (state === "checking") return PROGRESS_INDETERMINATE_PERCENT;
  if (state !== "downloading") return 0;
  if (progress === null) return 12;

  return Math.round(progress * 100);
}

export function resolveReleaseNotesUrl(version: string) {
  const tag = formatVersionTag(version);

  return `${UPDATE_RELEASES_URL}/tag/${tag}`;
}

export function formatVersionTag(version: string) {
  return version.startsWith("v") ? version : `v${version}`;
}

/**
 * 解析发布说明正文为适合移动端列表展示的精简条目。
 */
export function parseReleaseNoteLines(body: string | null | undefined) {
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

export function resolveMobileStatusBadge(state: UpdateViewState) {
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

export function formatBytes(value: number) {
  if (value < 1024) return `${value} B`;

  const kb = value / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;

  return `${(kb / 1024).toFixed(1)} MB`;
}

export function resolveUnknownError(error: unknown) {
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
