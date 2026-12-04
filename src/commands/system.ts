import { TAURI_COMMAND } from "@/constants/commands";
import i18n from "@/i18n";
import type { ClipboardAction } from "@/types/clipboard";
import type {
  ContextMenuShowPayload,
  ShowContextSubmenuInput,
} from "@/types/contextMenu";
import type { Settings } from "@/types/settings";
import type {
  AdminLaunchStatus,
  AppUpdateStatus,
  LegacyImportSelection,
  OnboardingLegacyDataDetection,
  OnboardingLegacyImportResult,
  UpdateMetadata,
} from "@/types/system";
import { getMessageApi } from "@/utils/feedback";
import { call, callLogged, callLoggedVoid } from "./invoke";

/**
 * 读取 Windows 管理员启动状态：配置、当前进程权限和计划任务准备状态。
 */
export const getRunAsAdminStatus = () => {
  return call<AdminLaunchStatus>(
    TAURI_COMMAND.GET_RUN_AS_ADMIN_STATUS,
    "commands:labels.loadRunAsAdminStatus",
  );
};

/**
 * 保存是否以管理员权限启动的持久意图。
 */
export const setRunAsAdmin = (enabled: boolean) => {
  return call<Settings>(
    TAURI_COMMAND.SET_RUN_AS_ADMIN,
    "commands:labels.setRunAsAdmin",
    { enabled },
  );
};

/**
 * 拉起一个已提权的新进程；成功后 Rust 会退出当前进程。
 */
export const restartAsAdmin = () => {
  return call<void>(
    TAURI_COMMAND.RESTART_AS_ADMIN,
    "commands:labels.restartAsAdmin",
  );
};

/**
 * 创建并显示首次启动引导窗口。
 */
export const openOnboarding = () => {
  return call<void>(
    TAURI_COMMAND.OPEN_ONBOARDING,
    "commands:labels.openOnboarding",
  );
};

/**
 * 保存引导当前步骤，供中途关闭后恢复。
 */
export const setOnboardingStep = (step: number) => {
  return call<Settings>(
    TAURI_COMMAND.SET_ONBOARDING_STEP,
    "commands:labels.saveOnboarding",
    { step },
  );
};

/**
 * 标记引导完成并打开剪贴板窗口。
 */
export const finishOnboarding = () => {
  return call<Settings>(
    TAURI_COMMAND.FINISH_ONBOARDING,
    "commands:labels.finishOnboarding",
  );
};

/**
 * 只读检测旧版 EcoPaste 数据目录，不执行导入。
 */
export const detectLegacyData = () => {
  return call<OnboardingLegacyDataDetection>(
    TAURI_COMMAND.DETECT_LEGACY_DATA,
    "commands:labels.detectLegacyData",
  );
};

/**
 * 按用户选择导入旧版普通条目和/或收藏条目。
 */
export const importLegacyData = async (types: LegacyImportSelection[]) => {
  const result = await call<OnboardingLegacyImportResult>(
    TAURI_COMMAND.IMPORT_LEGACY_DATA,
    "commands:labels.importLegacyData",
    { types },
  );

  getMessageApi().success(
    i18n.t("commands:messages.legacyDataImported", {
      imported: result.imported,
      skipped: result.skipped,
    }),
  );

  return result;
};

/**
 * 打开独立软件更新窗口。
 */
export const openUpdateWindow = () => {
  return call<void>(
    TAURI_COMMAND.OPEN_UPDATE_WINDOW,
    "commands:labels.openUpdateWindow",
  );
};

/**
 * 读取当前更新状态；不触发网络请求。
 */
export const getUpdateStatus = () => {
  return call<AppUpdateStatus>(
    TAURI_COMMAND.GET_UPDATE_STATUS,
    "commands:labels.loadUpdateStatus",
  );
};

/**
 * 手动检查更新。
 */
export const checkForUpdates = () => {
  return call<AppUpdateStatus>(
    TAURI_COMMAND.CHECK_FOR_UPDATES,
    "commands:labels.checkForUpdates",
  );
};

/**
 * 下载并校验当前更新包，进度通过 `update://progress` 推送；Android 取消下载时返回 `null`。
 */
export const downloadUpdate = (version: string) => {
  return call<UpdateMetadata | null>(
    TAURI_COMMAND.DOWNLOAD_UPDATE,
    "commands:labels.downloadUpdate",
    { version },
  );
};

/**
 * 中止当前正在进行的 Android 更新包下载；桌面端为空操作。
 */
export const cancelUpdateDownload = () => {
  return call<void>(
    TAURI_COMMAND.CANCEL_UPDATE_DOWNLOAD,
    "commands:labels.cancelUpdateDownload",
  );
};

/**
 * 安装已下载更新。Tauri updater 会按平台重启/退出当前应用。
 */
export const installUpdate = (version: string) => {
  return call<void>(
    TAURI_COMMAND.INSTALL_UPDATE,
    "commands:labels.installUpdate",
    { version },
  );
};

/**
 * 跳过当前发现的版本。
 */
export const skipUpdateVersion = (version: string) => {
  return call<AppUpdateStatus>(
    TAURI_COMMAND.SKIP_UPDATE_VERSION,
    "commands:labels.skipUpdateVersion",
    { version },
  );
};

/**
 * 使用系统默认浏览器打开经过 Rust 侧校验的外部网页。
 */
export const openExternalUrl = (url: string) => {
  return call<void>(
    TAURI_COMMAND.OPEN_EXTERNAL_URL,
    "commands:labels.openLink",
    { url },
  );
};

/**
 * 查询系统自启动真实状态（auto-launch 后端）。
 */
export const getAutostart = () => {
  return call<boolean>(
    TAURI_COMMAND.GET_AUTOSTART,
    "commands:labels.loadAutostart",
  );
};

/**
 * 设置系统自启动真实状态；偏好页需与 `general.autoStart` 一起更新。
 */
export const setAutostart = (enabled: boolean) => {
  return call<void>(
    TAURI_COMMAND.SET_AUTOSTART,
    "commands:labels.setAutostart",
    {
      enabled,
    },
  );
};

/**
 * 启动一次 OS 级 drag-out：把条目拖出剪贴板窗口到外部应用。
 *
 * - Files / Image：拖出为文件，预览用 OS 原生图标。
 * - Text（含 HTML / RTF 富格式）：接收方按偏好选格式；Rust 端用文本首几行
 *   现场渲染的 PNG 作预览，缺失则退回来源 app 图标。
 *
 * macOS 立即返回（drop 由 OS 异步处理）；Windows 会 await 至 drop 完成。
 * 失败已在 `call` 内统一 toast，调用方一般不需要再处理。
 */
export const startDragClipboardItem = (id: string) => {
  return call<void>(
    TAURI_COMMAND.START_DRAG_CLIPBOARD_ITEM,
    "commands:labels.drag",
    { id },
  );
};

/**
 * 在剪贴板窗口当前光标处弹出列表项右键菜单（菜单实例由 Rust 持有）。
 *
 * 点击菜单项后 Rust 会 emit `clipboard://menu-action` 携带 `{action, itemId}`，
 * 由 `List.tsx` 单点订阅后派发到既有处理逻辑（toast / 确认 modal / 本地镜像同步）。
 *
 * 把菜单生命周期搬到 Rust 是为了规避 tauri-apps/tauri#9470：前端 `Menu.new` 在
 * `popup` 后立即被 GC 会导致 Windows muda 点击崩溃/卡顿。
 */
export const popupClipboardItemMenu = (
  itemId: string,
  availableActions: ClipboardAction[],
  currentGroupId: string | null,
  isFavorite: boolean,
  isPinned: boolean,
  hasNote: boolean,
) => {
  return call<void>(
    TAURI_COMMAND.POPUP_CLIPBOARD_ITEM_MENU,
    "commands:labels.openMenu",
    {
      input: {
        availableActions,
        currentGroupId,
        hasNote,
        isFavorite,
        isPinned,
        itemId,
      },
    },
  );
};

/**
 * 读取 Windows 自定义右键菜单一级窗口的待渲染 payload。
 * 窗口被自动销毁后重建时用于首屏补拉，失败只记录日志。
 */
export const getContextMenuPayload = async () => {
  return callLogged<ContextMenuShowPayload | null>(
    TAURI_COMMAND.GET_CONTEXT_MENU_PAYLOAD,
    "get context menu payload failed",
    null,
  );
};

/**
 * 读取 Windows 自定义右键菜单二级窗口的待渲染 payload。
 * 窗口被自动销毁后重建时用于首屏补拉，失败只记录日志。
 */
export const getContextSubmenuPayload = async () => {
  return callLogged<ShowContextSubmenuInput | null>(
    TAURI_COMMAND.GET_CONTEXT_SUBMENU_PAYLOAD,
    "get context submenu payload failed",
    null,
  );
};

/**
 * 显示 Windows 自定义右键菜单的二级窗口。
 * 内部菜单生命周期命令失败只记日志，避免 hover 过程中打扰用户。
 */
export const showContextSubmenu = async (input: ShowContextSubmenuInput) => {
  await callLoggedVoid(
    TAURI_COMMAND.SHOW_CONTEXT_SUBMENU,
    "show context submenu failed",
    { input },
  );
};

/**
 * 隐藏 Windows 自定义右键菜单的二级窗口。
 */
export const hideContextSubmenu = async () => {
  await callLoggedVoid(
    TAURI_COMMAND.HIDE_CONTEXT_SUBMENU,
    "hide context submenu failed",
  );
};

/**
 * 隐藏 Windows 自定义右键菜单的一级和二级窗口。
 */
export const hideContextMenus = async () => {
  await callLoggedVoid(
    TAURI_COMMAND.HIDE_CONTEXT_MENUS,
    "hide context menus failed",
  );
};
