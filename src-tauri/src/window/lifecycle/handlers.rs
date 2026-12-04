use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use super::{
    descriptor_for, descriptors, KeepaliveLease, LifecyclePhase, LifecycleSnapshot,
    LifecycleTimerKind, RuntimeState, WindowLifecycleManager, CLIPBOARD_DORMANT_SECS,
    DEFAULT_IDLE_DESTROY_SECS,
};
use crate::settings::SettingsStore;

/// 非剪贴板窗口最短销毁空闲时间，避免用户把窗口设置成近乎瞬时销毁导致重建闪烁。
const MIN_IDLE_DESTROY_SECS: u64 = 5;
/// 非剪贴板窗口最长销毁空闲时间，限制异常配置导致计时器长时间悬挂。
const MAX_IDLE_DESTROY_SECS: u64 = 24 * 60 * 60;
/// 销毁前给前端保存草稿 / 申请 keepalive 的时间。
const BEFORE_DESTROY_DEADLINE_MS: u64 = 500;
/// keepalive lease 的默认兜底时长。
const DEFAULT_KEEPALIVE_TIMEOUT_MS: u64 = 30_000;
/// keepalive lease 的最长兜底时长，防止异常路径永久阻止销毁。
const MAX_KEEPALIVE_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const WINDOW_BEFORE_DESTROY_EVENT: &str = crate::core::events::WINDOW_BEFORE_DESTROY;

enum DestroyCheck {
    Proceed,
    Protected,
    Stale,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BeforeDestroyPayload<'a> {
    label: &'a str,
    generation: u64,
    deadline_ms: u64,
}

/// 从 `AppHandle` 取 manager；未 `manage` 时返回 `None`（理论上 setup 后恒存在）。
fn manager(app: &AppHandle) -> Option<tauri::State<'_, WindowLifecycleManager>> {
    app.try_state::<WindowLifecycleManager>()
}

/// 窗口显示成功后记录 `Visible`。
pub fn on_shown(app: &AppHandle, label: &str) {
    if let Some(manager) = manager(app) {
        manager.transition(app, label, LifecyclePhase::Visible, "show");
    }
}

/// 窗口隐藏成功后记录 `HiddenWarm`。
pub fn on_hidden(app: &AppHandle, label: &str, reason: &str) {
    if let Some(manager) = manager(app) {
        manager.transition(app, label, LifecyclePhase::HiddenWarm, reason);
    }
}

/// 前端 ready handshake：标记窗口前端已完成基础初始化。
pub fn on_ready(app: &AppHandle, label: &str) {
    if descriptor_for(label).is_none() {
        return;
    }

    if let Some(manager) = manager(app) {
        let should_transition = manager.with_states(|states| {
            let entry = states
                .entry(label.to_owned())
                .or_insert_with(RuntimeState::new);

            !matches!(
                entry.phase,
                LifecyclePhase::Visible
                    | LifecyclePhase::HiddenWarm
                    | LifecyclePhase::Dormant
                    | LifecyclePhase::DestroyPending
            )
        });

        if should_transition {
            manager.transition(app, label, LifecyclePhase::Ready, "ready");
        } else {
            log::debug!("window ready acknowledged without phase change: {label}");
        }
    }
}

/// 设置窗口 dirty owner；任一 owner 未清除时，空闲销毁会被延后。
pub fn set_dirty(app: &AppHandle, label: &str, owner: &str, dirty: bool) {
    if descriptor_for(label).is_none() {
        return;
    }

    if let Some(manager) = manager(app) {
        manager.with_states(|states| {
            let entry = states
                .entry(label.to_owned())
                .or_insert_with(RuntimeState::new);

            if dirty {
                entry.dirty_owners.insert(owner.to_owned());
            } else {
                entry.dirty_owners.remove(owner);
            }

            log::debug!(
                "window dirty: {label} owner={owner} dirty={dirty} count={}",
                entry.dirty_owners.len()
            );
        });
    }
}

/// 申请窗口保活租约；租约到期会自动失效，前端正常完成后应主动 release。
pub fn acquire_keepalive(
    app: &AppHandle,
    label: &str,
    owner: &str,
    reason: &str,
    timeout_ms: Option<u64>,
) {
    if descriptor_for(label).is_none() {
        return;
    }

    let timeout = timeout_ms
        .unwrap_or(DEFAULT_KEEPALIVE_TIMEOUT_MS)
        .clamp(1_000, MAX_KEEPALIVE_TIMEOUT_MS);
    let lease = KeepaliveLease {
        expires_at: Instant::now() + Duration::from_millis(timeout),
        reason: reason.to_owned(),
    };

    if let Some(manager) = manager(app) {
        manager.with_states(|states| {
            let entry = states
                .entry(label.to_owned())
                .or_insert_with(RuntimeState::new);
            entry.keepalive_leases.insert(owner.to_owned(), lease);

            log::debug!(
                "window keepalive acquired: {label} owner={owner} reason={reason} timeoutMs={timeout}"
            );
        });
    }
}

/// 释放窗口保活租约；不存在时 no-op。
pub fn release_keepalive(app: &AppHandle, label: &str, owner: &str) {
    if descriptor_for(label).is_none() {
        return;
    }

    if let Some(manager) = manager(app) {
        manager.with_states(|states| {
            let Some(entry) = states.get_mut(label) else {
                return;
            };
            entry.keepalive_leases.remove(owner);

            log::debug!(
                "window keepalive released: {label} owner={owner} count={}",
                entry.keepalive_leases.len()
            );
        });
    }
}

/// 返回所有登记窗口的生命周期调试快照。
pub fn snapshot(app: &AppHandle) -> Vec<LifecycleSnapshot> {
    let now = Instant::now();
    let Some(manager) = manager(app) else {
        return Vec::new();
    };

    manager.with_states(|states| {
        descriptors()
            .iter()
            .map(|descriptor| {
                let window = app.get_webview_window(descriptor.label);
                let visible = window
                    .as_ref()
                    .and_then(|window| window.is_visible().ok())
                    .unwrap_or(false);
                let Some(state) = states.get_mut(descriptor.label) else {
                    return LifecycleSnapshot {
                        dirty_owner_count: 0,
                        generation: 0,
                        hidden_for_ms: None,
                        keepalive_count: 0,
                        label: descriptor.label.to_owned(),
                        last_active_ago_ms: 0,
                        phase: if window.is_some() {
                            LifecyclePhase::Created
                        } else {
                            LifecyclePhase::NotCreated
                        },
                        retain_policy: descriptor.retain_policy.as_str(),
                        visible,
                    };
                };
                let keepalive_count = state.purge_expired_leases();

                LifecycleSnapshot {
                    dirty_owner_count: state.dirty_owners.len(),
                    generation: state.generation,
                    hidden_for_ms: state
                        .hidden_at
                        .map(|instant| now.saturating_duration_since(instant).as_millis()),
                    keepalive_count,
                    label: descriptor.label.to_owned(),
                    last_active_ago_ms: now
                        .saturating_duration_since(state.last_active_at)
                        .as_millis(),
                    phase: snapshot_phase(state, window.is_some()),
                    retain_policy: descriptor.retain_policy.as_str(),
                    visible,
                }
            })
            .collect()
    })
}

/// 解析诊断快照展示阶段；`Created` 仅在真实 WebView 存在时表示已创建。
fn snapshot_phase(state: &RuntimeState, has_window: bool) -> LifecyclePhase {
    if !has_window && state.phase == LifecyclePhase::Created && state.generation == 0 {
        return LifecyclePhase::NotCreated;
    }

    state.phase
}

/// 取窗口的按需创建函数；没有创建入口或未登记的窗口返回 `None`。
/// 供 `show_window` 在窗口已销毁时重建 WebView。
pub fn rebuild_fn(label: &str) -> Option<fn(&AppHandle) -> crate::core::Result<()>> {
    descriptor_for(label).and_then(|descriptor| descriptor.build)
}

/// 启动一次性剪贴板窗口 dormant 计时器。捕获进入隐藏态时的 `generation`，到点回主线程校验。
pub(super) fn schedule_clipboard_dormant(app: &AppHandle, label: &str, generation: u64) {
    schedule_lifecycle_timer(
        app,
        label,
        generation,
        LifecycleTimerKind::ClipboardDormant,
        Duration::from_secs(CLIPBOARD_DORMANT_SECS),
        "main dormant",
        try_enter_dormant,
    );
}

/// 计时器到点的 dormant 判定：剪贴板窗口仍隐藏且代次未变才进入 dormant。
fn try_enter_dormant(app: &AppHandle, label: &str, generation: u64) {
    if !lightweight_mode_enabled(app) {
        return;
    }

    let Some(manager) = manager(app) else {
        return;
    };

    let proceed = manager.with_states(|states| match states.get(label) {
        Some(state) => state.generation == generation && state.phase == LifecyclePhase::HiddenWarm,
        None => false,
    });

    if !proceed {
        return;
    }

    manager.transition(app, label, LifecyclePhase::Dormant, "idle-dormant");
}

/// 启动一次性空闲销毁计时器。捕获进入隐藏态时的 `generation`，到点回主线程校验后销毁。
pub(super) fn schedule_idle_destroy(
    app: &AppHandle,
    label: &str,
    generation: u64,
    timeout_secs: u64,
) {
    schedule_lifecycle_timer(
        app,
        label,
        generation,
        LifecycleTimerKind::IdleDestroy,
        Duration::from_secs(timeout_secs),
        "idle destroy",
        try_destroy_idle,
    );
}

/// 计时器到点的销毁判定（主线程）：代次未变且仍处于 HiddenWarm 才进入 DestroyPending，
/// 否则说明窗口已被重新显示或已销毁，放弃本次销毁。
fn try_destroy_idle(app: &AppHandle, label: &str, generation: u64) {
    if !lightweight_mode_enabled(app) {
        return;
    }

    let Some(manager) = manager(app) else {
        return;
    };

    let check = manager.with_states(|states| match states.get_mut(label) {
        Some(state) => {
            if state.generation != generation || state.phase != LifecyclePhase::HiddenWarm {
                return DestroyCheck::Stale;
            }

            if state.destroy_blocked() {
                DestroyCheck::Protected
            } else {
                DestroyCheck::Proceed
            }
        }
        None => DestroyCheck::Stale,
    });

    match check {
        DestroyCheck::Proceed => {}
        DestroyCheck::Protected => {
            schedule_idle_destroy(app, label, generation, idle_destroy_secs(app));
            return;
        }
        DestroyCheck::Stale => return,
    }

    manager.transition(app, label, LifecyclePhase::DestroyPending, "before-destroy");
    emit_before_destroy(app, label, generation);
    schedule_destroy_after_deadline(app, label, generation);
}

/// 定向投递销毁前事件，给目标窗口保存草稿或申请 keepalive 的短暂窗口。
fn emit_before_destroy(app: &AppHandle, label: &str, generation: u64) {
    if let Err(err) = app.emit_to(
        label,
        WINDOW_BEFORE_DESTROY_EVENT,
        BeforeDestroyPayload {
            deadline_ms: BEFORE_DESTROY_DEADLINE_MS,
            generation,
            label,
        },
    ) {
        log::error!("emit window before destroy failed for {label}: {err:?}");
    }
}

/// 销毁前宽限到期后回主线程完成最终校验与释放。
fn schedule_destroy_after_deadline(app: &AppHandle, label: &str, generation: u64) {
    schedule_lifecycle_timer(
        app,
        label,
        generation,
        LifecycleTimerKind::DestroyDeadline,
        Duration::from_millis(BEFORE_DESTROY_DEADLINE_MS),
        "finish destroy",
        finish_destroy_idle,
    );
}

/// 在共享异步运行时调度单个可取消计时器；同窗口、同用途的新任务会替换旧任务。
fn schedule_lifecycle_timer(
    app: &AppHandle,
    label: &str,
    generation: u64,
    kind: LifecycleTimerKind,
    delay: Duration,
    action_name: &'static str,
    action: fn(&AppHandle, &str, u64),
) {
    let Some(lifecycle_manager) = manager(app) else {
        return;
    };
    let timer_id = lifecycle_manager.reserve_timer(label, kind);
    let app = app.clone();
    let timer_label = label.to_owned();
    let task_label = timer_label.clone();

    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;

        let main_app = app.clone();
        let main_label = task_label.clone();
        if let Err(err) = app.run_on_main_thread(move || {
            action(&main_app, &main_label, generation);
            if let Some(manager) = manager(&main_app) {
                manager.clear_timer(&main_label, kind, timer_id);
            }
        }) {
            if let Some(manager) = manager(&app) {
                manager.clear_timer(&task_label, kind, timer_id);
            }
            log::warn!("{action_name} main-thread dispatch failed for {task_label}: {err}");
        }
    });

    lifecycle_manager.attach_timer(&timer_label, kind, timer_id, task.inner().abort_handle());
}

/// 最终销毁判定：仍处于 DestroyPending、代次未变且没有 dirty / keepalive 才释放 WebView。
fn finish_destroy_idle(app: &AppHandle, label: &str, generation: u64) {
    if !lightweight_mode_enabled(app) {
        return;
    }

    let Some(manager) = manager(app) else {
        return;
    };

    let check = manager.with_states(|states| match states.get_mut(label) {
        Some(state) => {
            if state.generation != generation || state.phase != LifecyclePhase::DestroyPending {
                return DestroyCheck::Stale;
            }

            if state.destroy_blocked() {
                DestroyCheck::Protected
            } else {
                DestroyCheck::Proceed
            }
        }
        None => DestroyCheck::Stale,
    });

    match check {
        DestroyCheck::Proceed => {}
        DestroyCheck::Protected => {
            manager.transition(app, label, LifecyclePhase::HiddenWarm, "destroy-protected");
            return;
        }
        DestroyCheck::Stale => return,
    }

    // 销毁前落盘几何，重建时可恢复上次位置与尺寸。
    if let Err(err) = super::super::state::save_window_state(app, label) {
        log::warn!("save window state before idle destroy failed for {label}: {err}");
    }

    // nspanel 的 to_panel 用 object_setClass 把 NSWindow 改成动态生成的 panel 子类，再额外
    // retain 一份存进注册表。若带着这个子类让 tao 析构，dealloc 会在 Rust 落地处抛出无法跨
    // FFI 捕获的 ObjC 异常直接 abort（“Rust cannot catch foreign exceptions”）。to_window 是
    // to_panel 的逆操作：还原原始类与 delegate、从注册表移除句柄，使随后的 destroy 与普通窗口
    // （如 preference）走完全相同的释放路径——destroy 与 nspanel 示例用的 close 共用 tao 的
    // close_async 收尾，只少发一个会被 hide-on-close 拦截的 CloseRequested。
    // 非 panel 窗口 get_webview_panel 返回 Err，此处跳过即为 no-op。当前已在主线程，满足 AppKit 要求。
    #[cfg(target_os = "macos")]
    {
        use tauri_nspanel::ManagerExt;

        if let Ok(panel) = app.get_webview_panel(label) {
            let _ = panel.to_window();
        }
    }

    if let Some(window) = app.get_webview_window(label) {
        // 用 `destroy` 而非 `close`：close 会触发 `CloseRequested` 被 hide-on-close 拦截，
        // destroy 直接释放 WebView，绕过拦截。macOS 上 panel 窗口须先经上方 to_window 还原类，
        // 否则带着 swizzle 子类析构会 abort。
        if let Err(err) = window.destroy() {
            log::error!("idle destroy window failed for {label}: {err}");
            return;
        }
    }

    manager.transition(app, label, LifecyclePhase::Destroyed, "idle-destroy");
}

/// 当前是否启用轻量模式。设置缺失时默认启用，匹配 `Settings::default()`。
pub(super) fn lightweight_mode_enabled(app: &AppHandle) -> bool {
    app.try_state::<SettingsStore>()
        .map(|settings| settings.snapshot().clipboard.window.lightweight_mode)
        .unwrap_or(true)
}

/// 从设置读取非剪贴板窗口空闲销毁秒数，并做边界收敛。
pub(super) fn idle_destroy_secs(app: &AppHandle) -> u64 {
    app.try_state::<SettingsStore>()
        .map(|settings| {
            u64::from(settings.snapshot().clipboard.window.idle_destroy_seconds)
                .clamp(MIN_IDLE_DESTROY_SECS, MAX_IDLE_DESTROY_SECS)
        })
        .unwrap_or(DEFAULT_IDLE_DESTROY_SECS)
}
