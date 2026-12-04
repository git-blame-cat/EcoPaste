//! 统一窗口生命周期管理器。
//!
//! 持有所有窗口的 phase / generation 状态，把 show / hide / toggle / close / 销毁重建
//! 路径收口到这里。在 `window://visibility` 之外向目标窗口投递单一
//! `window://lifecycle` 事件（带 `phase` 字段），前端据此镜像自身生命周期阶段。
//!
//! 销毁策略：`DestroyWhenIdle` 窗口（当前为 preference 与 clipboard-preview）隐藏后
//! 启动空闲计时器，超过用户设置的空闲秒数仍隐藏则销毁 WebView 释放资源；再次打开时
//! 经 descriptor 的 `build` 重建（preference 走 `show_window`，preview 走预览模块按需 ensure
//! 建窗）。`generation` 用于让「显示又隐藏」期间的过期计时器自动失效。

mod descriptor;
mod handlers;

pub use descriptor::{descriptor_for, descriptors, RetainPolicy};
pub use handlers::{
    acquire_keepalive, on_hidden, on_ready, on_shown, rebuild_fn, release_keepalive, set_dirty,
    snapshot,
};

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

use tauri::{AppHandle, Emitter};
use tokio::task::AbortHandle;

/// 非剪贴板窗口隐藏空闲超过此时长后销毁 WebView。
pub const DEFAULT_IDLE_DESTROY_SECS: u64 = 60;
/// 剪贴板窗口隐藏后进入 dormant 的宽限时间；剪贴板窗口不销毁，只暂停非必要工作。
pub(super) const CLIPBOARD_DORMANT_SECS: u64 = 5;

/// 生命周期阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LifecyclePhase {
    /// 窗口仅存在于 descriptor 声明中，尚未创建 WebView 实例。
    NotCreated,
    /// 窗口已登记但尚未收到任何转换：作为首次转换日志的「来源」哨兵阶段。
    Created,
    /// 前端完成基础初始化，可安全 show / emit payload。
    Ready,
    /// 窗口可见。
    Visible,
    /// 刚隐藏，保留实例，允许快速恢复；`DestroyWhenIdle` 窗口在此阶段计时销毁。
    HiddenWarm,
    /// 剪贴板窗口隐藏一小段时间后进入休眠：保留实例，但前端应暂停非必要刷新。
    Dormant,
    /// 非剪贴板窗口空闲到期，已通知前端 before-destroy，等待最后保护状态确认。
    DestroyPending,
    /// WebView 已销毁，仅保留 descriptor；再次打开时重建。
    Destroyed,
}

/// 单个窗口的运行时生命周期状态。
pub(super) struct RuntimeState {
    pub(super) phase: LifecyclePhase,
    /// 单调递增代次：每次从非可见状态进入 `Visible` 自增。空闲销毁计时器捕获进入
    /// `HiddenWarm` 时的代次，到点若代次已变，说明计时器已过期，直接放弃销毁。
    pub(super) generation: u64,
    pub(super) hidden_at: Option<Instant>,
    pub(super) last_active_at: Instant,
    pub(super) dirty_owners: HashSet<String>,
    pub(super) keepalive_leases: HashMap<String, KeepaliveLease>,
}

/// 前端申请的窗口保活租约。`expires_at` 是异常路径兜底，不是业务完成信号。
pub(super) struct KeepaliveLease {
    pub(super) reason: String,
    pub(super) expires_at: Instant,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum LifecycleTimerKind {
    ClipboardDormant,
    IdleDestroy,
    DestroyDeadline,
}

struct LifecycleTimer {
    id: u64,
    abort_handle: Option<AbortHandle>,
}

#[derive(Default)]
struct LifecycleTimers {
    next_id: u64,
    entries: HashMap<(String, LifecycleTimerKind), LifecycleTimer>,
}

impl RuntimeState {
    /// 构造窗口运行时状态；窗口首次被 manager 观察到时创建。
    pub(super) fn new() -> Self {
        let now = Instant::now();

        Self {
            dirty_owners: HashSet::new(),
            generation: 0,
            hidden_at: None,
            keepalive_leases: HashMap::new(),
            last_active_at: now,
            phase: LifecyclePhase::Created,
        }
    }

    /// 应用一次生命周期阶段转换，并维护计时器判定所需的派生状态。
    fn transition_phase(&mut self, phase: LifecyclePhase, now: Instant) {
        let previous = self.phase;

        if matches!(phase, LifecyclePhase::Visible) && previous != LifecyclePhase::Visible {
            self.generation += 1;
            self.hidden_at = None;
            self.last_active_at = now;
        }

        if matches!(phase, LifecyclePhase::HiddenWarm) && previous != LifecyclePhase::HiddenWarm {
            self.hidden_at = Some(now);
            self.last_active_at = now;
        }

        if matches!(phase, LifecyclePhase::Destroyed) {
            self.hidden_at = None;
            self.dirty_owners.clear();
            self.keepalive_leases.clear();
        }

        self.phase = phase;
    }

    /// 清理过期 keepalive，返回仍然有效的数量。
    pub(super) fn purge_expired_leases(&mut self) -> usize {
        let now = Instant::now();
        self.keepalive_leases.retain(|owner, lease| {
            let active = lease.expires_at > now;
            if !active {
                log::warn!(
                    "window keepalive expired: owner={owner}, reason={}",
                    lease.reason
                );
            }

            active
        });

        self.keepalive_leases.len()
    }

    /// 当前窗口是否有前端声明的未保存状态或保活租约。
    pub(super) fn destroy_blocked(&mut self) -> bool {
        self.purge_expired_leases();

        !self.dirty_owners.is_empty() || !self.keepalive_leases.is_empty()
    }
}

/// 生命周期事件名。与 `window://visibility` 并存：visibility 只表达布尔可见性，
/// lifecycle 表达完整阶段。
const WINDOW_LIFECYCLE_EVENT: &str = crate::core::events::WINDOW_LIFECYCLE;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LifecyclePayload<'a> {
    label: &'a str,
    phase: LifecyclePhase,
    generation: u64,
    reason: &'a str,
    visible: bool,
}

/// 单个窗口的生命周期调试快照。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSnapshot {
    pub label: String,
    pub phase: LifecyclePhase,
    pub generation: u64,
    pub visible: bool,
    pub retain_policy: &'static str,
    pub dirty_owner_count: usize,
    pub keepalive_count: usize,
    pub hidden_for_ms: Option<u128>,
    pub last_active_ago_ms: u128,
}

/// 窗口生命周期管理器，存入 Tauri `State`。
pub struct WindowLifecycleManager {
    states: Mutex<HashMap<String, RuntimeState>>,
    timers: Mutex<LifecycleTimers>,
}

impl WindowLifecycleManager {
    pub fn new() -> Self {
        Self {
            states: Mutex::new(HashMap::new()),
            timers: Mutex::new(LifecycleTimers::default()),
        }
    }

    pub(super) fn with_states<R>(
        &self,
        f: impl FnOnce(&mut HashMap<String, RuntimeState>) -> R,
    ) -> R {
        let mut guard = self.states.lock().unwrap_or_else(|poisoned| {
            log::error!("window lifecycle mutex poisoned, recovering");
            poisoned.into_inner()
        });
        f(&mut guard)
    }

    fn with_timers<R>(&self, f: impl FnOnce(&mut LifecycleTimers) -> R) -> R {
        let mut guard = self.timers.lock().unwrap_or_else(|poisoned| {
            log::error!("window lifecycle timer mutex poisoned, recovering");
            poisoned.into_inner()
        });
        f(&mut guard)
    }

    /// 为同窗口、同用途预留一个新计时器槽位，并立即取消旧任务。
    pub(super) fn reserve_timer(&self, label: &str, kind: LifecycleTimerKind) -> u64 {
        self.with_timers(|timers| {
            timers.next_id = timers.next_id.wrapping_add(1).max(1);
            let id = timers.next_id;
            let key = (label.to_owned(), kind);
            if let Some(previous) = timers.entries.insert(
                key,
                LifecycleTimer {
                    abort_handle: None,
                    id,
                },
            ) {
                if let Some(abort_handle) = previous.abort_handle {
                    abort_handle.abort();
                }
            }
            id
        })
    }

    /// 把新任务句柄装入预留槽位；若期间已有更新任务替换它，则立即取消当前旧任务。
    pub(super) fn attach_timer(
        &self,
        label: &str,
        kind: LifecycleTimerKind,
        id: u64,
        abort_handle: AbortHandle,
    ) {
        self.with_timers(|timers| {
            let key = (label.to_owned(), kind);
            match timers.entries.get_mut(&key) {
                Some(timer) if timer.id == id => timer.abort_handle = Some(abort_handle),
                _ => abort_handle.abort(),
            }
        });
    }

    pub(super) fn clear_timer(&self, label: &str, kind: LifecycleTimerKind, id: u64) {
        self.with_timers(|timers| {
            let key = (label.to_owned(), kind);
            if timers.entries.get(&key).is_some_and(|timer| timer.id == id) {
                timers.entries.remove(&key);
            }
        });
    }

    fn cancel_timer(&self, label: &str, kind: LifecycleTimerKind) {
        self.with_timers(|timers| {
            let key = (label.to_owned(), kind);
            if let Some(timer) = timers.entries.remove(&key) {
                if let Some(abort_handle) = timer.abort_handle {
                    abort_handle.abort();
                }
            }
        });
    }

    /// 转移窗口到新阶段：更新状态、向目标窗口投递 `window://lifecycle`，并按需启动空闲销毁计时器。
    ///
    /// `reason` 是触发本次转换的语义来源（如 `"show"` / `"hide"` / `"ready"` /
    /// `"idle-destroy"`），仅用于日志与前端调试，不参与逻辑分支。
    pub(super) fn transition(
        &self,
        app: &AppHandle,
        label: &str,
        phase: LifecyclePhase,
        reason: &str,
    ) {
        let Some(descriptor) = descriptor_for(label) else {
            return;
        };

        let (previous, generation) = self.with_states(|states| {
            let entry = states
                .entry(label.to_owned())
                .or_insert_with(RuntimeState::new);

            let previous = entry.phase;
            let now = Instant::now();

            entry.transition_phase(phase, now);

            (previous, entry.generation)
        });

        log::debug!(
            "window lifecycle: {label} {previous:?} -> {phase:?} (gen {generation}, reason {reason})"
        );

        if phase != LifecyclePhase::HiddenWarm {
            self.cancel_timer(label, LifecycleTimerKind::ClipboardDormant);
            self.cancel_timer(label, LifecycleTimerKind::IdleDestroy);
        }
        if phase != LifecyclePhase::DestroyPending {
            self.cancel_timer(label, LifecycleTimerKind::DestroyDeadline);
        }

        // 首次进入 HiddenWarm 的 DestroyWhenIdle 窗口：启动空闲销毁计时器。
        // 重复进入 HiddenWarm（如剪贴板窗口隐藏时对已收起的预览窗口再次 hide）不再补计时器：
        // 每代次只需首次进入时启动的那一条，到点按代次校验决定销毁或放弃，
        // 重复启动只会无意义地重置同一倒计时。
        if matches!(phase, LifecyclePhase::HiddenWarm)
            && previous != LifecyclePhase::HiddenWarm
            && descriptor.retain_policy == RetainPolicy::DestroyWhenIdle
            && handlers::lightweight_mode_enabled(app)
        {
            handlers::schedule_idle_destroy(
                app,
                label,
                generation,
                handlers::idle_destroy_secs(app),
            );
        }

        if matches!(phase, LifecyclePhase::HiddenWarm)
            && previous != LifecyclePhase::HiddenWarm
            && label == super::CLIPBOARD_WINDOW_LABEL
            && handlers::lightweight_mode_enabled(app)
        {
            handlers::schedule_clipboard_dormant(app, label, generation);
        }

        if !descriptor.emits_lifecycle {
            return;
        }

        let visible = matches!(phase, LifecyclePhase::Visible);
        if let Err(err) = app.emit_to(
            label,
            WINDOW_LIFECYCLE_EVENT,
            LifecyclePayload {
                label,
                phase,
                generation,
                reason,
                visible,
            },
        ) {
            log::error!("emit window lifecycle failed for {label}: {err:?}");
        }
    }
}

impl Default for WindowLifecycleManager {
    fn default() -> Self {
        Self::new()
    }
}
