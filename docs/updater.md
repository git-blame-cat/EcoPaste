# 应用内更新

macOS 和 Windows 使用 Tauri updater，Android 使用内置的更新下载与 SHA-256 校验流程。客户端按偏好设置中的周期检查更新，发现新版后提示；桌面端点击“下载”和“安装”即可完成覆盖安装并重启，Android 端下载校验通过后调起系统安装包界面。自动检查默认关闭。

更新窗口支持从顶部空白区域拖动；桌面端仅在 EcoPaste 唤出或处于前台时显示在其上方，切换到其他应用后取消置顶。窗口按需创建后保留单个实例；隐藏和重新唤起会保留下载进度及已下载包，需要刷新版本信息时点击“重新检查”。

## 发布与签名

- 更新清单按端与架构拆分为独立文件（`windows-x86_64.json`、`darwin-aarch64.json`、`darwin-x86_64.json` 及各 `android-<abi>.json`），统一托管在本仓库 GitHub Releases 的滚动频道 `updater`（`releases/download/updater/{{target}}-{{arch}}.json`）。各端构建完成后仅更新对应的清单文件，未参与本次构建或失败的端保持上一版不动。
- Release CI 准备阶段直接创建公开 Release（不再使用草稿阶段）并并行构建 Windows、macOS（ARM64 / Intel）和 Android 安装包；任一端构建并上传资产完成后，立即由 `scripts/createUpdaterManifest.mjs` 读取签名或摘要发布该端清单（并校对线上版本防止旧构建覆盖新版本），不在 Release 页面保留 `.sig` 签名文件。桌面包须通过 `.sig` 签名校验，Android APK 须通过 SHA-256 摘要校验。
- 更新签名与 macOS 系统代码签名相互独立。CI 使用 GitHub Secret `TAURI_SIGNING_PRIVATE_KEY`；公钥保存在 `src-tauri/tauri.conf.json`。当前更新私钥没有密码，CI 将 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 设为空字符串。
- 本机私钥位于 `~/.tauri/ecopaste/updater.key`，权限为 `0600`，目录权限为 `0700`。请妥善备份，后续发布复用同一密钥；私钥不得提交到仓库或写入日志。
- 本地手动打包时，设置 `TAURI_SIGNING_PRIVATE_KEY` 为上述私钥文件路径，并将 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 设为空字符串。本地打包不自动发布 GitHub Release。
- `ECOPASTE_UPDATE_ENDPOINT` 可覆盖查询地址，用于定向测试。桌面端下载包仍必须通过客户端公钥验签，Android 端仍校验清单 SHA-256。

## 首次升级与验收

原有版本使用旧更新地址和公钥，首次迁移需要从本仓库 GitHub 手动下载并安装包含新配置的版本。之后发布更高版本，即可从应用内更新。

`pnpm tauri dev` 等 debug 构建不会自动检查更新；允许手动检查和下载，但 Rust 安装入口拒绝安装。该入口不更新电脑上另一份正式应用。完整验收应使用正常安装的较旧版本，更新到新发布版本，并确认重启后的版本号、历史记录和设置。
