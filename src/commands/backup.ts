import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import type {
  BackupContainerMode,
  BackupReceivedPayload,
  ExportHistoryBackupOptions,
  ExportHistoryBackupResult,
  ImportHistoryBackupInput,
  ImportHistoryBackupOptions,
  ImportHistoryBackupResult,
  InspectHistoryBackupInput,
} from "@/types/backup";
import { getMessageApi } from "@/utils/feedback";
import { call, callLogged, formatCommandBytes } from "./invoke";

/**
 * 导出历史数据库、资源和设置为 `.ecopastebak` 备份包。
 */
export const exportHistoryBackup = async (
  targetPath: string,
  options: ExportHistoryBackupOptions,
) => {
  const result = await call<ExportHistoryBackupResult>(
    TAURI_COMMAND.EXPORT_HISTORY_BACKUP,
    "commands:labels.exportBackup",
    {
      options,
      targetPath,
    },
  );

  getMessageApi().success(
    i18n.t("commands:messages.backupExported", {
      count: result.itemCount,
      size: formatCommandBytes(result.totalBytes),
    }),
  );

  return result;
};

/**
 * 识别 `.ecopastebak` 文件并广播给偏好页导入接收壳。
 */
export const inspectHistoryBackup = (input: InspectHistoryBackupInput) => {
  return call<BackupContainerMode>(
    TAURI_COMMAND.INSPECT_HISTORY_BACKUP,
    "commands:labels.inspectBackup",
    { input },
  );
};

/**
 * 取走偏好窗口重建前 Rust 暂存的备份接收事件，供重建后首屏补发。
 * 偏好窗口空闲销毁后再触发备份打开时，事件无法 push 给尚未挂载的前端，改由此主动拉取。
 * 失败不弹 toast：属内部补发信号，失败只记日志。
 */
export const takePendingBackup = async () => {
  return callLogged<BackupReceivedPayload | null>(
    TAURI_COMMAND.TAKE_PENDING_BACKUP,
    "take pending backup failed",
    null,
  );
};

/**
 * 从 `.ecopastebak` 备份包导入历史和/或设置。
 */
export const importHistoryBackup = async (
  input: ImportHistoryBackupInput,
  options: ImportHistoryBackupOptions,
) => {
  const result = await call<ImportHistoryBackupResult>(
    TAURI_COMMAND.IMPORT_HISTORY_BACKUP,
    "commands:labels.importBackup",
    {
      input,
      options,
    },
  );

  getMessageApi().success(
    i18n.t(
      result.strategy === "overwrite"
        ? "commands:messages.backupOverwriteImported"
        : "commands:messages.backupImported",
      {
        imported: result.importedItems,
        skipped: result.skippedItems,
      },
    ),
  );

  return result;
};
