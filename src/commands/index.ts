/**
 * 前端唯一的 Tauri 命令调用入口（对应 Rust `src-tauri/src/commands/` 各模块）。
 *
 * 约定：
 * - 每个 `#[tauri::command]` 在 `src/commands/` 下**只**有一个对应的 TS 包装函数，命名与 Rust 函数同名转 camelCase。
 * - 调用方一律 `import { foo } from "@/commands"`，**禁止**裸调 `invoke` 或引用 `TAURI_COMMAND` 常量。
 * - 错误处理在 `src/commands/invoke.ts` 统一收口：失败时 log + antd message error toast，
 *   然后再 rethrow。调用方按需用 `try/catch` 决定成功后做什么，**不要再写错误 toast**。
 */

export type * from "@/types/backup";
export type { FileIconResult } from "@/types/clipboard";
export type * from "@/types/contextMenu";
export type * from "@/types/preview";
export type * from "@/types/storage";
export type * from "@/types/sync";
export type * from "@/types/system";
export type * from "@/types/window";
export * from "./android";
export * from "./backup";
export * from "./clipboard";
export * from "./settings";
export * from "./storage";
export * from "./sync";
export * from "./system";
export * from "./window";
