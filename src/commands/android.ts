import { invoke } from "@tauri-apps/api/core";
import { TAURI_COMMAND } from "@/constants/commands";
import type {
  AndroidMode,
  AndroidModeResult,
  AndroidPermissionsStatus,
  AndroidRootResult,
} from "@/types/android";

export type * from "@/types/android";

/**
 * 获取 Android 端各项系统权限与服务开启状态
 */
export const getAndroidPermissionsStatus =
  async (): Promise<AndroidPermissionsStatus> => {
    return await invoke<AndroidPermissionsStatus>(
      TAURI_COMMAND.GET_ANDROID_PERMISSIONS_STATUS,
    );
  };

/**
 * 请求跳转系统权限设置页或触发授权
 */
export const requestAndroidPermission = async (
  kind: "overlay" | "battery" | "notification" | "storage",
): Promise<void> => {
  await invoke(TAURI_COMMAND.REQUEST_ANDROID_PERMISSION, { kind });
};

/**
 * 最小化退回后台
 */
export const minimizeAndroidApp = async (): Promise<void> => {
  await invoke(TAURI_COMMAND.MINIMIZE_ANDROID_APP);
};

/** 仅在用户明确点击时请求 Root 管理器授权。 */
export const authorizeAndroidRoot = async (): Promise<AndroidRootResult> => {
  return await invoke<AndroidRootResult>(TAURI_COMMAND.AUTHORIZE_ANDROID_ROOT);
};

/** 切换 Android 完整/基础运行模式。 */
export const setAndroidMode = async (
  mode: AndroidMode,
): Promise<AndroidModeResult> => {
  return await invoke<AndroidModeResult>(TAURI_COMMAND.SET_ANDROID_MODE, {
    mode,
  });
};
