import { TAURI_COMMAND } from "@/constants/commands";
import type {
  ClipboardPreviewPayload,
  ClipboardPreviewState,
  PreviewAnchorRect,
} from "@/types/preview";
import type { WindowLifecycleSnapshot } from "@/types/window";
import { call, callLogged, callLoggedVoid } from "./invoke";

/**
 * 打开偏好窗口并定位到指定设置项。偏好窗口空闲销毁后也能在重建后正确跳转，
 * 替代前端 `showWindow` 后直接 `emitTo`（重建异步会丢事件）。
 */
export const openPreferenceWithHighlight = (settingId: string) => {
  return call<void>(
    TAURI_COMMAND.OPEN_PREFERENCE_WITH_HIGHLIGHT,
    "commands:labels.openWindow",
    { settingId },
  );
};

/**
 * 取走偏好窗口重建前 Rust 暂存的高亮目标设置项，供重建后首屏补发跳转。
 * 失败不弹 toast：属内部补发信号，失败只记日志。
 */
export const takePendingPreferenceHighlight = async () => {
  return callLogged<string | null>(
    TAURI_COMMAND.TAKE_PENDING_PREFERENCE_HIGHLIGHT,
    "take pending preference highlight failed",
    null,
  );
};

/**
 * 按窗口 label 显示窗口（偏好窗口、剪贴板窗口等）。
 */
export const showWindow = (label: string) => {
  return call<void>(TAURI_COMMAND.SHOW_WINDOW, "commands:labels.openWindow", {
    label,
  });
};

/**
 * 按窗口 label 隐藏窗口（偏好窗口、剪贴板窗口等）。
 */
export const hideWindow = (label: string) => {
  return call<void>(TAURI_COMMAND.HIDE_WINDOW, "commands:labels.closeWindow", {
    label,
  });
};

/**
 * 上报当前 WebView 已完成基础初始化，由 Rust 生命周期管理器把窗口推进到 ready 阶段。
 * 失败不弹 toast：ready handshake 属内部信号，失败只记日志，不打扰用户。
 */
export const notifyWindowReady = async (label: string) => {
  await callLoggedVoid(
    TAURI_COMMAND.NOTIFY_WINDOW_READY,
    "notify window ready failed",
    { label },
  );
};

/**
 * 标记窗口是否存在未保存草稿；任一 owner 未清除时 Rust 会延后 idle destroy。
 */
export const setWindowDirty = async (
  label: string,
  owner: string,
  dirty: boolean,
) => {
  await callLoggedVoid(
    TAURI_COMMAND.SET_WINDOW_DIRTY,
    "set window dirty failed",
    {
      dirty,
      label,
      owner,
    },
  );
};

/**
 * 申请窗口短期保活租约；用于原生对话框或长任务进行中避免被 idle destroy。
 */
export const acquireWindowKeepalive = async (
  label: string,
  owner: string,
  reason: string,
  timeoutMs?: number,
) => {
  await callLoggedVoid(
    TAURI_COMMAND.ACQUIRE_WINDOW_KEEPALIVE,
    "acquire window keepalive failed",
    {
      label,
      owner,
      reason,
      timeoutMs,
    },
  );
};

/**
 * 释放窗口保活租约。
 */
export const releaseWindowKeepalive = async (label: string, owner: string) => {
  await callLoggedVoid(
    TAURI_COMMAND.RELEASE_WINDOW_KEEPALIVE,
    "release window keepalive failed",
    {
      label,
      owner,
    },
  );
};

/**
 * 读取窗口生命周期调试快照。
 */
export const getWindowLifecycleSnapshot = async () => {
  return callLogged<WindowLifecycleSnapshot[]>(
    TAURI_COMMAND.GET_WINDOW_LIFECYCLE_SNAPSHOT,
    "get window lifecycle snapshot failed",
    [],
  );
};

/**
 * 显示或隐藏 macOS Dock / Windows 任务栏图标。
 */
export const showTaskbarIcon = (visible: boolean) => {
  return call<void>(
    TAURI_COMMAND.SHOW_TASKBAR_ICON,
    "commands:labels.setTaskbarIcon",
    {
      visible,
    },
  );
};

/**
 * 设置剪贴板窗口固定态：Rust 侧立即生效（影响 resign_key / 外部点击自动隐藏逻辑）。
 */
export const setClipboardWindowPinned = (pinned: boolean) => {
  return call<void>(
    TAURI_COMMAND.SET_CLIPBOARD_WINDOW_PINNED,
    "commands:labels.setClipboardWindowPinned",
    {
      pinned,
    },
  );
};

/**
 * 查询剪贴板窗口当前是否固定。
 */
export const isClipboardWindowPinned = () => {
  return call<boolean>(
    TAURI_COMMAND.IS_CLIPBOARD_WINDOW_PINNED,
    "commands:labels.isClipboardWindowPinned",
  );
};

/**
 * 动态调整剪贴板主窗口高度（顶部边框拖拽拉伸）。
 */
export const resizeClipboardWindow = (height: number) => {
  return call<void>(
    TAURI_COMMAND.RESIZE_CLIPBOARD_WINDOW,
    "commands:labels.resizeClipboardWindow",
    {
      height,
    },
  );
};

/**
 * 临时暂停剪贴板窗口自动隐藏，供系统文件选择等原生交互保持剪贴板窗口可见。
 */
export const setClipboardWindowAutoHideSuspended = (suspended: boolean) => {
  return call<void>(
    TAURI_COMMAND.SET_CLIPBOARD_WINDOW_AUTO_HIDE_SUSPENDED,
    "commands:labels.setClipboardWindowAutoHideSuspended",
    {
      suspended,
    },
  );
};

/**
 * Windows 剪贴板窗口输入编辑模式：输入控件激活期间临时可聚焦，编辑结束后恢复不可聚焦。
 */
export const setClipboardWindowEditing = async (editing: boolean) => {
  await callLoggedVoid(
    TAURI_COMMAND.SET_CLIPBOARD_WINDOW_EDITING,
    "set clipboard window editing failed",
    { editing },
  );
};

/** Windows 首字符搜索交接：保持键盘钩子并把剪贴板窗口切到可聚焦状态。 */
export const prepareClipboardSearchHandoff = async (sessionId: number) => {
  return callLogged<boolean>(
    TAURI_COMMAND.PREPARE_CLIPBOARD_SEARCH_HANDOFF,
    "prepare clipboard search handoff failed",
    false,
    { sessionId },
  );
};

/** 输入框确认成为活动元素后，通知 Rust 校验窗口并重放缓存按键。 */
export const confirmClipboardSearchHandoff = async (sessionId: number) => {
  return callLogged<boolean>(
    TAURI_COMMAND.CONFIRM_CLIPBOARD_SEARCH_HANDOFF,
    "confirm clipboard search handoff failed",
    false,
    { sessionId },
  );
};

/** 焦点交接失败或页面取消时，丢弃缓存并恢复 Windows 导航态。 */
export const cancelClipboardSearchHandoff = async (sessionId: number) => {
  await callLoggedVoid(
    TAURI_COMMAND.CANCEL_CLIPBOARD_SEARCH_HANDOFF,
    "cancel clipboard search handoff failed",
    { sessionId },
  );
};

/**
 * 打开或重定向剪贴板系统级预览 overlay。
 * `anchor` 是剪贴板窗口 webview client 坐标中的列表项矩形。
 */
export const showClipboardPreview = (
  itemId: string,
  anchor: PreviewAnchorRect,
) => {
  return call<ClipboardPreviewState | null>(
    TAURI_COMMAND.SHOW_CLIPBOARD_PREVIEW,
    "commands:labels.openPreview",
    { anchor, itemId },
  );
};

/**
 * 关闭剪贴板系统级预览 overlay。
 */
export const closeClipboardPreview = () => {
  return call<void>(
    TAURI_COMMAND.CLOSE_CLIPBOARD_PREVIEW,
    "commands:labels.closePreview",
  );
};

/**
 * 预览窗口首屏补拉最近一次状态。
 */
export const getClipboardPreviewState = () => {
  return call<ClipboardPreviewState | null>(
    TAURI_COMMAND.GET_CLIPBOARD_PREVIEW_STATE,
    "commands:labels.loadPreviewState",
  );
};

/**
 * 读取预览窗口 Content Viewer 所需的归一化 payload。
 */
export const getClipboardPreviewPayload = (itemId: string) => {
  return call<ClipboardPreviewPayload | null>(
    TAURI_COMMAND.GET_CLIPBOARD_PREVIEW_PAYLOAD,
    "commands:labels.loadPreviewContent",
    { itemId },
  );
};
