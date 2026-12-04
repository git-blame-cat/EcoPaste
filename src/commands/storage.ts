import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import type {
  ChangeStorageLocationResult,
  CleanCacheResult,
  PreferenceDirectoryTarget,
  StorageLocation,
  StorageUsage,
} from "@/types/storage";
import { getMessageApi } from "@/utils/feedback";
import { call, formatCommandBytes } from "./invoke";

/**
 * 统计本地数据库、资源缓存与设置文件的占用。
 */
export const getStorageUsage = () => {
  return call<StorageUsage>(
    TAURI_COMMAND.GET_STORAGE_USAGE,
    "commands:labels.loadStorageUsage",
  );
};

/**
 * 读取当前真实数据目录位置。
 */
export const getStorageLocation = () => {
  return call<StorageLocation>(
    TAURI_COMMAND.GET_STORAGE_LOCATION,
    "commands:labels.loadStorageLocation",
  );
};

/**
 * 将数据迁移到用户选择的父目录下，并热切换运行时数据根。
 */
export const changeStorageLocation = async (targetParentDir: string) => {
  const result = await call<ChangeStorageLocationResult>(
    TAURI_COMMAND.CHANGE_STORAGE_LOCATION,
    "commands:labels.changeStorageLocation",
    { targetParentDir },
  );

  getMessageApi().success(i18n.t("commands:messages.storageLocationChanged"));

  return result;
};

/**
 * 将数据迁回默认目录，并热切换运行时数据根。
 */
export const resetStorageLocation = async () => {
  const result = await call<ChangeStorageLocationResult>(
    TAURI_COMMAND.RESET_STORAGE_LOCATION,
    "commands:labels.resetStorageLocation",
  );

  getMessageApi().success(i18n.t("commands:messages.storageLocationReset"));

  return result;
};

/**
 * 清理不再被历史记录或资源索引引用的本地资源缓存。
 */
export const cleanResourceCache = async () => {
  const result = await call<CleanCacheResult>(
    TAURI_COMMAND.CLEAN_RESOURCE_CACHE,
    "commands:labels.cleanCache",
  );

  const messageKey =
    result.removedFiles === 0 && result.removedBytes === 0
      ? "commands:messages.cacheAlreadyClean"
      : "commands:messages.cacheCleaned";

  getMessageApi().success(
    i18n.t(messageKey, {
      count: result.removedFiles,
      size: formatCommandBytes(result.removedBytes),
    }),
  );

  return result;
};

/**
 * 打开偏好页固定本地目录：数据目录或日志目录。
 */
export const openPreferenceDirectory = (target: PreferenceDirectoryTarget) => {
  return call<void>(
    TAURI_COMMAND.OPEN_PREFERENCE_DIRECTORY,
    "commands:labels.openDirectory",
    {
      target,
    },
  );
};
