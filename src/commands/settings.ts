import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import type { Settings, SettingsPatch } from "@/types/settings";
import { getMessageApi } from "@/utils/feedback";
import { call } from "./invoke";

/**
 * 拉取设置首屏快照；后续刷新走 `settings://updated` 事件。
 */
export const getSettings = () => {
  return call<Settings>(
    TAURI_COMMAND.GET_SETTINGS,
    "commands:labels.loadSettings",
    { requestedAtMs: Date.now() },
  );
};

/**
 * 暂停全局快捷键注册；录入快捷键期间避免旧绑定被直接触发。
 */
export const suspendGlobalShortcuts = () => {
  return call<void>(
    TAURI_COMMAND.SUSPEND_GLOBAL_SHORTCUTS,
    "commands:labels.suspendGlobalShortcuts",
  );
};

/**
 * 按 Rust 当前设置恢复全局快捷键注册；录入完成、取消或失焦后调用。
 */
export const resumeGlobalShortcuts = () => {
  return call<void>(
    TAURI_COMMAND.RESUME_GLOBAL_SHORTCUTS,
    "commands:labels.resumeGlobalShortcuts",
  );
};

/**
 * 提交设置补丁；Rust 落盘后广播 `settings://updated` 由各窗口回灌镜像。
 */
export const updateSettings = (patch: SettingsPatch) => {
  return call<Settings>(
    TAURI_COMMAND.UPDATE_SETTINGS,
    "commands:labels.saveSettings",
    { patch },
  );
};

/**
 * 恢复所有偏好默认值；历史记录和资源文件不受影响。
 */
export const resetSettings = async () => {
  const settings = await call<Settings>(
    TAURI_COMMAND.RESET_SETTINGS,
    "commands:labels.resetSettings",
  );

  getMessageApi().success(i18n.t("commands:messages.settingsReset"));

  return settings;
};

/**
 * 播放一次复制成功提示音，供偏好设置页试听。
 */
export const playCopySound = () => {
  return call<void>(
    TAURI_COMMAND.PLAY_COPY_SOUND,
    "commands:labels.playCopySound",
  );
};
