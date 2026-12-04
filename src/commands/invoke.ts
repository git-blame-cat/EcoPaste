import { invoke } from "@tauri-apps/api/core";
import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import { getMessageApi } from "@/utils/feedback";
import { isTauri } from "@/utils/is";
import { log } from "@/utils/log";
import {
  DEFAULT_MOCK_SETTINGS,
  MOCK_GROUPS,
  MOCK_PAGE,
} from "@/utils/mockData";

/**
 * Rust 端 `AppError` 序列化后的形状：`kind` 用于按变体分流，`message` 给用户看。
 */
export interface AppError {
  kind: string;
  message: string;
}

/**
 * 把任意 invoke reject 的值归一化成前端可展示的 `AppError`。
 */
export const toAppError = (error: unknown): AppError => {
  if (
    typeof error === "object" &&
    error !== null &&
    "kind" in error &&
    "message" in error
  ) {
    return error as AppError;
  }

  return { kind: "Unknown", message: String(error) };
};

/**
 * invoke 的通用包装：失败 → log + toast + rethrow。
 * `labelKey` 用于 toast 文案（"xxx 失败：message"）。
 */
export const call = async <T>(
  command: string,
  labelKey: string,
  args?: Record<string, unknown>,
  silent = false,
): Promise<T> => {
  if (!isTauri) {
    if (command === TAURI_COMMAND.GET_SETTINGS) {
      return DEFAULT_MOCK_SETTINGS as unknown as T;
    }

    if (command === TAURI_COMMAND.LIST_CLIPBOARD_ITEMS) {
      return MOCK_PAGE as unknown as T;
    }

    if (command === TAURI_COMMAND.GET_CLIPBOARD_ITEM) {
      const id = typeof args?.id === "string" ? args.id : "";
      const found = MOCK_PAGE.list.find((item) => {
        return item.id === id;
      });

      return (found ?? null) as unknown as T;
    }

    if (command === TAURI_COMMAND.GET_CLIPBOARD_ITEM_INDEX) {
      const id = typeof args?.id === "string" ? args.id : "";
      const index = MOCK_PAGE.list.findIndex((item) => {
        return item.id === id;
      });

      return (index >= 0 ? index : null) as unknown as T;
    }

    if (command === TAURI_COMMAND.LIST_CLIPBOARD_GROUPS) {
      return MOCK_GROUPS as unknown as T;
    }

    return void 0 as unknown as T;
  }

  try {
    return await invoke<T>(command, args);
  } catch (error) {
    const appError = toAppError(error);

    log.error(`invoke ${command} failed`, appError);
    if (!silent) {
      getMessageApi().error(
        i18n.t("commands:error", {
          label: i18n.t(labelKey),
          message: appError.message,
        }),
      );
    }

    throw appError;
  }
};

/**
 * 静默 invoke 包装：用于内部补发、窗口生命周期和右键菜单等不弹 toast 的信号命令，失败只记日志并返回兜底值。
 */
export const callLogged = async <T>(
  command: string,
  errorMessage: string,
  fallback: T,
  args?: Record<string, unknown>,
): Promise<T> => {
  try {
    return args === void 0
      ? await invoke<T>(command)
      : await invoke<T>(command, args);
  } catch (error) {
    log.error(errorMessage, toAppError(error));

    return fallback;
  }
};

/**
 * 无返回值的静默 invoke 包装：失败只记日志，不弹 toast。
 */
export const callLoggedVoid = async (
  command: string,
  errorMessage: string,
  args?: Record<string, unknown>,
): Promise<void> => {
  try {
    if (args === void 0) {
      await invoke<void>(command);
    } else {
      await invoke<void>(command, args);
    }
  } catch (error) {
    log.error(errorMessage, toAppError(error));
  }
};

/**
 * 命令层 toast 使用的轻量字节格式化，避免偏好页工具反向依赖命令入口。
 */
export const formatCommandBytes = (bytes: number) => {
  if (bytes < 1024) return `${bytes} B`;

  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unitIndex = 0;

  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }

  return `${value.toFixed(value >= 10 ? 1 : 2)} ${units[unitIndex]}`;
};
