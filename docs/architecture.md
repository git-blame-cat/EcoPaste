# EcoPaste 架构与模块边界

EcoPaste 采用 **Rust-First + 前端薄视图** 的分层结构，并在 `src-tauri/` Cargo Workspace 内通过多 crate 依赖关系在编译期强制隔离基础设施、同步核心与平台壳层。

## 1. Rust Workspace 分层（严格单向依赖 DAG）

```text
EcoPaste (src-tauri)
  ├──► ecopaste-sync (src-tauri/crates/ecopaste-sync)
  │       ├──► ecopaste-core (src-tauri/crates/ecopaste-core)
  │       └──► ecopaste-sync-protocol (sync-server/protocol)
  └──► ecopaste-core (src-tauri/crates/ecopaste-core)
```

| Crate | 职责 | 严禁依赖 |
| --- | --- | --- |
| `ecopaste-core` | 纯领域基础：错误与事件常量（`core::{error, events, paths_base, storage_policy}`）、SQLite 仓储与连接状态（`db`）、设置契约（`settings`）、Rust 文案（`i18n`） | `tauri`、`AppHandle`、`commands`、`clipboard`、`window` |
| `ecopaste-sync` | P2P / Cloud 同步核心：组密钥与设备身份（`identity`）、加密分片流（`crypto`）、传输调度（`delivery` / `progress`）、同步仓储（`repository`）、Iroh 运行时（`manager`）及宿主抽象 `SyncHost` | `tauri`、`AppHandle`、`commands`、`window`、`clipboard` |
| `EcoPaste` (`src-tauri`) | Tauri 宿主与平台适配：`commands/`、`clipboard/`、`window/`、`tray/`、`menu/`、`backup/`、`android_bridge/`、`sync_host.rs`（实现 `SyncHost`）、`db/migrations` 绑定 | N/A |

## 2. 平台适配与 Native 入口边界

- **Tauri / 桌面适配**：仅存在于 `src-tauri/src/` 中对应平台子模块（`window/`、`keyboard/`、`mouse/`、`tray/`、`drag_out/` 等），通过 `#[cfg(target_os = "...")]` 隔离。
- **Android Native / JNI**：
  - Rust 侧统一收口在 `src-tauri/src/android_bridge/`（`jni_overlay.rs`、`jni_clipboard.rs`、`jni_network.rs`、`jni_transfer.rs`、`native_actions.rs`）。
  - Kotlin 侧按职责拆分为协调控制器与渲染器，由 `EcoPasteBridge`（保留全部 68 个 `@JvmStatic` JNI 签名并受 ProGuard 保护）与 `EcoPasteOverlayPanel` 对外暴露入口。

## 3. 前后端跨端契约

- **命令常量与包装**：Rust 端在 `src-tauri/src/lib.rs` 注册的 `#[tauri::command]` 与前端 `src/constants/commands.ts` 保持对齐；前端所有 `invoke()` 调用统一收口于 `src/commands/`（按领域拆分并经 `src/commands/index.ts` re-export），DTO 类型集中放于 `src/types/`。
- **事件常量与监听**：Rust `ecopaste_core::core::events` 与前端 `src/constants/events.ts` 一一对应（`domain://action`）；前端组件与 hooks 统一使用 `useTauriListen`，仅允许 `src/hooks/useTauriListen.ts` 与特定状态 store 单例直接调用 `listen()`。
- **本地静态门禁**：执行 `pnpm arch:check`（对应 `scripts/checkArchitecture.mjs`）检查以下红线，并在 `.github/workflows/pr-check.yml` 强制执行：
  1. 源码文件默认不超过 `800` 行（如有极端高内聚特例，须在 `LINE_LIMIT_OVERRIDES` 显式登记原因与上限）；
  2. `commands/` 禁止出现 `sqlx::query*` 直接查询；
  3. `ecopaste-core` 与 `ecopaste-sync` 禁止引入 `tauri::` 或 `AppHandle`；
  4. `TAURI_COMMAND` / `TAURI_EVENT`、`useTauriListen` 监听边界与 `src/locales/{zh-CN,en-US}/*.json` 键名对称性。
